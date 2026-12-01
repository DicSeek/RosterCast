//! 请求方向：Anthropic Messages 请求体 → OpenAI Responses 请求体。

use axum::http::StatusCode;
use serde_json::{Map, Value};

use crate::api::errors::GatewayError;
use crate::config::Protocol;

fn invalid(msg: impl Into<String>) -> GatewayError {
    GatewayError::new(
        Protocol::Messages,
        StatusCode::BAD_REQUEST,
        "invalid_request",
        msg.into(),
    )
}

/// system 可以是字符串或 text 块数组；只取文本。
fn flatten_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Anthropic 图片块 → Responses `input_image` 内容块。
fn image_part(block: &Map<String, Value>) -> Option<Value> {
    let source = block.get("source")?;
    match source.get("type").and_then(Value::as_str) {
        Some("base64") => {
            let media = source
                .get("media_type")
                .and_then(Value::as_str)
                .unwrap_or("image/png");
            let data = source.get("data").and_then(Value::as_str)?;
            Some(serde_json::json!({
                "type": "input_image",
                "image_url": format!("data:{media};base64,{data}"),
            }))
        }
        Some("url") => {
            let url = source.get("url").and_then(Value::as_str)?;
            Some(serde_json::json!({ "type": "input_image", "image_url": url }))
        }
        _ => None,
    }
}

/// `tool_result.content` 可以是字符串或内容块数组；返回（文本, 图片块）。
fn tool_result_content(value: Option<&Value>) -> (String, Vec<Value>) {
    match value {
        Some(Value::String(s)) => (s.clone(), Vec::new()),
        Some(Value::Array(parts)) => {
            let mut text = String::new();
            let mut images = Vec::new();
            for part in parts {
                match part.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(t) = part.get("text").and_then(Value::as_str) {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(t);
                        }
                    }
                    Some("image") => {
                        if let Some(map) = part.as_object() {
                            if let Some(img) = image_part(map) {
                                images.push(img);
                            }
                        }
                    }
                    _ => {}
                }
            }
            (text, images)
        }
        Some(other) => (other.to_string(), Vec::new()),
        None => (String::new(), Vec::new()),
    }
}

/// Anthropic 工具声明 → Responses `function` 工具。
fn convert_tools(obj: &Map<String, Value>) -> Vec<Value> {
    let Some(tools) = obj.get("tools").and_then(Value::as_array) else {
        return Vec::new();
    };
    tools
        .iter()
        .filter_map(|tool| {
            let name = tool.get("name").and_then(Value::as_str)?;
            let schema = tool
                .get("input_schema")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({ "type": "object" }));
            let mut out = serde_json::json!({
                "type": "function",
                "name": name,
                "parameters": schema,
            });
            if let (Some(map), Some(desc)) = (
                out.as_object_mut(),
                tool.get("description").filter(|d| !d.is_null()),
            ) {
                map.insert("description".to_string(), desc.clone());
            }
            Some(out)
        })
        .collect()
}

/// `{"type":"any"}` 之类的选择 → Responses 的工具选择。
fn convert_tool_choice(obj: &Map<String, Value>, has_tools: bool) -> Option<Value> {
    if !has_tools {
        return None;
    }
    let choice = obj.get("tool_choice")?.as_object()?;
    match choice.get("type").and_then(Value::as_str) {
        Some("auto") => Some(Value::String("auto".into())),
        Some("any") => Some(Value::String("required".into())),
        Some("none") => Some(Value::String("none".into())),
        Some("tool") => choice
            .get("name")
            .and_then(Value::as_str)
            .map(|name| serde_json::json!({ "type": "function", "name": name })),
        _ => None,
    }
}

fn push_user_content(input: &mut Vec<Value>, parts: Vec<Value>) {
    if parts.is_empty() {
        return;
    }
    input.push(serde_json::json!({ "role": "user", "content": parts }));
}

fn convert_assistant(m: &Map<String, Value>, input: &mut Vec<Value>) {
    match m.get("content") {
        Some(Value::String(text)) => {
            if !text.is_empty() {
                input.push(serde_json::json!({ "role": "assistant", "content": text }));
            }
        }
        Some(Value::Array(blocks)) => {
            let mut text = String::new();
            let mut calls: Vec<Value> = Vec::new();
            for block in blocks {
                match block.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text" => {
                        if let Some(t) = block.get("text").and_then(Value::as_str) {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(t);
                        }
                    }
                    "tool_use" => {
                        let id = block.get("id").and_then(Value::as_str).unwrap_or("");
                        let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                        let args = block
                            .get("input")
                            .map(Value::to_string)
                            .unwrap_or_else(|| "{}".to_string());
                        calls.push(serde_json::json!({
                            "type": "function_call",
                            "call_id": id,
                            "name": name,
                            "arguments": args,
                        }));
                    }
                    // thinking / redacted_thinking 是 Anthropic 专有状态，无法翻译。
                    _ => {}
                }
            }
            if !text.is_empty() || !calls.is_empty() {
                input.push(serde_json::json!({ "role": "assistant", "content": text }));
            }
            input.extend(calls);
        }
        _ => {}
    }
}

fn convert_user(m: &Map<String, Value>, input: &mut Vec<Value>) {
    match m.get("content") {
        Some(Value::String(text)) => {
            if !text.is_empty() {
                push_user_content(
                    input,
                    vec![serde_json::json!({ "type": "input_text", "text": text })],
                );
            }
        }
        Some(Value::Array(blocks)) => {
            let mut parts: Vec<Value> = Vec::new();
            for block in blocks {
                match block.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text" => {
                        if let Some(t) = block.get("text").and_then(Value::as_str) {
                            parts.push(serde_json::json!({ "type": "input_text", "text": t }));
                        }
                    }
                    "image" => {
                        if let Some(map) = block.as_object() {
                            if let Some(img) = image_part(map) {
                                parts.push(img);
                            }
                        }
                    }
                    "tool_result" => {
                        // 工具结果必须单独成项：先落盘此前的用户内容。
                        push_user_content(input, std::mem::take(&mut parts));
                        let call_id = block
                            .get("tool_use_id")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let is_error = block
                            .get("is_error")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let (mut text, images) = tool_result_content(block.get("content"));
                        if is_error {
                            text = format!("[tool error] {text}");
                        }
                        input.push(serde_json::json!({
                            "type": "function_call_output",
                            "call_id": call_id,
                            "output": text,
                        }));
                        // 工具结果里的图片只能作为随后的用户消息附加。
                        push_user_content(input, images);
                    }
                    _ => {}
                }
            }
            push_user_content(input, parts);
        }
        _ => {}
    }
}

fn convert_messages(obj: &Map<String, Value>, input: &mut Vec<Value>) -> Result<(), GatewayError> {
    let Some(messages) = obj.get("messages").and_then(Value::as_array) else {
        return Err(invalid("'messages' must be an array"));
    };
    for msg in messages {
        let m = msg
            .as_object()
            .ok_or_else(|| invalid("every 'messages' entry must be an object"))?;
        match m.get("role").and_then(Value::as_str).unwrap_or("") {
            "assistant" => convert_assistant(m, input),
            "user" => convert_user(m, input),
            _ => {}
        }
    }
    Ok(())
}

/// 把 Anthropic Messages 请求体改写成 Responses 请求体（不含 `model` / `stream`）。
pub fn messages_to_responses_body(
    obj: &Map<String, Value>,
    max_output_tokens: u64,
) -> Result<Map<String, Value>, GatewayError> {
    let mut out = Map::new();

    let system = flatten_text(obj.get("system"));
    if !system.is_empty() {
        out.insert("instructions".to_string(), Value::String(system));
    }

    let mut input = Vec::new();
    convert_messages(obj, &mut input)?;
    out.insert("input".to_string(), Value::Array(input));
    out.insert(
        "max_output_tokens".to_string(),
        Value::from(max_output_tokens),
    );
    // 网关自己负责路由，上游不应保留会话状态。
    out.insert("store".to_string(), Value::Bool(false));

    let tools = convert_tools(obj);
    if !tools.is_empty() {
        out.insert("tools".to_string(), Value::Array(tools));
        if let Some(choice) = convert_tool_choice(obj, true) {
            out.insert("tool_choice".to_string(), choice);
        }
    }

    for key in ["temperature", "top_p"] {
        if let Some(v) = obj.get(key).filter(|v| v.is_number()) {
            out.insert(key.to_string(), v.clone());
        }
    }

    if let Some(effort) = obj
        .get("output_config")
        .and_then(|c| c.get("effort"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mapped = match effort {
            "max" => "xhigh",
            other => other,
        };
        out.insert(
            "reasoning".to_string(),
            serde_json::json!({ "effort": mapped }),
        );
    }

    if let Some(schema) = obj
        .get("output_config")
        .and_then(|c| c.get("format"))
        .filter(|f| f.get("type").and_then(Value::as_str) == Some("json_schema"))
        .and_then(|f| f.get("schema"))
    {
        out.insert(
            "text".to_string(),
            serde_json::json!({
                "format": {
                    "type": "json_schema",
                    "name": "structured_output",
                    "schema": schema,
                    "strict": true,
                }
            }),
        );
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn request_translation_maps_system_messages_tools_and_images() {
        let src = obj(serde_json::json!({
            "model": "auto",
            "system": [{"type": "text", "text": "be brief"}, {"type": "text", "text": "use tools"}],
            "max_tokens": 512,
            "temperature": 0.3,
            "messages": [
                {"role": "user", "content": [
                    {"type": "text", "text": "what is this?"},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAA"}}
                ]},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "hmm", "signature": "sig"},
                    {"type": "text", "text": "let me read it"},
                    {"type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {"path": "a.txt"}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_1", "content": [{"type": "text", "text": "hello"}]},
                    {"type": "text", "text": "summarize"}
                ]}
            ],
            "tools": [{"name": "read_file", "description": "read", "input_schema": {"type": "object"}}],
            "tool_choice": {"type": "auto"}
        }));

        let out = messages_to_responses_body(&src, 512).unwrap();
        assert_eq!(out["instructions"], "be brief\nuse tools");
        assert_eq!(out["max_output_tokens"], 512);
        assert_eq!(out["store"], false);
        assert_eq!(out["tool_choice"], "auto");
        assert_eq!(out["tools"][0]["type"], "function");
        assert_eq!(out["tools"][0]["name"], "read_file");
        assert_eq!(out["tools"][0]["parameters"]["type"], "object");

        let input = out["input"].as_array().unwrap();
        assert_eq!(input[0]["role"], "user");
        assert_eq!(input[0]["content"][1]["type"], "input_image");
        assert_eq!(input[1]["role"], "assistant");
        assert_eq!(input[1]["content"], "let me read it");
        // thinking 被丢弃，只保留可翻译的工具调用。
        assert_eq!(input[2]["type"], "function_call");
        assert_eq!(input[2]["call_id"], "toolu_1");
        assert_eq!(input[2]["arguments"], "{\"path\":\"a.txt\"}");
        assert_eq!(input[3]["type"], "function_call_output");
        assert_eq!(input[3]["output"], "hello");
        assert_eq!(input[4]["role"], "user");
        assert_eq!(input[4]["content"][0]["text"], "summarize");
    }

    #[test]
    fn request_translation_rejects_non_array_messages() {
        let src = obj(serde_json::json!({ "messages": "nope" }));
        let err = messages_to_responses_body(&src, 16).unwrap_err();
        assert_eq!(err.code, "invalid_request");
    }
}
