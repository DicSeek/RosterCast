//! Request translation: OpenAI Chat Completions → neutral conversation model.
//!
//! The neutral model is the smallest shape both upstream wire formats can be
//! rendered into. Anything a format cannot express is dropped, never rejected,
//! so that a wide range of OpenAI-compatible clients works out of the box.

use serde_json::{Map, Value};

use crate::config::Protocol;

/// One content block of a chat message.
#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Text(String),
    Image {
        url: String,
    },
    /// A tool call made by the assistant, with raw (string) JSON arguments.
    ToolCall {
        id: String,
        name: String,
        arguments: String,
    },
    /// The output of a tool, as returned in a `role: "tool"` message.
    ToolOutput {
        call_id: String,
        content: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Msg {
    /// One of `system`, `user`, `assistant`, `tool`.
    pub role: String,
    pub blocks: Vec<Block>,
}

fn role_of(m: &Map<String, Value>) -> String {
    m.get("role")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase()
}

/// Converts the `messages` array of a chat request into the neutral model.
pub fn normalize_messages(obj: &Map<String, Value>) -> Result<Vec<Msg>, String> {
    let messages = match obj.get("messages") {
        Some(Value::Array(arr)) => arr,
        _ => return Err("'messages' must be an array".to_string()),
    };

    let mut out: Vec<Msg> = Vec::new();
    for msg in messages {
        let m = msg
            .as_object()
            .ok_or_else(|| "every 'messages' entry must be an object".to_string())?;
        let role = role_of(m);
        let mut blocks = Vec::new();

        for part in content_parts(m.get("content")) {
            match part {
                ContentPart::Text(t) => blocks.push(Block::Text(t)),
                ContentPart::Image { url } => blocks.push(Block::Image { url }),
            }
        }
        if let Some(Value::Array(calls)) = m.get("tool_calls") {
            for call in calls {
                let f = call
                    .get("function")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        "each assistant tool call must include a function".to_string()
                    })?;
                let arguments = match f.get("arguments") {
                    Some(Value::String(s)) => serde_json::from_str::<Value>(s)
                        .ok()
                        .filter(Value::is_object)
                        .map(|_| s.clone()),
                    Some(v) if v.is_object() => Some(v.to_string()),
                    Some(Value::Null) | None => Some("{}".to_string()),
                    _ => None,
                }
                .ok_or_else(|| {
                    "tool history contains incomplete or invalid JSON arguments".to_string()
                })?;
                blocks.push(Block::ToolCall {
                    id: call
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    name: f
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    arguments,
                });
            }
        }
        if role == "tool" {
            let text = blocks
                .iter()
                .filter_map(|b| match b {
                    Block::Text(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            let call_id = m
                .get("tool_call_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            out.push(Msg {
                role,
                blocks: vec![Block::ToolOutput {
                    call_id,
                    content: text,
                }],
            });
            continue;
        }
        out.push(Msg { role, blocks });
    }
    Ok(out)
}

enum ContentPart {
    Text(String),
    Image { url: String },
}

fn content_parts(content: Option<&Value>) -> Vec<ContentPart> {
    let mut out = Vec::new();
    match content {
        Some(Value::String(s)) => out.push(ContentPart::Text(s.clone())),
        Some(Value::Array(arr)) => {
            for part in arr {
                match part.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text" => {
                        if let Some(t) = part.get("text").and_then(Value::as_str) {
                            out.push(ContentPart::Text(t.to_string()));
                        }
                    }
                    "image_url" => {
                        let url = match part.get("image_url") {
                            Some(Value::String(u)) => Some(u.clone()),
                            Some(Value::Object(o)) => {
                                o.get("url").and_then(Value::as_str).map(str::to_string)
                            }
                            _ => None,
                        };
                        if let Some(url) = url {
                            out.push(ContentPart::Image { url });
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    out
}

use serde_json::json;

/// Renders the neutral conversation as an OpenAI Responses `input` array.
/// Every message carries its role explicitly, so no position rules are needed.
pub fn render_responses_input(msgs: &[Msg]) -> Vec<Value> {
    let mut input: Vec<Value> = Vec::new();
    for msg in msgs {
        match msg.role.as_str() {
            "system" | "developer" => {
                let text = joined_text(&msg.blocks);
                if !text.is_empty() {
                    input.push(json!({ "role": msg.role, "content": text }));
                }
                for block in &msg.blocks {
                    if let Block::Image { url } = block {
                        input.push(json!({
                            "role": "user",
                            "content": [{ "type": "input_image", "image_url": url }],
                        }));
                    }
                }
            }
            "user" => {
                if msg.blocks.is_empty() {
                    continue;
                }
                let content: Vec<Value> = msg
                    .blocks
                    .iter()
                    .map(|b| match b {
                        Block::Text(t) => json!({ "type": "input_text", "text": t }),
                        Block::Image { url } => json!({ "type": "input_image", "image_url": url }),
                        Block::ToolCall { .. } | Block::ToolOutput { .. } => Value::Null,
                    })
                    .filter(|v| !v.is_null())
                    .collect();
                input.push(json!({ "role": "user", "content": content }));
            }
            "assistant" => {
                let text = joined_text(&msg.blocks);
                let has_calls = msg
                    .blocks
                    .iter()
                    .any(|b| matches!(b, Block::ToolCall { .. }));
                // Emit the assistant turn whenever it carries anything at all:
                // tool-call items must follow an assistant message, even an empty one.
                if !text.is_empty() || has_calls {
                    input.push(json!({ "role": "assistant", "content": text }));
                }
                for block in &msg.blocks {
                    if let Block::ToolCall {
                        id,
                        name,
                        arguments,
                    } = block
                    {
                        input.push(json!({
                            "type": "function_call",
                            "call_id": id,
                            "name": name,
                            "arguments": arguments,
                        }));
                    }
                }
            }
            "tool" => {
                for block in &msg.blocks {
                    if let Block::ToolOutput { call_id, content } = block {
                        input.push(json!({
                            "type": "function_call_output",
                            "call_id": call_id,
                            "output": content,
                        }));
                    }
                }
            }
            _ => {}
        }
    }
    input
}

fn joined_text(blocks: &[Block]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            Block::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Renders the neutral conversation as Anthropic Messages.
/// Returns `(system_prompt, messages)`. Anthropic requires alternating user /
/// assistant blocks and has no system or tool roles, so consecutive messages of
/// one side are merged and tool activity is folded into them.
pub fn render_messages(msgs: &[Msg]) -> (Option<String>, Vec<Value>) {
    let mut system_parts: Vec<String> = Vec::new();
    // (role, content blocks); role is only ever "user" or "assistant".
    let mut turns: Vec<(&'static str, Vec<Value>)> = Vec::new();

    for msg in msgs {
        match msg.role.as_str() {
            "system" | "developer" => {
                let text = joined_text(&msg.blocks);
                if !text.is_empty() {
                    system_parts.push(text);
                }
            }
            "assistant" => {
                let mut blocks: Vec<Value> = Vec::new();
                let text = joined_text(&msg.blocks);
                if !text.is_empty() {
                    blocks.push(json!({ "type": "text", "text": text }));
                }
                for b in &msg.blocks {
                    if let Block::ToolCall {
                        id,
                        name,
                        arguments,
                    } = b
                    {
                        blocks.push(json!({
                            "type": "tool_use",
                            "id": id,
                            "name": name,
                            "input": arguments.parse::<Value>().unwrap_or_else(|_| json!({})),
                        }));
                    }
                }
                if !blocks.is_empty() {
                    match turns.last_mut() {
                        Some((role, existing)) if *role == "assistant" => existing.extend(blocks),
                        _ => turns.push(("assistant", blocks)),
                    }
                }
            }
            "tool" => {
                let blocks: Vec<Value> = msg
                    .blocks
                    .iter()
                    .filter_map(|b| match b {
                        Block::ToolOutput { call_id, content } => Some(json!({
                            "type": "tool_result",
                            "tool_use_id": call_id,
                            "content": content,
                        })),
                        _ => None,
                    })
                    .collect();
                if !blocks.is_empty() {
                    match turns.last_mut() {
                        Some((role, existing)) if *role == "user" => existing.extend(blocks),
                        _ => turns.push(("user", blocks)),
                    }
                }
            }
            "user" => {
                let blocks: Vec<Value> = msg
                    .blocks
                    .iter()
                    .filter_map(|b| match b {
                        Block::Text(t) => Some(json!({ "type": "text", "text": t })),
                        Block::Image { url } => Some(image_block(url)),
                        _ => None,
                    })
                    .collect();
                if !blocks.is_empty() {
                    match turns.last_mut() {
                        Some((role, existing)) if *role == "user" => existing.extend(blocks),
                        _ => turns.push(("user", blocks)),
                    }
                }
            }
            _ => {}
        }
    }

    let messages: Vec<Value> = turns
        .into_iter()
        .map(|(role, content)| json!({ "role": role, "content": content }))
        .collect();
    let system = (!system_parts.is_empty()).then(|| system_parts.join("\n"));
    (system, messages)
}

/// Converts chat `tools` (function declarations) between the two upstream shapes.
/// Optional fields are omitted when absent: Anthropic rejects `null` descriptions.
pub fn render_tools(obj: &Map<String, Value>, wire: Protocol) -> Vec<Value> {
    let tools = match obj.get("tools").and_then(Value::as_array) {
        Some(arr) => arr,
        None => return Vec::new(),
    };
    tools
        .iter()
        .filter(|t| t.get("type").and_then(Value::as_str) == Some("function"))
        .filter_map(|t| {
            let f = t.get("function")?;
            let name = f.get("name").and_then(Value::as_str)?;
            let schema = f
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object" }));
            let description = f.get("description").filter(|d| !d.is_null()).cloned();
            Some(match wire {
                Protocol::Responses => {
                    let mut tool =
                        json!({ "type": "function", "name": name, "parameters": schema });
                    put(&mut tool, "description", description);
                    tool
                }
                Protocol::Messages => {
                    let mut tool = json!({ "name": name, "input_schema": schema });
                    put(&mut tool, "description", description);
                    tool
                }
            })
        })
        .collect()
}

/// Sets `key` on `target` only when `value` is `Some`.
fn put(target: &mut Value, key: &str, value: Option<Value>) {
    if let (Some(map), Some(v)) = (target.as_object_mut(), value) {
        map.insert(key.to_string(), v);
    }
}

/// Renders an image for Anthropic Messages. `data:` URLs become base64
/// sources (base64 is what chat clients send); anything else stays a URL source.
fn image_block(url: &str) -> Value {
    match url
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(";base64,"))
    {
        Some((media_type, data)) => json!({
            "type": "image",
            "source": { "type": "base64", "media_type": media_type, "data": data },
        }),
        None => json!({
            "type": "image",
            "source": { "type": "url", "url": url },
        }),
    }
}
