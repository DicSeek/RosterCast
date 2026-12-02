//! Response translation: upstream (Responses / Messages) → OpenAI Chat Completions.
//!
//! Used for both non-streaming JSON and, one event at a time, for streaming:
//! upstream SSE events are mapped to chat chunks by the same block helpers.

use serde_json::{json, Value};

use crate::api::common::{parse_responses_usage_object, AnthropicUsageAccumulator};
use crate::telemetry::UsageStats;

/// An assistant message in chat shape, built incrementally.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ChatMessage {
    pub content: String,
    /// `(tool_call_id, name, accumulated_raw_arguments)`
    pub tool_calls: Vec<(String, String, String)>,
}

impl ChatMessage {
    pub fn append_text(&mut self, delta: &str) {
        self.content.push_str(delta);
    }

    /// Adds arguments to the tool call with `id`, creating it when unknown.
    pub fn append_tool_args(&mut self, id: &str, name: Option<&str>, args_delta: &str) {
        if let Some(slot) = self.tool_calls.iter_mut().find(|(cid, _, _)| cid == id) {
            if let Some(n) = name {
                if slot.1.is_empty() {
                    slot.1 = n.to_string();
                }
            }
            slot.2.push_str(args_delta);
            return;
        }
        self.tool_calls.push((
            id.to_string(),
            name.unwrap_or("").to_string(),
            args_delta.to_string(),
        ));
    }

    pub fn is_empty(&self) -> bool {
        self.content.is_empty() && self.tool_calls.is_empty()
    }
}

/// Renders the message as the chat completion `message` object (non-streaming).
pub fn message_json(msg: &ChatMessage) -> Value {
    let content = msg.content.clone();
    let tool_calls: Vec<Value> = msg
        .tool_calls
        .iter()
        .enumerate()
        .map(|(idx, (id, name, args))| {
            json!({
                "id": id,
                "type": "function",
                "index": idx,
                "function": { "name": name, "arguments": args },
            })
        })
        .collect();
    json!({
        "role": "assistant",
        "content": if msg.tool_calls.is_empty() && content.is_empty() {
            Value::Null
        } else {
            Value::String(content)
        },
        "tool_calls": tool_calls,
    })
}

/// Complete non-streaming completion envelope.
pub fn completion_json(id: &str, model: &str, msg: &ChatMessage, usage: (u64, u64)) -> Value {
    completion_json_with_usage(
        id,
        model,
        msg,
        UsageStats {
            input_tokens: Some(usage.0),
            output_tokens: Some(usage.1),
            ..Default::default()
        },
    )
}

/// Complete non-streaming completion envelope with optional prompt cache details.
pub fn completion_json_with_usage(
    id: &str,
    model: &str,
    msg: &ChatMessage,
    usage: UsageStats,
) -> Value {
    let prompt_tokens = usage.input_tokens.unwrap_or(0);
    let completion_tokens = usage.output_tokens.unwrap_or(0);
    let mut usage_obj = serde_json::Map::new();
    usage_obj.insert("prompt_tokens".into(), Value::from(prompt_tokens));
    usage_obj.insert("completion_tokens".into(), Value::from(completion_tokens));
    usage_obj.insert(
        "total_tokens".into(),
        Value::from(prompt_tokens.saturating_add(completion_tokens)),
    );
    if let Some(cached) = usage.cache_read_input_tokens.filter(|&v| v > 0) {
        usage_obj.insert(
            "prompt_tokens_details".into(),
            json!({ "cached_tokens": cached }),
        );
    }
    json!({
        "id": id,
        "object": "chat.completion",
        "created": created_now(),
        "model": model,
        "choices": [{
            "index": 0,
            "message": message_json(msg),
            "finish_reason": if msg.tool_calls.is_empty() { "stop" } else { "tool_calls" },
        }],
        "usage": Value::Object(usage_obj),
    })
}

/// One streaming chunk. `delta` is the partial `message` for this chunk.
pub fn chunk_json(id: &str, model: &str, delta: Value, finish_reason: Option<&str>) -> Value {
    json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": created_now(),
        "model": model,
        "choices": [{
            "index": 0,
            "delta": delta,
            "finish_reason": finish_reason,
        }],
    })
}

fn created_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Upstream → ChatMessage
// ---------------------------------------------------------------------------

/// Folds a non-streaming Responses `output` array into a chat message.
/// `usage` is filled from the response's `usage` object.
pub fn from_responses_json(root: &Value, msg: &mut ChatMessage, usage: &mut (u64, u64)) {
    let mut stats = UsageStats::default();
    from_responses_json_with_usage(root, msg, &mut stats);
    if let Some(i) = stats.input_tokens {
        usage.0 = i;
    }
    if let Some(o) = stats.output_tokens {
        usage.1 = o;
    }
}

/// Folds a non-streaming Responses `output` array and full cache-aware usage stats.
pub fn from_responses_json_with_usage(root: &Value, msg: &mut ChatMessage, usage: &mut UsageStats) {
    for item in root
        .get("output")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
    {
        match item.get("type").and_then(Value::as_str).unwrap_or("") {
            "message" => {
                for part in item
                    .get("content")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[])
                {
                    if let Some(t) = part.get("text").and_then(Value::as_str) {
                        msg.append_text(t);
                    }
                }
            }
            "function_call" => {
                let id = item.get("call_id").and_then(Value::as_str).unwrap_or("");
                let name = item.get("name").and_then(Value::as_str);
                let args = item.get("arguments").and_then(Value::as_str).unwrap_or("");
                msg.append_tool_args(id, name, args);
            }
            _ => {}
        }
    }
    read_responses_usage(root, usage);
}

fn read_responses_usage(root: &Value, usage: &mut UsageStats) {
    if let Some(u) = root.get("usage") {
        parse_responses_usage_object(u, usage);
    }
}

/// Folds a non-streaming Anthropic Messages response into a chat message.
pub fn from_messages_json(root: &Value, msg: &mut ChatMessage, usage: &mut (u64, u64)) {
    let mut stats = UsageStats::default();
    from_messages_json_with_usage(root, msg, &mut stats);
    if let Some(i) = stats.input_tokens {
        usage.0 = i;
    }
    if let Some(o) = stats.output_tokens {
        usage.1 = o;
    }
}

/// Folds a non-streaming Anthropic Messages response and full cache-aware usage stats.
pub fn from_messages_json_with_usage(root: &Value, msg: &mut ChatMessage, usage: &mut UsageStats) {
    for block in root
        .get("content")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
    {
        match block.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                if let Some(t) = block.get("text").and_then(Value::as_str) {
                    msg.append_text(t);
                }
            }
            "tool_use" => {
                let id = block.get("id").and_then(Value::as_str).unwrap_or("");
                let name = block.get("name").and_then(Value::as_str);
                let args = block
                    .get("input")
                    .map(Value::to_string)
                    .unwrap_or_else(|| "{}".to_string());
                msg.append_tool_args(id, name, &args);
            }
            _ => {}
        }
    }
    if let Some(u) = root.get("usage") {
        let mut acc = AnthropicUsageAccumulator::default();
        acc.observe(u, true);
        *usage = acc.finish();
    }
}

// ---------------------------------------------------------------------------
// Streaming: upstream SSE event → chat chunks
// ---------------------------------------------------------------------------

/// Which upstream wire format a stream is being translated from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamWire {
    Responses,
    Messages,
}

/// Stateful translator for one streamed response.
#[derive(Debug)]
pub struct ChatStreamTranslator {
    wire: StreamWire,
    id: String,
    model: String,
    /// Whether the opening chunk (carrying `role: "assistant"`) was already sent.
    opened: bool,
    finished: bool,
    /// Messages: index of the current content block, and how many tool calls were sent.
    block_index: Option<usize>,
    message_stop_reason: Option<String>,
    tool_index_by_id: std::collections::HashMap<String, usize>,
    /// Upstream item ids whose arguments have already started streaming.
    args_started: std::collections::HashSet<String>,
    /// Real tool call ids emitted in this stream (`call_id` / `tool_use` id).
    tool_call_ids: Vec<String>,
    responses_usage: UsageStats,
    messages_usage: AnthropicUsageAccumulator,
}

impl ChatStreamTranslator {
    pub fn new(wire: StreamWire, id: &str, model: &str) -> Self {
        Self {
            wire,
            id: id.to_string(),
            model: model.to_string(),
            opened: false,
            finished: false,
            block_index: None,
            message_stop_reason: None,
            tool_index_by_id: std::collections::HashMap::new(),
            args_started: std::collections::HashSet::new(),
            tool_call_ids: Vec::new(),
            responses_usage: UsageStats::default(),
            messages_usage: AnthropicUsageAccumulator::default(),
        }
    }

    /// Forces the next delta to carry the `role: "assistant"` preamble.
    fn open(&mut self, out: &mut Vec<String>) {
        if !self.opened {
            self.opened = true;
            out.push(sse(&chunk_json(
                &self.id,
                &self.model,
                json!({ "role": "assistant", "content": "" }),
                None,
            )));
        }
    }

    pub fn usage_stats(&self) -> UsageStats {
        match self.wire {
            StreamWire::Responses => self.responses_usage,
            StreamWire::Messages => self.messages_usage.finish(),
        }
    }

    pub fn usage(&self) -> (u64, u64) {
        let u = self.usage_stats();
        (u.input_tokens.unwrap_or(0), u.output_tokens.unwrap_or(0))
    }

    /// Tool call ids emitted in this stream, in order of first appearance.
    pub fn tool_call_ids(&self) -> &[String] {
        &self.tool_call_ids
    }

    fn remember_tool_call(&mut self, id: &str) {
        if !id.is_empty() && !self.tool_call_ids.iter().any(|k| k == id) {
            self.tool_call_ids.push(id.to_string());
        }
    }

    /// Final chunk (carrying `finish_reason`) followed by OpenAI's `[DONE]`
    /// sentinel. The reason is `tool_calls` when any tool call was streamed.
    /// Call once after the upstream stream has ended without an error.
    pub fn finish(&mut self) -> Vec<String> {
        self.finish_with_reason(None)
    }

    fn finish_with_reason(&mut self, reason: Option<&str>) -> Vec<String> {
        let mut out = Vec::new();
        if !self.finished {
            self.finished = true;
            let had_tools = !self.tool_index_by_id.is_empty();
            self.open(&mut out);
            out.push(sse(&chunk_json(
                &self.id,
                &self.model,
                json!({}),
                Some(reason.unwrap_or(if had_tools { "tool_calls" } else { "stop" })),
            )));
            out.push("data: [DONE]\n\n".to_string());
        }
        out
    }

    /// Chunks emitted when the stream ends with an error.
    pub fn finish_with_error(&mut self, message: &str) -> Vec<String> {
        let mut out = Vec::new();
        if !self.finished {
            self.finished = true;
            self.open(&mut out);
            let payload = json!({
                "error": { "message": message, "type": "server_error", "code": "upstream_error" }
            });
            out.push(sse(&payload));
            out.push("data: [DONE]\n\n".to_string());
        }
        out
    }
}

/// Key identifying a Messages tool call by its content block index.
fn block_key(index: usize) -> String {
    format!("#block:{index}")
}

/// Serializes one value as a single-line SSE `data:` frame.
pub fn sse(value: &Value) -> String {
    let mut out = String::from("data: ");
    // `to_string` produces compact JSON with no raw newlines.
    out.push_str(&value.to_string());
    out.push_str("\n\n");
    out
}

impl ChatStreamTranslator {
    /// Feeds one upstream SSE event (already JSON-parsed) and returns the chat
    /// chunks it maps to. Returns `Err` when the upstream signalled a failure.
    pub fn on_event(&mut self, event: &Value) -> Result<Vec<String>, String> {
        match self.wire {
            StreamWire::Responses => self.on_responses_event(event),
            StreamWire::Messages => self.on_messages_event(event),
        }
    }

    fn text_chunk(&mut self, out: &mut Vec<String>, delta: &str) {
        if delta.is_empty() {
            return;
        }
        self.open(out);
        out.push(sse(&chunk_json(
            &self.id,
            &self.model,
            json!({ "content": delta }),
            None,
        )));
    }

    fn tool_chunk(&mut self, out: &mut Vec<String>, index: usize, delta: Value) {
        self.open(out);
        out.push(sse(&chunk_json(
            &self.id,
            &self.model,
            json!({ "tool_calls": [{ "index": index, "function": delta }] }),
            None,
        )));
    }

    /// Index of the tool call with `id`, allocating the next one when unknown.
    fn tool_index(&mut self, id: &str) -> usize {
        let next = self.tool_index_by_id.len();
        *self.tool_index_by_id.entry(id.to_string()).or_insert(next)
    }

    fn on_responses_event(&mut self, ev: &Value) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        let ev_type = ev.get("type").and_then(Value::as_str).unwrap_or("");
        match ev_type {
            "response.output_text.delta" => {
                if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                    self.text_chunk(&mut out, d);
                }
            }
            "response.function_call_arguments.delta" => {
                let id = ev.get("item_id").and_then(Value::as_str).unwrap_or("");
                let idx = self.tool_index(id);
                if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                    self.args_started.insert(id.to_string());
                    self.tool_chunk(&mut out, idx, json!({ "arguments": d }));
                }
            }
            "response.output_item.added" | "response.output_item.done" => {
                let is_done = ev_type == "response.output_item.done";
                if let Some(item) = ev
                    .get("item")
                    .filter(|i| i.get("type").and_then(Value::as_str) == Some("function_call"))
                {
                    let id = item.get("id").and_then(Value::as_str).unwrap_or("");
                    let fresh = !self.tool_index_by_id.contains_key(id);
                    let idx = self.tool_index(id);
                    let call_id = item.get("call_id").and_then(Value::as_str).unwrap_or("");
                    let name = item.get("name").and_then(Value::as_str).unwrap_or("");
                    let args = item.get("arguments").and_then(Value::as_str).unwrap_or("");
                    self.remember_tool_call(call_id);
                    // Declare the call once, on `added`. Upstreams that skip
                    // `added` and only send `done` declare it there instead.
                    if fresh || !is_done {
                        self.open(&mut out);
                        out.push(sse(&chunk_json(
                            &self.id,
                            &self.model,
                            json!({ "tool_calls": [{
                                "index": idx,
                                "id": call_id,
                                "type": "function",
                                "function": { "name": name, "arguments": "" },
                            }] }),
                            None,
                        )));
                    }
                    // Upstreams that never stream argument deltas carry the
                    // whole call in `done`. Emit the arguments then, exactly once.
                    if is_done && !args.is_empty() && !self.args_started.contains(id) {
                        self.args_started.insert(id.to_string());
                        self.tool_chunk(&mut out, idx, json!({ "arguments": args }));
                    }
                }
            }
            "response.completed" | "response.incomplete" => {
                if let Some(resp) = ev.get("response") {
                    read_responses_usage(resp, &mut self.responses_usage);
                }
                let reason = crate::api::stream_end::responses_finish_reason(ev);
                if reason.is_none() {
                    if let Some(items) = ev["response"]["output"].as_array() {
                        for item in items.iter().filter(|i| i["type"] == "function_call") {
                            out.extend(self.on_responses_event(
                                &json!({"type":"response.output_item.done", "item":item}),
                            )?);
                        }
                    }
                }
                out.extend(self.finish_with_reason(reason));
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

impl ChatStreamTranslator {
    fn on_messages_event(&mut self, ev: &Value) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        let ev_type = ev.get("type").and_then(Value::as_str).unwrap_or("");
        match ev_type {
            "content_block_start" => {
                let index = ev.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                self.block_index = Some(index);
                if let Some(block) = ev
                    .get("content_block")
                    .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
                {
                    let id = block.get("id").and_then(Value::as_str).unwrap_or("");
                    let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                    self.remember_tool_call(id);
                    // Keyed by block index: argument deltas below only know the
                    // block they belong to, never the tool id.
                    let idx = self.tool_index(&block_key(index));
                    self.open(&mut out);
                    out.push(sse(&chunk_json(
                        &self.id,
                        &self.model,
                        json!({ "tool_calls": [{
                            "index": idx,
                            "id": id,
                            "type": "function",
                            "function": { "name": name, "arguments": "" },
                        }] }),
                        None,
                    )));
                }
            }
            "content_block_delta" => {
                match ev
                    .get("delta")
                    .and_then(|d| d.get("type"))
                    .and_then(Value::as_str)
                {
                    Some("text_delta") => {
                        if let Some(t) = ev
                            .get("delta")
                            .and_then(|d| d.get("text"))
                            .and_then(Value::as_str)
                        {
                            self.text_chunk(&mut out, t);
                        }
                    }
                    Some("input_json_delta") => {
                        if let Some(current) = self.block_index {
                            let idx = self.tool_index(&block_key(current));
                            if let Some(p) = ev
                                .get("delta")
                                .and_then(|d| d.get("partial_json"))
                                .and_then(Value::as_str)
                            {
                                self.tool_chunk(&mut out, idx, json!({ "arguments": p }));
                            }
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                self.block_index = None;
            }
            "message_start" => {
                if let Some(u) = ev.get("message").and_then(|m| m.get("usage")) {
                    self.messages_usage.observe(u, false);
                }
            }
            "message_delta" => {
                if let Some(reason) = ev["delta"]["stop_reason"].as_str() {
                    self.message_stop_reason = Some(reason.to_string());
                }
                if let Some(u) = ev.get("usage") {
                    self.messages_usage.observe(u, true);
                }
            }
            "message_stop" => {
                let reason = self
                    .message_stop_reason
                    .as_deref()
                    .and_then(crate::api::stream_end::messages_finish_reason);
                out.extend(self.finish_with_reason(reason));
            }
            "error" => {
                let msg = ev
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("upstream stream failed");
                return Err(msg.to_string());
            }
            _ => {}
        }
        Ok(out)
    }
}
