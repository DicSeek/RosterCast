//! Inbound OpenAI Chat Completions ↔ gateway-native translation.
//!
//! Chat Completions is an *inbound-only* wire format: the gateway never speaks it
//! upstream. A chat request is parsed for routing signals, then translated to
//! whichever upstream protocol the router selected (Responses or Messages), and
//! the upstream reply (JSON or SSE) is translated back to chat shape.

use serde_json::{Map, Value};

use crate::affinity::AffinityKey;
use crate::api::errors::GatewayError;
use crate::config::Protocol;
use crate::routing::{DifficultyInput, RequiredCapabilities, ToolResultSignal};
use axum::http::StatusCode;

pub fn chat_error(status: StatusCode, code: &'static str, message: String) -> GatewayError {
    GatewayError::new(Protocol::Responses, status, code, message)
}

/// Error shape understood by OpenAI-compatible clients (Antigravity, Gemini CLI...).
/// Chat inbound errors are reported in the OpenAI error envelope, which is what
/// `GatewayError` already emits for the `Responses` protocol.
pub type ChatError = GatewayError;

fn push_text(out: &mut String, text: &str) {
    if !text.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(text);
    }
}

/// Flattens a chat content value into plain text and reports image parts.
pub fn content_text(content: Option<&Value>) -> (String, bool) {
    let mut out = String::new();
    let mut has_image = false;
    match content {
        Some(Value::String(s)) => out.push_str(s),
        Some(Value::Array(parts)) => {
            for part in parts {
                let part_type = part.get("type").and_then(Value::as_str).unwrap_or("");
                match part_type {
                    "text" => {
                        if let Some(t) = part.get("text").and_then(Value::as_str) {
                            push_text(&mut out, t);
                        }
                    }
                    "image_url" => has_image = true,
                    _ => {}
                }
            }
        }
        _ => {}
    }
    (out, has_image)
}

pub struct ParsedChatSignals {
    pub capabilities: RequiredCapabilities,
    pub affinity_keys: Vec<AffinityKey>,
    pub has_portable_history: bool,
    pub difficulty: DifficultyInput,
}

pub fn parse_chat_signals(obj: &Map<String, Value>) -> Result<ParsedChatSignals, GatewayError> {
    let mut capabilities = RequiredCapabilities {
        text: true,
        ..Default::default()
    };
    let mut tool_history = super::tool_history::ToolHistory::default();
    let mut difficulty = DifficultyInput::default();
    let mut saw_prior_item = false;
    let mut trailing_tool_result = false;
    let mut current_latest_user: Option<String> = None;

    if let Some(Value::Array(tools)) = obj.get("tools") {
        for tool in tools {
            if tool.get("type").and_then(Value::as_str) == Some("function") {
                capabilities.function_tools = true;
                difficulty.mounted_tool_count += 1;
            }
        }
    }
    let structured = obj
        .get("response_format")
        .and_then(|f| f.get("type"))
        .and_then(Value::as_str)
        .map(|t| matches!(t, "json_schema" | "json_object"))
        .unwrap_or(false);
    if structured {
        capabilities.structured_output = true;
    }

    let empty: Vec<Value> = Vec::new();
    let messages: &[Value] = match obj.get("messages") {
        None | Some(Value::Null) => &empty,
        Some(Value::Array(arr)) => arr.as_slice(),
        Some(_) => return Err(invalid_request("'messages' must be an array")),
    };

    for msg in messages {
        let m = match msg.as_object() {
            Some(m) => m,
            None => return Err(invalid_request("every 'messages' entry must be an object")),
        };
        let role = m
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();

        match role.as_str() {
            "system" | "developer" => {
                let (txt, _) = content_text(m.get("content"));
                difficulty.system_prompt_chars += txt.chars().count();
            }
            "assistant" => {
                tool_history.assistant();
                if let Some(calls) = m.get("tool_calls").and_then(Value::as_array) {
                    for call in calls {
                        capabilities.function_tools = true;
                        tool_history.call(call["id"].as_str().unwrap_or(""));
                    }
                }
                saw_prior_item = true;
                difficulty.prior_assistant_turns += 1;
                trailing_tool_result = false;
            }
            "tool" => {
                capabilities.function_tools = true;
                saw_prior_item = true;
                trailing_tool_result = true;
                tool_history.result(m.get("tool_call_id").and_then(Value::as_str).unwrap_or(""));
                let (is_err, snippet) = tool_result_signal(m);
                difficulty.tool_results.push(ToolResultSignal {
                    is_error: is_err,
                    text_snippet: snippet,
                });
            }
            "user" => {
                let (txt, has_img) = content_text(m.get("content"));
                if has_img {
                    capabilities.images = true;
                }
                if let Some(prev_u) = current_latest_user.take() {
                    saw_prior_item = true;
                    difficulty.prior_user_texts.push(prev_u);
                }
                if !txt.trim().is_empty() || has_img {
                    if tool_history.new_user() {
                        difficulty.tool_results.clear();
                    }
                    current_latest_user = Some(txt);
                    // An empty user turn must not clear a pending tool-result signal.
                    trailing_tool_result = false;
                }
            }
            _ => {
                // Unknown role: only inspect it for images so routing stays correct.
                let (_, has_img) = content_text(m.get("content"));
                if has_img {
                    capabilities.images = true;
                }
            }
        }
    }

    if let Some(latest) = current_latest_user {
        difficulty.latest_user_text = latest;
    }
    difficulty.has_unanswered_tool_results = trailing_tool_result;
    difficulty.has_new_user_turn =
        !trailing_tool_result && !difficulty.latest_user_text.trim().is_empty();

    Ok(ParsedChatSignals {
        capabilities,
        affinity_keys: tool_history.pending().collect(),
        has_portable_history: saw_prior_item,
        difficulty,
    })
}

fn tool_result_signal(m: &Map<String, Value>) -> (bool, String) {
    let raw = match m.get("content") {
        Some(Value::String(s)) => s.chars().take(512).collect::<String>(),
        Some(Value::Array(_)) => content_text(m.get("content")).0.chars().take(512).collect(),
        Some(other) => other.to_string().chars().take(512).collect(),
        None => String::new(),
    };
    let mut is_err = false;
    if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
        if parsed.get("is_error").and_then(Value::as_bool) == Some(true)
            || parsed.get("ok").and_then(Value::as_bool) == Some(false)
            || parsed.get("error").is_some()
        {
            is_err = true;
        }
    }
    (is_err, raw)
}

fn invalid_request(msg: impl Into<String>) -> GatewayError {
    chat_error(StatusCode::BAD_REQUEST, "invalid_request", msg.into())
}

// ---------------------------------------------------------------------------
// Request translation: Chat → upstream
// ---------------------------------------------------------------------------
// ---------------------------------------------------------------------------
// Request translation: Chat → upstream
// ---------------------------------------------------------------------------

/// A translated chat request without a model, ready to be rendered per candidate.
pub enum TranslatedRequest {
    Responses(Map<String, Value>),
    Messages(Map<String, Value>),
}

impl TranslatedRequest {
    pub fn protocol(&self) -> Protocol {
        match self {
            TranslatedRequest::Responses(_) => Protocol::Responses,
            TranslatedRequest::Messages(_) => Protocol::Messages,
        }
    }

    /// Serialized body for one concrete upstream model.
    pub fn body_for(&self, model_id: &str) -> Result<Vec<u8>, GatewayError> {
        let mut value = match self {
            TranslatedRequest::Responses(m) => Value::Object(m.clone()),
            TranslatedRequest::Messages(m) => Value::Object(m.clone()),
        };
        if let Some(map) = value.as_object_mut() {
            map.insert("model".into(), Value::String(model_id.into()));
        }
        serde_json::to_vec(&value).map_err(|_| {
            chat_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "serialization_error",
                "failed to serialize upstream request".into(),
            )
        })
    }
}
