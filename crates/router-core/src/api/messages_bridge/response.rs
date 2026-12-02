//! 响应方向：OpenAI Responses 回复 → Anthropic Messages（非流式）。

use serde_json::Value;

use crate::telemetry::UsageStats;

/// 把 Responses 的 `output` 数组折成 Anthropic 内容块，并报告是否含工具调用。
pub(super) fn fold_output(root: &Value) -> (Vec<Value>, bool) {
    let mut content: Vec<Value> = Vec::new();
    let mut has_tool_use = false;
    for item in root
        .get("output")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
    {
        match item.get("type").and_then(Value::as_str).unwrap_or("") {
            "message" => {
                let mut text = String::new();
                for part in item
                    .get("content")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[])
                {
                    if let Some(t) = part.get("text").and_then(Value::as_str) {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(t);
                    }
                }
                if !text.is_empty() {
                    content.push(serde_json::json!({ "type": "text", "text": text }));
                }
            }
            "function_call" => {
                has_tool_use = true;
                content.push(function_call_block(
                    item.get("call_id").and_then(Value::as_str).unwrap_or(""),
                    item.get("name").and_then(Value::as_str).unwrap_or(""),
                    item.get("arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("{}"),
                ));
            }
            _ => {}
        }
    }
    (content, has_tool_use)
}

fn function_call_block(id: &str, name: &str, args: &str) -> Value {
    let input = serde_json::from_str::<Value>(args).unwrap_or_else(|_| serde_json::json!({}));
    serde_json::json!({ "type": "tool_use", "id": id, "name": name, "input": input })
}

pub(super) fn read_usage(root: &Value, usage: &mut UsageStats) {
    if let Some(u) = root.get("usage") {
        crate::api::common::parse_responses_usage_object(u, usage);
    }
}

pub(super) fn incomplete_reason(root: &Value) -> Option<&str> {
    root.get("incomplete_details")
        .and_then(|d| d.get("reason"))
        .and_then(Value::as_str)
}

/// 把整条 Responses 回复翻译成 Anthropic `message` 对象。
///
/// 上游若以 `status: "failed"` 或空 `output` 宣示失败，翻译层不能把它伪装成
/// 「模型什么都没说」的 `end_turn` 成功消息，因此这里返回 `Err`，由调用方
/// 转成错误信封。
pub fn responses_json_to_messages(
    root: &Value,
    id: &str,
    model: &str,
    usage: &mut UsageStats,
) -> Result<(Value, Vec<String>), String> {
    if root.get("status").and_then(Value::as_str) == Some("failed") {
        let detail = root
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .or_else(|| {
                root.get("incomplete_details")
                    .and_then(|d| d.get("reason"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("upstream reported a failed response");
        return Err(detail.to_string());
    }

    let (content, has_tool_use) = fold_output(root);
    let mut content = content;
    if content.is_empty() {
        match root.get("status").and_then(Value::as_str) {
            // 上游明确说还完整跑完（`completed`）却没有任何内容块：这是真实的空回复。
            Some("completed") => content.push(serde_json::json!({ "type": "text", "text": "" })),
            // `incomplete` 也可能是 max_output_tokens 截断、尚无内容，照旧补空文本。
            Some("incomplete") => content.push(serde_json::json!({ "type": "text", "text": "" })),
            // 其它（缺 status、`failed` 已在上方拦截）：不能静默成功。
            other => {
                return Err(format!(
                    "upstream returned no content (status: {})",
                    other.unwrap_or("unknown")
                ));
            }
        }
    }
    read_usage(root, usage);

    let stop_reason = if has_tool_use {
        "tool_use"
    } else if incomplete_reason(root) == Some("max_output_tokens") {
        "max_tokens"
    } else {
        "end_turn"
    };

    let tool_ids: Vec<String> = content
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
        .filter_map(|b| b.get("id").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();

    let total_in = usage.input_tokens.unwrap_or(0);
    let mut usage_obj = serde_json::Map::new();
    if let Some(cr) = usage.cache_read_input_tokens.filter(|&v| v > 0) {
        let clamped_cr = cr.min(total_in);
        usage_obj.insert(
            "input_tokens".into(),
            Value::from(total_in.saturating_sub(clamped_cr)),
        );
        usage_obj.insert("cache_read_input_tokens".into(), Value::from(clamped_cr));
    } else {
        usage_obj.insert("input_tokens".into(), Value::from(total_in));
    }
    if let Some(cw) = usage.cache_creation_input_tokens.filter(|&v| v > 0) {
        usage_obj.insert("cache_creation_input_tokens".into(), Value::from(cw));
    }
    usage_obj.insert(
        "output_tokens".into(),
        Value::from(usage.output_tokens.unwrap_or(0)),
    );

    let message = serde_json::json!({
        "id": id,
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": stop_reason,
        "stop_sequence": Value::Null,
        "usage": Value::Object(usage_obj),
    });
    Ok((message, tool_ids))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_response_folds_text_and_tool_calls() {
        let resp = serde_json::json!({
            "id": "resp_1",
            "status": "completed",
            "output": [
                {"type": "reasoning", "encrypted_content": "xxx"},
                {"type": "message", "content": [{"type": "output_text", "text": "hi"}]},
                {"type": "function_call", "call_id": "call_1", "name": "grep", "arguments": "{\"q\":\"x\"}"}
            ],
            "usage": {"input_tokens": 11, "output_tokens": 7}
        });
        let mut usage = UsageStats::default();
        let (msg, ids) = responses_json_to_messages(&resp, "msg_1", "auto", &mut usage).unwrap();
        assert_eq!(msg["type"], "message");
        assert_eq!(msg["content"][0]["type"], "text");
        assert_eq!(msg["content"][0]["text"], "hi");
        assert_eq!(msg["content"][1]["type"], "tool_use");
        assert_eq!(msg["content"][1]["input"]["q"], "x");
        assert_eq!(msg["stop_reason"], "tool_use");
        assert_eq!(msg["usage"]["input_tokens"], 11);
        assert_eq!(msg["usage"]["output_tokens"], 7);
        assert_eq!(ids, vec!["call_1".to_string()]);
    }

    #[test]
    fn json_response_marks_max_tokens_when_incomplete() {
        let resp = serde_json::json!({
            "status": "incomplete",
            "incomplete_details": {"reason": "max_output_tokens"},
            "output": [{"type": "message", "content": [{"type": "output_text", "text": "cut"}]}],
            "usage": {"input_tokens": 3, "output_tokens": 9}
        });
        let mut usage = UsageStats::default();
        let (msg, _) = responses_json_to_messages(&resp, "msg_1", "auto", &mut usage).unwrap();
        assert_eq!(msg["stop_reason"], "max_tokens");
    }
}
