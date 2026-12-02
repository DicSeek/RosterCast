//! 流式：Responses SSE → Anthropic SSE 的翻译器与中继。

use std::collections::{HashMap, HashSet};

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use serde_json::Value;

use crate::affinity::AffinityKey;
use crate::api::common::{estimate_bytes_tokens, resolve_stream_usage_and_cost};
use crate::api::messages_bridge::response::{fold_output, read_usage};
use crate::api::stream_end::{forward_sse, responses_finish_reason, End};
use crate::config::Protocol;
use crate::telemetry::{now_unix_ms, RequestTelemetry, TelemetryHub, UsageStats};

fn sse_event(name: &str, value: &Value) -> String {
    format!("event: {name}\ndata: {value}\n\n")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Text,
}

struct OpenBlock {
    index: usize,
    kind: BlockKind,
}

/// 有状态的 Responses→Messages 流式翻译器。
pub struct ResponsesToMessagesStream {
    id: String,
    model: String,
    input_estimate: u64,
    started: bool,
    finished: bool,
    next_index: usize,
    open: Option<OpenBlock>,
    /// Responses `item.id` → 对应的 Anthropic 内容块序号。
    tool_block_by_item: HashMap<String, usize>,
    /// 已收到参数增量的 `item.id`。
    args_seen: HashSet<String>,
    closed_tools: HashSet<String>,
    tool_call_ids: Vec<String>,
    usage: UsageStats,
    emitted_output_bytes: u64,
}

impl ResponsesToMessagesStream {
    pub fn new(id: &str, model: &str, input_estimate: u64) -> Self {
        Self {
            id: id.to_string(),
            model: model.to_string(),
            input_estimate,
            started: false,
            finished: false,
            next_index: 0,
            open: None,
            tool_block_by_item: HashMap::new(),
            args_seen: HashSet::new(),
            closed_tools: HashSet::new(),
            tool_call_ids: Vec::new(),
            usage: UsageStats::default(),
            emitted_output_bytes: 0,
        }
    }

    pub fn usage(&self) -> UsageStats {
        self.usage
    }

    pub fn tool_call_ids(&self) -> &[String] {
        &self.tool_call_ids
    }

    fn start(&mut self, out: &mut Vec<String>) {
        if self.started {
            return;
        }
        self.started = true;
        out.push(sse_event(
            "message_start",
            &serde_json::json!({
                "type": "message_start",
                "message": {
                    "id": self.id,
                    "type": "message",
                    "role": "assistant",
                    "model": self.model,
                    "content": [],
                    "stop_reason": Value::Null,
                    "stop_sequence": Value::Null,
                    "usage": {
                        "input_tokens": self.input_estimate,
                        "output_tokens": 0,
                    },
                },
            }),
        ));
    }

    fn close_open(&mut self, out: &mut Vec<String>) {
        if let Some(block) = self.open.take() {
            out.push(sse_event(
                "content_block_stop",
                &serde_json::json!({ "type": "content_block_stop", "index": block.index }),
            ));
        }
    }

    fn start_text(&mut self, out: &mut Vec<String>) -> usize {
        self.start(out);
        self.close_open(out);
        let index = self.next_index;
        self.next_index += 1;
        out.push(sse_event(
            "content_block_start",
            &serde_json::json!({
                "type": "content_block_start",
                "index": index,
                "content_block": { "type": "text", "text": "" },
            }),
        ));
        self.open = Some(OpenBlock {
            index,
            kind: BlockKind::Text,
        });
        index
    }

    fn start_tool(&mut self, item_id: &str, call_id: &str, name: &str, out: &mut Vec<String>) {
        if self.tool_block_by_item.contains_key(item_id) {
            return;
        }
        self.start(out);
        self.close_open(out);
        let index = self.next_index;
        self.next_index += 1;
        self.tool_block_by_item.insert(item_id.to_string(), index);
        if !call_id.is_empty() && !self.tool_call_ids.iter().any(|id| id == call_id) {
            self.tool_call_ids.push(call_id.to_string());
        }
        self.emitted_output_bytes = self.emitted_output_bytes.saturating_add(name.len() as u64);
        out.push(sse_event(
            "content_block_start",
            &serde_json::json!({
                "type": "content_block_start",
                "index": index,
                "content_block": { "type": "tool_use", "id": call_id, "name": name, "input": {} },
            }),
        ));
    }

    fn close_tool(&mut self, item_id: &str, out: &mut Vec<String>) {
        if let Some(&index) = self.tool_block_by_item.get(item_id) {
            if self.closed_tools.insert(item_id.into()) {
                out.push(sse_event(
                    "content_block_stop",
                    &serde_json::json!({"type":"content_block_stop", "index":index}),
                ));
            }
        }
    }

    fn tool_delta(&mut self, item_id: &str, partial: &str, out: &mut Vec<String>) {
        let Some(index) = self.tool_block_by_item.get(item_id).copied() else {
            return;
        };
        self.args_seen.insert(item_id.to_string());
        self.emitted_output_bytes = self
            .emitted_output_bytes
            .saturating_add(partial.len() as u64);
        out.push(sse_event(
            "content_block_delta",
            &serde_json::json!({
                "type": "content_block_delta",
                "index": index,
                "delta": { "type": "input_json_delta", "partial_json": partial },
            }),
        ));
    }

    /// 上游只在终止事件里给出完整回复时，用它补出全部内容块。
    fn emit_folded(&mut self, resp: &Value, out: &mut Vec<String>) {
        let (content, _) = fold_output(resp);
        for block in content {
            match block.get("type").and_then(Value::as_str).unwrap_or("") {
                "text" => {
                    let index = self.start_text(out);
                    let text = block.get("text").and_then(Value::as_str).unwrap_or("");
                    self.emitted_output_bytes =
                        self.emitted_output_bytes.saturating_add(text.len() as u64);
                    out.push(sse_event(
                        "content_block_delta",
                        &serde_json::json!({
                            "type": "content_block_delta",
                            "index": index,
                            "delta": { "type": "text_delta", "text": text },
                        }),
                    ));
                    self.close_open(out);
                }
                "tool_use" => {
                    let id = block.get("id").and_then(Value::as_str).unwrap_or("");
                    let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                    let args = block
                        .get("input")
                        .map(Value::to_string)
                        .unwrap_or_else(|| "{}".to_string());
                    self.start_tool(id, id, name, out);
                    self.tool_delta(id, &args, out);
                    self.close_tool(id, out);
                }
                _ => {}
            }
        }
    }

    /// 收尾：关闭打开的块，发出 `message_delta` 与 `message_stop`。
    pub fn finish(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        if self.finished {
            return out;
        }
        self.start(&mut out);
        self.close_open(&mut out);
        let stop_reason = if self.tool_block_by_item.is_empty() {
            "end_turn"
        } else {
            "tool_use"
        };
        self.push_tail(&mut out, stop_reason);
        out
    }

    fn push_tail(&mut self, out: &mut Vec<String>, stop_reason: &str) {
        self.finished = true;
        let reported_input = self.usage.input_tokens.filter(|&v| v > 0);
        let reported_output = self
            .usage
            .output_tokens
            .filter(|&v| v > 0 || self.emitted_output_bytes == 0);
        let total_in = reported_input.unwrap_or(self.input_estimate);
        let mut usage_obj = serde_json::Map::new();
        if let Some(cr) = reported_input
            .and(self.usage.cache_read_input_tokens)
            .filter(|&v| v > 0)
        {
            let clamped_cr = cr.min(total_in);
            usage_obj.insert(
                "input_tokens".into(),
                Value::from(total_in.saturating_sub(clamped_cr)),
            );
            usage_obj.insert("cache_read_input_tokens".into(), Value::from(clamped_cr));
        } else {
            usage_obj.insert("input_tokens".into(), Value::from(total_in));
        }
        usage_obj.insert(
            "output_tokens".into(),
            Value::from(
                reported_output.unwrap_or_else(|| estimate_bytes_tokens(self.emitted_output_bytes)),
            ),
        );
        out.push(sse_event(
            "message_delta",
            &serde_json::json!({
                "type": "message_delta",
                "delta": { "stop_reason": stop_reason, "stop_sequence": Value::Null },
                "usage": Value::Object(usage_obj),
            }),
        ));
        out.push(sse_event(
            "message_stop",
            &serde_json::json!({ "type": "message_stop" }),
        ));
    }

    /// 流以错误结束时发出 Anthropic 的 `error` 事件。
    pub fn finish_with_error(&mut self, message: &str) -> Vec<String> {
        let mut out = Vec::new();
        if self.finished {
            return out;
        }
        self.finished = true;
        self.start(&mut out);
        self.close_open(&mut out);
        out.push(sse_event(
            "error",
            &serde_json::json!({
                "type": "error",
                "error": { "type": "api_error", "message": message },
            }),
        ));
        out
    }

    /// 处理一条上游 SSE 事件（已解析为 JSON），返回要写给客户端的帧。
    /// `Err` 表示上游宣告失败，调用方应结束流转发。
    pub fn on_event(&mut self, ev: &Value) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        let ev_type = ev.get("type").and_then(Value::as_str).unwrap_or("");
        match ev_type {
            "response.output_text.delta" => {
                if let Some(delta) = ev.get("delta").and_then(Value::as_str) {
                    if !delta.is_empty() {
                        self.emitted_output_bytes =
                            self.emitted_output_bytes.saturating_add(delta.len() as u64);
                        let index = match self.open {
                            Some(OpenBlock {
                                index,
                                kind: BlockKind::Text,
                            }) => index,
                            _ => self.start_text(&mut out),
                        };
                        out.push(sse_event(
                            "content_block_delta",
                            &serde_json::json!({
                                "type": "content_block_delta",
                                "index": index,
                                "delta": { "type": "text_delta", "text": delta },
                            }),
                        ));
                    }
                }
            }
            "response.output_item.added" => {
                if let Some(item) = ev
                    .get("item")
                    .filter(|i| i.get("type").and_then(Value::as_str) == Some("function_call"))
                {
                    let item_id = item.get("id").and_then(Value::as_str).unwrap_or("");
                    let call_id = item.get("call_id").and_then(Value::as_str).unwrap_or("");
                    let name = item.get("name").and_then(Value::as_str).unwrap_or("");
                    self.start_tool(item_id, call_id, name, &mut out);
                }
            }
            "response.function_call_arguments.delta" => {
                let item_id = ev.get("item_id").and_then(Value::as_str).unwrap_or("");
                if let Some(delta) = ev.get("delta").and_then(Value::as_str) {
                    self.tool_delta(item_id, delta, &mut out);
                }
            }
            "response.output_item.done" => {
                if let Some(item) = ev
                    .get("item")
                    .filter(|i| i.get("type").and_then(Value::as_str) == Some("function_call"))
                {
                    let item_id = item.get("id").and_then(Value::as_str).unwrap_or("");
                    let call_id = item.get("call_id").and_then(Value::as_str).unwrap_or("");
                    let name = item.get("name").and_then(Value::as_str).unwrap_or("");
                    // 上游跳过 `added`、只在 `done` 里给出整条调用时，在这里补齐。
                    self.start_tool(item_id, call_id, name, &mut out);
                    if !self.args_seen.contains(item_id) {
                        let args = item.get("arguments").and_then(Value::as_str).unwrap_or("");
                        if !args.is_empty() {
                            self.tool_delta(item_id, args, &mut out);
                        }
                    }
                    self.close_tool(item_id, &mut out);
                }
            }
            "response.completed" | "response.incomplete" => {
                let resp = ev.get("response").cloned().unwrap_or(Value::Null);
                read_usage(&resp, &mut self.usage);
                self.start(&mut out);
                let incomplete = responses_finish_reason(ev);
                if incomplete.is_none() {
                    if self.next_index == 0
                        && !resp["output"]
                            .as_array()
                            .is_some_and(|items| items.iter().any(|i| i["type"] == "function_call"))
                    {
                        self.emit_folded(&resp, &mut out);
                    }
                    if let Some(items) = resp["output"].as_array() {
                        for item in items.iter().filter(|i| i["type"] == "function_call") {
                            out.extend(self.on_event(&serde_json::json!({"type":"response.output_item.done", "item":item}))?);
                        }
                    }
                } else if !self.tool_block_by_item.is_empty() {
                    // Do not seal an open tool block with partial arguments.
                    return Ok(self.finish_with_error("upstream truncated a tool response"));
                }
                self.close_open(&mut out);
                let stop_reason = match incomplete {
                    Some("content_filter") => "refusal",
                    Some(_) => "max_tokens",
                    None if !self.tool_block_by_item.is_empty() => "tool_use",
                    None => "end_turn",
                };
                self.push_tail(&mut out, stop_reason);
            }
            "response.failed" | "error" => {
                let msg = ev
                    .get("response")
                    .and_then(|r| r.get("error"))
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .or_else(|| ev.get("message").and_then(Value::as_str))
                    .unwrap_or("upstream stream failed");
                return Err(msg.to_string());
            }
            _ => {}
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// 中继
// ---------------------------------------------------------------------------

/// 启动翻译中继任务，并把 Anthropic SSE 响应返回给客户端。
pub fn spawn_messages_stream(ctx: crate::api::common::StreamRelayContext) -> Response {
    let crate::api::common::StreamRelayContext {
        state,
        permit,
        resp,
        requested_model,
        alias,
        plan,
        candidate,
        attempts,
        request_id,
        started_at,
        affinity_target,
        estimated_input_tokens,
        unestimable_input,
    } = ctx;
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    let mut tr = ResponsesToMessagesStream::new(
        &format!("msg_{request_id}"),
        &requested_model,
        estimated_input_tokens,
    );

    let header_reason = HeaderValue::from_str(&plan.reason_code).ok();
    let header_request_id = HeaderValue::from_str(&request_id).ok();
    let header_tier = HeaderValue::from_str(&plan.target_tier.to_string()).ok();

    tokio::spawn(async move {
        let _permit = permit;
        let outcome = forward_sse(
            resp,
            Protocol::Responses,
            &tx,
            state.shutdown_rx.clone(),
            state.upstream.stream_idle_timeout,
            |_, event, _| {
                let chunks = match event {
                    Some(event) => match tr.on_event(&event) {
                        Ok(chunks) => chunks,
                        Err(message) => tr.finish_with_error(&message),
                    },
                    None => Vec::new(),
                };
                Ok(chunks.into_iter().map(Bytes::from).collect())
            },
            |id| {
                state
                    .affinity
                    .record(AffinityKey::ToolCallId(id.into()), affinity_target.clone())
            },
        )
        .await;
        let first_byte_at = outcome.first_byte_at;
        let end = if !outcome.end.forward_event() && outcome.end != End::ClientDisconnected {
            let message = outcome.end.error_code().unwrap_or_default();
            let mut result = outcome.end;
            for chunk in tr.finish_with_error(&message) {
                if tx.send(Ok(Bytes::from(chunk))).await.is_err() {
                    result = End::ClientDisconnected;
                    break;
                }
            }
            result
        } else {
            outcome.end
        };

        let raw_usage = tr.usage();
        let (usage, actual_cost_usd, cost_status) = resolve_stream_usage_and_cost(
            &candidate,
            Protocol::Responses,
            raw_usage,
            end.allows_usage_estimate(),
            estimated_input_tokens,
            unestimable_input,
            outcome.output_bytes,
        );
        let baseline_flagship_cost_usd =
            TelemetryHub::compute_flagship_baseline_cost(&state.config, Protocol::Responses, usage);
        state.telemetry.record(RequestTelemetry {
            audit: plan.audit.clone(),
            request_id,
            timestamp_ms: now_unix_ms(),
            protocol: Protocol::Responses,
            route_group: state
                .config
                .route_group_for_model(&requested_model)
                .map(|group| group.id.clone()),
            matched_rule: plan.matched_rule.clone(),
            requested_model,
            alias,
            target_tier: Some(plan.target_tier),
            actual_model: Some(candidate.model_id),
            provider: Some(candidate.provider),
            reason_code: plan.reason_code,
            attempts,
            ttft_ms: first_byte_at.map(|t| t.duration_since(started_at).as_millis() as u64),
            duration_ms: started_at.elapsed().as_millis() as u64,
            status: end.label().to_string(),
            error_code: end.error_code(),
            usage,
            estimated_cost_usd: candidate.estimated_cost_usd,
            actual_cost_usd,
            baseline_flagship_cost_usd,
            cost_status,
        });
    });

    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    let mut out = Response::new(Body::from_stream(stream));
    *out.status_mut() = StatusCode::OK;
    out.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    out.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache"),
    );
    if let Some(val) = header_reason {
        out.headers_mut().insert("x-router-reason", val);
    }
    if let Some(val) = header_request_id {
        out.headers_mut().insert("x-router-request-id", val);
    }
    if let Some(val) = header_tier {
        out.headers_mut().insert("x-router-tier", val);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(event, data)` pairs of an Anthropic SSE payload.
    fn parse_sse(raw: &str) -> Vec<(String, Value)> {
        raw.split("\n\n")
            .filter(|block| !block.trim().is_empty())
            .map(|block| {
                let mut event = String::new();
                let mut data = Value::Null;
                for line in block.lines() {
                    if let Some(name) = line.strip_prefix("event: ") {
                        event = name.to_string();
                    } else if let Some(payload) = line.strip_prefix("data: ") {
                        data = serde_json::from_str(payload).unwrap();
                    }
                }
                (event, data)
            })
            .collect()
    }

    #[test]
    fn stream_translation_emits_anthropic_event_sequence() {
        let mut tr = ResponsesToMessagesStream::new("msg_1", "auto", 5);
        let mut all = String::new();
        let events = [
            serde_json::json!({"type": "response.created", "response": {"id": "resp_1"}}),
            serde_json::json!({"type": "response.output_text.delta", "delta": "你"}),
            serde_json::json!({"type": "response.output_text.delta", "delta": "好"}),
            serde_json::json!({"type": "response.output_item.added", "item": {
                "type": "function_call", "id": "item_1", "call_id": "call_1", "name": "read_file", "arguments": ""
            }}),
            serde_json::json!({"type": "response.function_call_arguments.delta", "item_id": "item_1", "delta": "{\"p\":"}),
            serde_json::json!({"type": "response.function_call_arguments.delta", "item_id": "item_1", "delta": "\"a\"}"}),
            serde_json::json!({"type": "response.output_item.done", "item": {
                "type": "function_call", "id": "item_1", "call_id": "call_1", "name": "read_file", "arguments": "{\"p\":\"a\"}"
            }}),
            serde_json::json!({"type": "response.completed", "response": {
                "id": "resp_1", "status": "completed", "usage": {"input_tokens": 9, "output_tokens": 4}
            }}),
        ];
        for ev in events {
            all.push_str(&tr.on_event(&ev).unwrap().join(""));
        }
        let frames = parse_sse(&all);
        let names: Vec<&str> = frames.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names.first(), Some(&"message_start"));
        assert_eq!(
            names,
            vec![
                "message_start",
                "content_block_start",
                "content_block_delta",
                "content_block_delta",
                "content_block_stop",
                "content_block_start",
                "content_block_delta",
                "content_block_delta",
                "content_block_stop",
                "message_delta",
                "message_stop",
            ]
        );
        let text: String = frames
            .iter()
            .filter(|(n, _)| n == "content_block_delta")
            .filter_map(|(_, d)| d["delta"]["text"].as_str())
            .collect();
        assert_eq!(text, "你好");
        let tool_start = &frames[5].1;
        assert_eq!(tool_start["content_block"]["type"], "tool_use");
        assert_eq!(tool_start["content_block"]["id"], "call_1");
        assert_eq!(tool_start["content_block"]["name"], "read_file");
        // 两段增量拼成完整参数；`item.done` 不重复追加整串。
        let json_deltas: String = frames
            .iter()
            .filter_map(|(_, d)| d["delta"]["partial_json"].as_str())
            .collect();
        assert_eq!(json_deltas, "{\"p\":\"a\"}");
        let tail = &frames[9].1;
        assert_eq!(tail["delta"]["stop_reason"], "tool_use");
        assert_eq!(tail["usage"]["input_tokens"], 9);
        assert_eq!(frames[10].0, "message_stop");
        assert_eq!(tr.tool_call_ids(), ["call_1".to_string()]);
        assert_eq!(tr.usage().input_tokens, Some(9));
    }

    #[test]
    fn stream_translation_falls_back_to_full_output_when_no_deltas() {
        let mut tr = ResponsesToMessagesStream::new("msg_1", "auto", 3);
        let done = serde_json::json!({
            "type": "response.completed",
            "response": {
                "id": "resp_1",
                "output": [{"type": "message", "content": [{"type": "output_text", "text": "fallback"}]}],
                "usage": {"input_tokens": 4, "output_tokens": 2}
            }
        });
        let frames = parse_sse(&tr.on_event(&done).unwrap().join(""));
        let text: String = frames
            .iter()
            .filter_map(|(_, d)| d["delta"]["text"].as_str())
            .collect();
        assert_eq!(text, "fallback");
        let names: Vec<&str> = frames.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "message_start",
                "content_block_start",
                "content_block_delta",
                "content_block_stop",
                "message_delta",
                "message_stop",
            ]
        );
        assert_eq!(frames[4].1["delta"]["stop_reason"], "end_turn");
    }

    #[test]
    fn stream_translation_reports_upstream_failure() {
        let mut tr = ResponsesToMessagesStream::new("msg_1", "auto", 3);
        let err = tr
            .on_event(&serde_json::json!({
                "type": "response.failed",
                "response": {"error": {"message": "boom"}}
            }))
            .unwrap_err();
        assert_eq!(err, "boom");
        let tail = tr.finish_with_error(&err).join("");
        assert!(tail.contains("event: error"));
        assert!(tail.contains("\"message\":\"boom\""));
    }

    #[test]
    fn stream_translation_estimates_output_tokens_when_upstream_omits_usage() {
        let mut tr = ResponsesToMessagesStream::new("msg_1", "auto", 11);
        let mut all = String::new();
        for ev in [
            serde_json::json!({"type": "response.output_text.delta", "delta": "你好世界"}), // 12 UTF-8 bytes -> 4 tokens
            serde_json::json!({"type": "response.completed", "response": {"id": "resp_1", "status": "completed"}}),
        ] {
            all.push_str(&tr.on_event(&ev).unwrap().join(""));
        }
        let frames = parse_sse(&all);
        let delta = frames
            .iter()
            .find(|(name, _)| name == "message_delta")
            .map(|(_, data)| data)
            .expect("message_delta present");
        assert_eq!(delta["usage"]["input_tokens"], 11);
        assert_eq!(delta["usage"]["output_tokens"], 4);
        // Raw upstream usage remains empty so telemetry classifies this as EstimatedOnly.
        assert_eq!(tr.usage(), UsageStats::default());
    }
}
