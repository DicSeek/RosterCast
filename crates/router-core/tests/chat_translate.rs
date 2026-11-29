//! Translation tests for the inbound Chat Completions endpoint.
//!
//! These drive the pure translation layer directly: a chat request in, the
//! upstream body out; an upstream reply in, the chat reply out.

use router_core::api::chat_request::{
    normalize_messages, render_messages, render_responses_input, render_tools, Block,
};
use router_core::api::chat_response::{
    completion_json, from_messages_json, from_responses_json, ChatMessage, ChatStreamTranslator,
    StreamWire,
};
use router_core::config::Protocol;
use router_core::upstream::sse::SseParser;
use serde_json::{json, Value};

type ToolCall = (String, String, String);

fn obj(v: Value) -> serde_json::Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn fixture(name: &str) -> Vec<Value> {
    let raw = std::fs::read_to_string(format!("tests/fixtures/{name}")).unwrap();
    let mut parser = SseParser::new();
    let frames = parser.push_chunk(raw.as_bytes()).unwrap();
    frames
        .iter()
        .filter(|f| !f.is_comment_only)
        .map(|f| serde_json::from_str(&f.data).unwrap())
        .collect()
}

/// Feeds upstream events through the translator and returns what a chat client
/// would reconstruct: `(text, [(tool_call_id, name, arguments)], finish_reason)`.
fn run_stream(wire: StreamWire, events: &[Value]) -> (String, Vec<ToolCall>, Option<String>) {
    let mut tr = ChatStreamTranslator::new(wire, "chatcmpl-test", "auto");
    let mut text = String::new();
    let mut tools: Vec<ToolCall> = Vec::new();
    let mut finish = None;
    let mut saw_done = false;
    let mut opened = false;

    let mut chunks = Vec::new();
    for ev in events {
        chunks.extend(tr.on_event(ev).unwrap());
    }
    for line in chunks {
        assert!(
            line.starts_with("data: ") && line.ends_with("\n\n"),
            "bad frame: {line}"
        );
        let body = line.trim_start_matches("data: ").trim();
        if body == "[DONE]" {
            saw_done = true;
            continue;
        }
        let v: Value = serde_json::from_str(body).unwrap();
        assert_eq!(v["object"], "chat.completion.chunk");
        let delta = &v["choices"][0]["delta"];
        if let Some(r) = delta["role"].as_str() {
            assert_eq!(r, "assistant");
            assert!(!opened, "role preamble must be sent exactly once");
            opened = true;
        }
        if let Some(t) = delta["content"].as_str() {
            text.push_str(t);
        }
        let empty: Vec<Value> = Vec::new();
        for tc in delta["tool_calls"].as_array().unwrap_or(&empty) {
            let idx = tc["index"].as_u64().unwrap() as usize;
            while tools.len() <= idx {
                tools.push((String::new(), String::new(), String::new()));
            }
            if let Some(id) = tc["id"].as_str() {
                tools[idx].0 = id.to_string();
            }
            if let Some(n) = tc["function"]["name"].as_str() {
                tools[idx].1.push_str(n);
            }
            if let Some(a) = tc["function"]["arguments"].as_str() {
                tools[idx].2.push_str(a);
            }
        }
        if let Some(fr) = v["choices"][0]["finish_reason"].as_str() {
            finish = Some(fr.to_string());
        }
    }
    assert!(opened, "stream must open with a role preamble");
    assert!(saw_done, "stream must end with [DONE]");
    (text, tools, finish)
}

// --- request translation ---------------------------------------------------

#[test]
fn request_renders_tool_round_trip_into_both_wires() {
    let chat = obj(json!({
        "messages": [
            { "role": "system", "content": "You are terse." },
            { "role": "user", "content": "list files" },
            { "role": "assistant", "content": null, "tool_calls": [{
                "id": "call_1", "type": "function",
                "function": { "name": "ls", "arguments": "{\"dir\":\"src\"}" }
            }]},
            { "role": "tool", "tool_call_id": "call_1", "content": "main.rs" },
            { "role": "user", "content": [{ "type": "text", "text": "thanks" }] }
        ],
        "tools": [{
            "type": "function",
            "function": {
                "name": "ls",
                "description": "List a dir",
                "parameters": { "type": "object" }
            }
        }]
    }));
    let msgs = normalize_messages(&chat).unwrap();

    let input = render_responses_input(&msgs);
    let kinds: Vec<String> = input
        .iter()
        .map(|i| {
            i["type"]
                .as_str()
                .or_else(|| i["role"].as_str())
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            "system",
            "user",
            "assistant",
            "function_call",
            "function_call_output",
            "user"
        ]
    );
    assert_eq!(input[3]["call_id"], "call_1");
    assert_eq!(input[3]["arguments"], "{\"dir\":\"src\"}");
    assert_eq!(input[4]["output"], "main.rs");

    let (system, turns) = render_messages(&msgs);
    assert_eq!(system.as_deref(), Some("You are terse."));
    // user / assistant(tool_use) / user(tool_result + text): 3 alternating turns.
    assert_eq!(turns.len(), 3, "{turns:#?}");
    assert_eq!(turns[0]["role"], "user");
    assert_eq!(turns[1]["role"], "assistant");
    assert_eq!(turns[1]["content"][0]["type"], "tool_use");
    assert_eq!(turns[1]["content"][0]["input"], json!({"dir": "src"}));
    // The tool result and the following user text merge into one user turn.
    assert_eq!(turns[2]["role"], "user");
    assert_eq!(turns[2]["content"][0]["type"], "tool_result");
    assert_eq!(turns[2]["content"][1]["type"], "text");

    let r_tools = render_tools(&chat, Protocol::Responses);
    let m_tools = render_tools(&chat, Protocol::Messages);
    assert_eq!(r_tools[0]["name"], "ls");
    assert!(r_tools[0].get("parameters").is_some());
    assert_eq!(m_tools[0]["name"], "ls");
    assert!(m_tools[0].get("input_schema").is_some());
    // Anthropic rejects null descriptions: a real description stays a string.
    assert!(m_tools[0]["description"].is_string());
}

#[test]
fn tool_without_description_omits_the_key() {
    let chat = obj(json!({
        "tools": [{
            "type": "function",
            "function": { "name": "f", "parameters": { "type": "object" } }
        }]
    }));
    let m_tools = render_tools(&chat, Protocol::Messages);
    assert!(m_tools[0].get("description").is_none());
}

#[test]
fn consecutive_same_role_messages_are_merged_for_messages_wire() {
    let chat = obj(json!({
        "messages": [
            { "role": "user", "content": "a" },
            { "role": "user", "content": "b" },
            { "role": "assistant", "content": "c" }
        ]
    }));
    let msgs = normalize_messages(&chat).unwrap();
    let (system, turns) = render_messages(&msgs);
    assert!(system.is_none());
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0]["content"].as_array().unwrap().len(), 2);
    assert_eq!(msgs[0].blocks, vec![Block::Text("a".into())]);
}

#[test]
fn base64_image_becomes_anthropic_base64_source() {
    let chat = obj(json!({
        "messages": [{
            "role": "user",
            "content": [{
                "type": "image_url",
                "image_url": { "url": "data:image/png;base64,AAAA" }
            }]
        }]
    }));
    let msgs = normalize_messages(&chat).unwrap();
    let (_, turns) = render_messages(&msgs);
    let src = &turns[0]["content"][0]["source"];
    assert_eq!(src["type"], "base64");
    assert_eq!(src["media_type"], "image/png");
    assert_eq!(src["data"], "AAAA");
}

// --- non-streaming replies -------------------------------------------------

#[test]
fn non_streaming_replies_fold_into_chat_messages() {
    let mut msg = ChatMessage::default();
    let mut usage = (0, 0);
    from_responses_json(
        &json!({
            "output": [
                { "type": "message", "content": [{ "type": "output_text", "text": "Hello" }] },
                { "type": "function_call", "call_id": "call_9", "name": "ls", "arguments": "{}" }
            ],
            "usage": { "input_tokens": 12, "output_tokens": 5 }
        }),
        &mut msg,
        &mut usage,
    );
    assert_eq!(msg.content, "Hello");
    assert_eq!(msg.tool_calls[0].0, "call_9");
    assert_eq!(usage, (12, 5));
    let out = completion_json("chatcmpl-1", "auto", &msg, usage);
    assert_eq!(out["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(out["usage"]["total_tokens"], 17);

    let mut msg = ChatMessage::default();
    let mut usage = (0, 0);
    from_messages_json(
        &json!({
            "content": [
                { "type": "text", "text": "Hi" },
                { "type": "tool_use", "id": "toolu_1", "name": "ls", "input": { "dir": "src" } }
            ],
            "usage": { "input_tokens": 7, "output_tokens": 3 }
        }),
        &mut msg,
        &mut usage,
    );
    assert_eq!(msg.content, "Hi");
    assert_eq!(msg.tool_calls[0].0, "toolu_1");
    // Anthropic sends structured input; chat clients expect a JSON string.
    assert_eq!(
        serde_json::from_str::<Value>(&msg.tool_calls[0].2).unwrap(),
        json!({ "dir": "src" })
    );
    assert_eq!(usage, (7, 3));
}

// --- streaming replies -----------------------------------------------------

#[test]
fn responses_text_stream_reassembles_text() {
    let (text, tools, finish) = run_stream(StreamWire::Responses, &fixture("responses_text.sse"));
    assert_eq!(text, "你好，这是流式文本输出。");
    assert!(tools.is_empty());
    assert_eq!(finish.as_deref(), Some("stop"));
}

#[test]
fn responses_tool_stream_reassembles_one_tool_call() {
    let (text, tools, finish) = run_stream(
        StreamWire::Responses,
        &fixture("responses_function_call.sse"),
    );
    assert!(text.is_empty());
    assert_eq!(finish.as_deref(), Some("tool_calls"));
    assert_eq!(
        tools,
        vec![(
            "call_fix_123".to_string(),
            "read_file".to_string(),
            "{\"path\":\"src/main.rs\"}".to_string()
        )]
    );
}

#[test]
fn responses_done_only_tool_call_is_not_lost() {
    // Some upstreams never send `output_item.added` nor argument deltas: the
    // whole call arrives in a single `output_item.done` event.
    let events: Vec<Value> = [
        json!({ "type": "response.created", "response": { "id": "r1" } }),
        json!({ "type": "response.output_item.done", "output_index": 0, "item": {
            "id": "fc_1", "type": "function_call", "call_id": "call_d1",
            "name": "lookup_file", "arguments": "{\"file\":\"lib.rs\"}"
        } }),
        json!({ "type": "response.completed", "response": { "id": "r1", "usage": { "input_tokens": 3, "output_tokens": 2 } } }),
    ]
    .to_vec();
    let (text, tools, finish) = run_stream(StreamWire::Responses, &events);
    assert!(text.is_empty());
    assert_eq!(finish.as_deref(), Some("tool_calls"));
    assert_eq!(
        tools,
        vec![(
            "call_d1".to_string(),
            "lookup_file".to_string(),
            "{\"file\":\"lib.rs\"}".to_string()
        )]
    );
}

#[test]
fn messages_tool_stream_reassembles_one_tool_call() {
    let (text, tools, finish) = run_stream(StreamWire::Messages, &fixture("messages_tool_use.sse"));
    assert!(text.is_empty());
    assert_eq!(finish.as_deref(), Some("tool_calls"));
    assert_eq!(
        tools,
        vec![(
            "toolu_fix_999".to_string(),
            "run_check".to_string(),
            "{\"target\":\"all\"}".to_string()
        )]
    );
}

#[test]
fn messages_text_stream_reassembles_text_and_usage() {
    let events: Vec<Value> = [
        json!({ "type": "message_start", "message": { "usage": { "input_tokens": 9 } } }),
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text" } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "你好" } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "世界" } }),
        json!({ "type": "content_block_stop", "index": 0 }),
        json!({ "type": "message_delta", "usage": { "output_tokens": 4 } }),
        json!({ "type": "message_stop" }),
    ]
    .to_vec();

    let mut tr = ChatStreamTranslator::new(StreamWire::Messages, "chatcmpl-t", "fast");
    for ev in &events {
        tr.on_event(ev).unwrap();
    }
    assert_eq!(tr.usage(), (9, 4));

    let (text, tools, finish) = run_stream(StreamWire::Messages, &events);
    assert_eq!(text, "你好世界");
    assert!(tools.is_empty());
    assert_eq!(finish.as_deref(), Some("stop"));
}

#[test]
fn upstream_error_event_becomes_a_stream_error_and_done() {
    let mut tr = ChatStreamTranslator::new(StreamWire::Responses, "chatcmpl-e", "auto");
    let err = tr
        .on_event(&json!({ "type": "error", "message": "quota exceeded" }))
        .unwrap_err();
    assert!(err.contains("quota exceeded"));
    let frames = tr.finish_with_error(&err);
    assert_eq!(frames.len(), 3, "role preamble, error payload, [DONE]");
    assert!(frames[1].contains("quota exceeded"));
    assert!(frames[2].contains("[DONE]"));
}

#[test]
fn finish_is_idempotent() {
    let mut tr = ChatStreamTranslator::new(StreamWire::Responses, "chatcmpl-i", "auto");
    assert_eq!(tr.finish().len(), 3);
    assert_eq!(tr.finish().len(), 0);
}
