//! Terminal events, not HTTP EOF, define success for both upstream SSE wires.
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};

use crate::config::Protocol;
use crate::upstream::sse::{SseFrame, SseParser};

pub(super) type Tx = mpsc::Sender<Result<Bytes, std::io::Error>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum End {
    Completed,
    Incomplete,
    UpstreamError,
    ClientDisconnected,
    ServerShutdown,
    TransportError,
    InvalidSse,
    MissingTerminal,
    InvalidTool,
    IdleTimeout,
}

impl End {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Incomplete => "incomplete",
            Self::UpstreamError => "upstream_error_event",
            Self::ClientDisconnected | Self::ServerShutdown => "cancelled",
            Self::IdleTimeout => "upstream_timeout",
            _ => "upstream_stream_error",
        }
    }

    pub(super) fn error_code(self) -> Option<String> {
        Some(
            match self {
                Self::Completed | Self::Incomplete => return None,
                Self::UpstreamError => "upstream_stream_error_event",
                Self::ClientDisconnected => "client_disconnected",
                Self::ServerShutdown => "server_shutdown",
                Self::TransportError => "upstream_stream_error",
                Self::InvalidSse => "invalid_upstream_sse",
                Self::MissingTerminal => "upstream_missing_terminal",
                Self::InvalidTool => "invalid_upstream_tool_call",
                Self::IdleTimeout => "stream_idle_timeout",
            }
            .into(),
        )
    }

    pub(super) fn forward_event(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Incomplete | Self::UpstreamError
        )
    }

    pub(super) fn allows_usage_estimate(self) -> bool {
        matches!(self, Self::Completed | Self::Incomplete)
    }
}

pub(super) struct StreamOutcome {
    pub(super) end: End,
    pub(super) first_byte_at: Option<Instant>,
    pub(super) output_bytes: u64,
}

#[derive(Default)]
struct StreamOutputEstimator {
    delta_text_bytes: u64,
    done_item_text_bytes: u64,
    completed_text_bytes: u64,
    delta_tool_bytes: u64,
    seen_tool_names: HashSet<String>,
    seen_tool_args: HashSet<String>,
}

impl StreamOutputEstimator {
    fn observe(&mut self, protocol: Protocol, ev: &Value) {
        let kind = event_type(ev);
        match protocol {
            Protocol::Responses => match kind {
                "response.output_text.delta"
                | "response.refusal.delta"
                | "response.reasoning_text.delta"
                | "response.reasoning_summary_text.delta" => {
                    if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                        self.delta_text_bytes =
                            self.delta_text_bytes.saturating_add(d.len() as u64);
                    }
                }
                "response.function_call_arguments.delta" => {
                    if let Some(id) = ev
                        .get("item_id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        self.seen_tool_args.insert(id.to_string());
                    }
                    if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                        self.delta_tool_bytes =
                            self.delta_tool_bytes.saturating_add(d.len() as u64);
                    }
                }
                "response.output_item.added" => {
                    if let Some(item) = ev.get("item") {
                        if item.get("type").and_then(Value::as_str) == Some("function_call") {
                            self.observe_responses_tool_item(item, false);
                        }
                    }
                }
                "response.output_item.done" => {
                    if let Some(item) = ev.get("item") {
                        if item.get("type").and_then(Value::as_str) == Some("function_call") {
                            self.observe_responses_tool_item(item, true);
                        } else {
                            self.done_item_text_bytes = self
                                .done_item_text_bytes
                                .saturating_add(responses_item_text_bytes(item));
                        }
                    }
                }
                "response.completed" | "response.incomplete" => {
                    if let Some(items) = ev
                        .get("response")
                        .and_then(|r| r.get("output"))
                        .and_then(Value::as_array)
                    {
                        let mut total_text = 0u64;
                        for item in items {
                            if item.get("type").and_then(Value::as_str) == Some("function_call") {
                                self.observe_responses_tool_item(item, true);
                            } else {
                                total_text =
                                    total_text.saturating_add(responses_item_text_bytes(item));
                            }
                        }
                        if total_text > 0 {
                            self.completed_text_bytes = total_text;
                        }
                    }
                }
                _ => {}
            },
            Protocol::Messages => match kind {
                "content_block_start" => {
                    if let Some(cb) = ev.get("content_block") {
                        match cb.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                if let Some(t) = cb.get("text").and_then(Value::as_str) {
                                    self.delta_text_bytes =
                                        self.delta_text_bytes.saturating_add(t.len() as u64);
                                }
                            }
                            Some("thinking") => {
                                if let Some(t) = cb.get("thinking").and_then(Value::as_str) {
                                    self.delta_text_bytes =
                                        self.delta_text_bytes.saturating_add(t.len() as u64);
                                }
                            }
                            Some("tool_use") => {
                                if let Some(n) = cb.get("name").and_then(Value::as_str) {
                                    self.delta_tool_bytes =
                                        self.delta_tool_bytes.saturating_add(n.len() as u64);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "content_block_delta" => {
                    if let Some(delta) = ev.get("delta") {
                        match delta.get("type").and_then(Value::as_str) {
                            Some("text_delta") => {
                                if let Some(t) = delta.get("text").and_then(Value::as_str) {
                                    self.delta_text_bytes =
                                        self.delta_text_bytes.saturating_add(t.len() as u64);
                                }
                            }
                            Some("thinking_delta") => {
                                if let Some(t) = delta.get("thinking").and_then(Value::as_str) {
                                    self.delta_text_bytes =
                                        self.delta_text_bytes.saturating_add(t.len() as u64);
                                }
                            }
                            Some("input_json_delta") => {
                                if let Some(p) = delta.get("partial_json").and_then(Value::as_str) {
                                    self.delta_tool_bytes =
                                        self.delta_tool_bytes.saturating_add(p.len() as u64);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            },
        }
    }

    fn observe_responses_tool_item(&mut self, item: &Value, include_args: bool) {
        let key = item
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                item.get("call_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            });
        let Some(key) = key else {
            return;
        };
        if self.seen_tool_names.insert(key.to_string()) {
            if let Some(name) = item.get("name").and_then(Value::as_str) {
                self.delta_tool_bytes = self.delta_tool_bytes.saturating_add(name.len() as u64);
            }
        }
        if include_args && self.seen_tool_args.insert(key.to_string()) {
            if let Some(args) = item.get("arguments").and_then(Value::as_str) {
                self.delta_tool_bytes = self.delta_tool_bytes.saturating_add(args.len() as u64);
            }
        }
    }

    fn total_bytes(&self) -> u64 {
        let text = if self.delta_text_bytes > 0 {
            self.delta_text_bytes
        } else if self.completed_text_bytes > 0 {
            self.completed_text_bytes
        } else {
            self.done_item_text_bytes
        };
        text.saturating_add(self.delta_tool_bytes)
    }
}

fn responses_item_text_bytes(item: &Value) -> u64 {
    let mut bytes = 0u64;
    if let Some(parts) = item.get("content").and_then(Value::as_array) {
        for part in parts {
            for field in ["text", "refusal"] {
                if let Some(s) = part.get(field).and_then(Value::as_str) {
                    bytes = bytes.saturating_add(s.len() as u64);
                }
            }
        }
    }
    if let Some(summary) = item.get("summary").and_then(Value::as_array) {
        for part in summary {
            if let Some(s) = part.get("text").and_then(Value::as_str) {
                bytes = bytes.saturating_add(s.len() as u64);
            }
        }
    }
    bytes
}

#[derive(Default)]
struct Tool {
    id: String,
    args: String,
    done: bool,
}

#[derive(Default)]
struct Progress {
    tools: HashMap<String, Tool>,
    stop_reason: Option<String>,
    argument_bytes: usize,
}

pub(super) fn event_type(ev: &Value) -> &str {
    ev.get("type").and_then(Value::as_str).unwrap_or("")
}

fn response_incomplete(ev: &Value) -> bool {
    event_type(ev) == "response.incomplete" || ev["response"]["status"] == "incomplete"
}

pub(super) fn responses_finish_reason(ev: &Value) -> Option<&'static str> {
    response_incomplete(ev).then(|| {
        if ev["response"]["incomplete_details"]["reason"] == "content_filter" {
            "content_filter"
        } else {
            "length"
        }
    })
}

pub(super) fn messages_finish_reason(reason: &str) -> Option<&'static str> {
    match reason {
        "max_tokens" | "pause_turn" | "model_context_window_exceeded" => Some("length"),
        "refusal" => Some("content_filter"),
        _ => None,
    }
}

fn json_object(s: &str) -> bool {
    serde_json::from_str::<Value>(s).is_ok_and(|v| v.is_object())
}

impl Progress {
    fn delta(&mut self, key: &str, delta: &str) -> Result<(), End> {
        let tool = self.tools.get_mut(key).ok_or(End::InvalidTool)?;
        self.argument_bytes = self.argument_bytes.saturating_add(delta.len());
        if tool.done || self.argument_bytes > 4 * 1024 * 1024 {
            return Err(End::InvalidTool);
        }
        tool.args.push_str(delta);
        Ok(())
    }

    fn responses_tool(&mut self, item: &Value, done: bool) -> Result<(), End> {
        let key = item["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or(End::InvalidTool)?;
        let id = item["call_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or(End::InvalidTool)?;
        if item["name"].as_str().is_none_or(str::is_empty) {
            return Err(End::InvalidTool);
        }
        let tool = self.tools.entry(key.into()).or_default();
        if !tool.id.is_empty() && tool.id != id {
            return Err(End::InvalidTool);
        }
        tool.id = id.into();
        if done {
            let args = item["arguments"].as_str().unwrap_or(&tool.args);
            if !json_object(args) || (!tool.args.is_empty() && tool.args != args) {
                return Err(End::InvalidTool);
            }
            tool.done = true;
        }
        Ok(())
    }

    fn observe(&mut self, protocol: Protocol, ev: &Value) -> Result<Option<End>, End> {
        let kind = event_type(ev);
        if kind == "error" || (protocol == Protocol::Responses && kind == "response.failed") {
            return Ok(Some(End::UpstreamError));
        }
        let complete = match protocol {
            Protocol::Responses => match kind {
                "response.output_item.added" | "response.output_item.done"
                    if ev["item"]["type"] == "function_call" =>
                {
                    self.responses_tool(&ev["item"], kind == "response.output_item.done")?;
                    None
                }
                "response.function_call_arguments.delta" => {
                    self.delta(
                        ev["item_id"].as_str().unwrap_or(""),
                        ev["delta"].as_str().unwrap_or(""),
                    )?;
                    None
                }
                "response.completed" | "response.incomplete" => {
                    let response = &ev["response"];
                    if response["id"].as_str().is_none_or(str::is_empty) {
                        return Ok(None);
                    }
                    if response_incomplete(ev) {
                        return Ok(Some(End::Incomplete));
                    }
                    if response["status"]
                        .as_str()
                        .is_some_and(|s| s != "completed")
                    {
                        return Err(End::InvalidSse);
                    }
                    if let Some(items) = response["output"].as_array() {
                        for item in items.iter().filter(|i| i["type"] == "function_call") {
                            self.responses_tool(item, true)?;
                        }
                    }
                    Some(End::Completed)
                }
                _ => None,
            },
            Protocol::Messages => match kind {
                "content_block_start" if ev["content_block"]["type"] == "tool_use" => {
                    let block = &ev["content_block"];
                    let key = ev["index"].as_u64().ok_or(End::InvalidTool)?.to_string();
                    let id = block["id"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .ok_or(End::InvalidTool)?;
                    if block["name"].as_str().is_none_or(str::is_empty)
                        || self.tools.contains_key(&key)
                    {
                        return Err(End::InvalidTool);
                    }
                    self.tools.insert(
                        key,
                        Tool {
                            id: id.into(),
                            ..Tool::default()
                        },
                    );
                    None
                }
                "content_block_delta" if ev["delta"]["type"] == "input_json_delta" => {
                    let key = ev["index"].as_u64().ok_or(End::InvalidTool)?.to_string();
                    self.delta(&key, ev["delta"]["partial_json"].as_str().unwrap_or(""))?;
                    None
                }
                "content_block_stop" => {
                    if let Some(tool) = ev["index"]
                        .as_u64()
                        .and_then(|i| self.tools.get_mut(&i.to_string()))
                    {
                        if !tool.args.is_empty() && !json_object(&tool.args) {
                            return Err(End::InvalidTool);
                        }
                        tool.done = true;
                    }
                    None
                }
                "message_delta" => {
                    if let Some(reason) = ev["delta"]["stop_reason"].as_str() {
                        if reason == "tool_use"
                            && (self.tools.is_empty() || self.tools.values().any(|t| !t.done))
                        {
                            return Err(End::InvalidTool);
                        }
                        self.stop_reason = Some(reason.into());
                    }
                    None
                }
                "message_stop" => Some(
                    if self
                        .stop_reason
                        .as_deref()
                        .and_then(messages_finish_reason)
                        .is_some()
                    {
                        End::Incomplete
                    } else {
                        End::Completed
                    },
                ),
                _ => None,
            },
        };
        if complete == Some(End::Completed) && self.tools.values().any(|t| !t.done) {
            return Err(End::InvalidTool);
        }
        Ok(complete)
    }
}

pub(super) fn stream_error(protocol: Protocol, end: End) -> Bytes {
    let code = end
        .error_code()
        .unwrap_or_else(|| "upstream_incomplete".into());
    let error = match protocol {
        Protocol::Responses => {
            json!({"type":"error", "code":code, "message":"upstream stream ended without a valid completion"})
        }
        Protocol::Messages => {
            json!({"type":"error", "error":{"type":"api_error", "message":format!("upstream stream ended without a valid completion ({code})")}})
        }
    };
    Bytes::from(format!("event: error\ndata: {error}\n\n"))
}

/// Shared lifecycle for raw and translated streams. Inspect terminal frames *before*
/// forwarding them so a malformed tool call cannot acquire a success marker.
pub(super) async fn forward_sse(
    response: reqwest::Response,
    protocol: Protocol,
    tx: &Tx,
    mut shutdown: watch::Receiver<bool>,
    idle: Duration,
    mut forward: impl FnMut(SseFrame, Option<Value>, Option<End>) -> Result<Vec<Bytes>, End>,
    mut record_tools: impl FnMut(&str),
) -> StreamOutcome {
    let mut stream = response.bytes_stream();
    let mut parser = SseParser::new();
    let mut progress = Progress::default();
    let mut output_estimator = StreamOutputEstimator::default();
    let mut first = None;
    let end = 'relay: loop {
        let chunk = tokio::select! {
            biased;
            _ = tx.closed() => break End::ClientDisconnected,
            _ = shutdown.wait_for(|flag| *flag) => break End::ServerShutdown,
            next = tokio::time::timeout(idle, stream.next()) => match next {
                Ok(Some(Ok(chunk))) => Some(chunk),
                Ok(Some(Err(_))) => break End::TransportError,
                Ok(None) => None,
                Err(_) => break End::IdleTimeout,
            },
        };
        let frames = match &chunk {
            Some(bytes) => parser.push_chunk(bytes),
            None => parser.finish(),
        };
        let Ok(frames) = frames else {
            break End::InvalidSse;
        };
        for frame in frames {
            if !frame.is_comment_only && !frame.data.is_empty() {
                first.get_or_insert_with(Instant::now);
            }
            // Support SSE event names for error envelopes without a JSON type,
            // but do not accept a bare terminal event name with empty data/JSON.
            let mut event = serde_json::from_str::<Value>(&frame.data).ok();
            let named_error = matches!(frame.event.as_deref(), Some("error" | "response.failed"));
            if named_error && event.as_ref().is_none_or(|e| event_type(e).is_empty()) {
                event = Some(json!({"type":"error"}));
            }
            let terminal = match event
                .as_ref()
                .map(|ev| progress.observe(protocol, ev))
                .transpose()
            {
                Ok(end) => end.flatten(),
                Err(end) => break 'relay end,
            };
            let terminal_type = |kind: &str| match protocol {
                Protocol::Responses => matches!(kind, "response.completed" | "response.incomplete"),
                Protocol::Messages => kind == "message_stop",
            };
            if terminal.is_none()
                && (frame.event.as_deref().is_some_and(terminal_type)
                    || event
                        .as_ref()
                        .is_some_and(|ev| terminal_type(event_type(ev))))
            {
                continue;
            }
            if let Some(ev) = event.as_ref() {
                output_estimator.observe(protocol, ev);
            }
            if terminal == Some(End::Completed) {
                for tool in progress.tools.values() {
                    record_tools(&tool.id);
                }
            }
            let outgoing = match forward(frame, event, terminal) {
                Ok(chunks) => chunks,
                Err(end) => break 'relay end,
            };
            for bytes in outgoing {
                let sent = tokio::select! {
                    res = tx.send(Ok(bytes)) => res,
                    _ = shutdown.wait_for(|flag| *flag) => break 'relay End::ServerShutdown,
                };
                if sent.is_err() {
                    break 'relay End::ClientDisconnected;
                }
            }
            if let Some(end) = terminal {
                debug_assert!(end.forward_event());
                break 'relay end;
            }
        }
        if chunk.is_none() {
            break End::MissingTerminal;
        }
    };
    StreamOutcome {
        end,
        first_byte_at: first,
        output_bytes: output_estimator.total_bytes(),
    }
}
