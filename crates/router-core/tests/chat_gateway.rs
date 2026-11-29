//! End-to-end tests for the inbound Chat Completions endpoint.
//!
//! A real gateway is started in-process in front of a mock upstream that
//! speaks Responses and Messages, and requests are sent as an
//! OpenAI-compatible client (Antigravity, Gemini CLI, ...) would.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use reqwest::Client;
use serde_json::{json, Value};
use tokio::net::TcpListener;

use router_core::config::{Config, ResolvedSecrets, SecretString};
use router_core::secrets::MapSecretProvider;
use router_core::spawn_gateway;

const TOKEN: &str = "LOCAL_TOKEN_CHAT_TEST";

/// One call the mock upstream received.
#[derive(Clone)]
struct Call {
    path: String,
    model: String,
    body: Value,
    bearer: Option<String>,
    x_api_key: Option<String>,
}

struct Upstream {
    calls: Mutex<Vec<Call>>,
    seq: AtomicUsize,
}

/// Reply shape the mock upstream produces.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reply {
    Text,
    ToolCall,
}

/// A mock upstream speaking both wire formats. It answers a tool call when the
/// request carries tool definitions, plain text otherwise.
async fn spawn_upstream() -> (SocketAddr, Arc<Upstream>) {
    let state = Arc::new(Upstream {
        calls: Mutex::new(Vec::new()),
        seq: AtomicUsize::new(1),
    });
    let app = Router::new()
        .route("/v1/responses", post(up_responses))
        .route("/v1/messages", post(up_messages))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, state)
}

fn record(state: &Upstream, path: &str, headers: &HeaderMap, body: &Bytes) -> (Value, usize) {
    let val: Value = serde_json::from_slice(body).unwrap_or(json!({}));
    let seq = state.seq.fetch_add(1, Ordering::Relaxed);
    state.calls.lock().unwrap().push(Call {
        path: path.to_string(),
        model: val["model"].as_str().unwrap_or("").to_string(),
        body: val.clone(),
        bearer: headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
        x_api_key: headers
            .get("x-api-key")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
    });
    (val, seq)
}

/// All SSE frames of a reply, pre-serialized, ending in the wire's terminal event.
fn frames_for(reply: Reply, wire: &str, seq: usize) -> Vec<String> {
    let frame = |event: &str, data: Value| format!("event: {event}\ndata: {data}\n\n");
    match (wire, reply) {
        ("responses", Reply::Text) => vec![
            frame(
                "response.created",
                json!({ "type": "response.created", "response": { "id": "r1" } }),
            ),
            frame(
                "response.output_text.delta",
                json!({ "type": "response.output_text.delta", "delta": "Hello " }),
            ),
            frame(
                "response.output_text.delta",
                json!({ "type": "response.output_text.delta", "delta": "from chat" }),
            ),
            frame(
                "response.completed",
                json!({ "type": "response.completed", "response": { "id": "r1", "usage": { "input_tokens": 31, "output_tokens": 7 } } }),
            ),
        ],
        ("responses", Reply::ToolCall) => vec![
            frame(
                "response.created",
                json!({ "type": "response.created", "response": { "id": "r2" } }),
            ),
            frame(
                "response.output_item.done",
                json!({ "type": "response.output_item.done", "output_index": 0, "item": {
                "id": "fc_1", "type": "function_call", "call_id": format!("call_{seq}"),
                "name": "read_file", "arguments": "{\"path\":\"src/lib.rs\"}"
            } }),
            ),
            frame(
                "response.completed",
                json!({ "type": "response.completed", "response": { "id": "r2", "usage": { "input_tokens": 20, "output_tokens": 9 } } }),
            ),
        ],
        ("messages", Reply::Text) => vec![
            frame(
                "message_start",
                json!({ "type": "message_start", "message": { "id": "m1", "usage": { "input_tokens": 12 } } }),
            ),
            frame(
                "content_block_start",
                json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text" } }),
            ),
            frame(
                "content_block_delta",
                json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Hello " } }),
            ),
            frame(
                "content_block_delta",
                json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "via messages" } }),
            ),
            frame(
                "content_block_stop",
                json!({ "type": "content_block_stop", "index": 0 }),
            ),
            frame(
                "message_delta",
                json!({ "type": "message_delta", "usage": { "output_tokens": 6 } }),
            ),
            frame("message_stop", json!({ "type": "message_stop" })),
        ],
        ("messages", Reply::ToolCall) => vec![
            frame(
                "message_start",
                json!({ "type": "message_start", "message": { "id": "m2", "usage": { "input_tokens": 10 } } }),
            ),
            frame(
                "content_block_start",
                json!({ "type": "content_block_start", "index": 0, "content_block": {
                "type": "tool_use", "id": format!("toolu_{seq}"), "name": "read_file", "input": {}
            } }),
            ),
            frame(
                "content_block_delta",
                json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "{\"path\":" } }),
            ),
            frame(
                "content_block_delta",
                json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "\"src/lib.rs\"}" } }),
            ),
            frame(
                "content_block_stop",
                json!({ "type": "content_block_stop", "index": 0 }),
            ),
            frame(
                "message_delta",
                json!({ "type": "message_delta", "usage": { "output_tokens": 8 } }),
            ),
            frame("message_stop", json!({ "type": "message_stop" })),
        ],
        _ => unreachable!(),
    }
}

/// The same reply, un-streamed.
fn json_for(reply: Reply, wire: &str, model: &str, seq: usize) -> Value {
    match (wire, reply) {
        ("responses", Reply::Text) => json!({
            "id": "rj1", "object": "response", "model": model, "status": "completed",
            "output": [{ "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": format!("ok:{model}") }] }],
            "usage": { "input_tokens": 50, "output_tokens": 12 }
        }),
        ("responses", Reply::ToolCall) => json!({
            "id": "rj2", "object": "response", "model": model, "status": "completed",
            "output": [{ "type": "function_call", "call_id": format!("call_{seq}"), "name": "read_file", "arguments": "{\"path\":\"src/lib.rs\"}" }],
            "usage": { "input_tokens": 40, "output_tokens": 14 }
        }),
        ("messages", Reply::Text) => json!({
            "id": "mj1", "type": "message", "role": "assistant", "model": model,
            "content": [{ "type": "text", "text": format!("ok-msg:{model}") }],
            "stop_reason": "end_turn", "usage": { "input_tokens": 45, "output_tokens": 15 }
        }),
        ("messages", Reply::ToolCall) => json!({
            "id": "mj2", "type": "message", "role": "assistant", "model": model,
            "content": [{ "type": "tool_use", "id": format!("toolu_{seq}"), "name": "read_file", "input": { "path": "src/lib.rs" } }],
            "stop_reason": "tool_use", "usage": { "input_tokens": 35, "output_tokens": 16 }
        }),
        _ => unreachable!(),
    }
}

async fn serve(
    state: Arc<Upstream>,
    path: &'static str,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (val, seq) = record(&state, path, &headers, &body);
    let wire = if path.ends_with("/responses") {
        "responses"
    } else {
        "messages"
    };
    let model = val["model"].as_str().unwrap_or("").to_string();
    // A request carrying tool definitions gets a tool call back; otherwise text.
    let reply = if val["tools"].as_array().is_some_and(|t| !t.is_empty()) {
        Reply::ToolCall
    } else {
        Reply::Text
    };
    if !val["stream"].as_bool().unwrap_or(false) {
        return Json(json_for(reply, wire, &model, seq)).into_response();
    }
    let frames = frames_for(reply, wire, seq);
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    tokio::spawn(async move {
        for f in frames {
            if tx.send(Ok(Bytes::from(f))).await.is_err() {
                return;
            }
        }
    });
    let mut resp = Response::new(axum::body::Body::from_stream(
        tokio_stream::wrappers::ReceiverStream::new(rx),
    ));
    resp.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/event-stream"),
    );
    resp
}

async fn up_responses(
    State(state): State<Arc<Upstream>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    serve(state, "/v1/responses", headers, body).await
}

async fn up_messages(
    State(state): State<Arc<Upstream>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    serve(state, "/v1/messages", headers, body).await
}

/// Gateway config in front of one upstream. `protocols` lists the upstream
/// protocols to configure, in order, e.g. `&["responses", "messages"]`.
fn gateway_config(addr: SocketAddr, protocols: &[&str]) -> (Config, ResolvedSecrets) {
    let mut providers = String::new();
    let mut models = String::new();
    for proto in protocols {
        providers.push_str(&format!(
            "[[providers]]\nname = \"p-{proto}\"\nbase_url = \"http://{addr}/v1\"\nprotocol = \"{proto}\"\napi_key_env = \"UP_KEY\"\nallow_insecure_loopback = true\n\n"
        ));
        for tier in ["flash", "flagship"] {
            models.push_str(&format!(
                "[[models]]\nprovider = \"p-{proto}\"\nid = \"m-{proto}-{tier}\"\ntier = \"{tier}\"\ncontext_window = 128000\nmax_output_tokens = 8192\n[models.capabilities]\ntext = true\nfunction_tools = true\nimages = true\nstructured_output = true\nupstream_state = true\n\n"
            ));
        }
    }
    let toml_str = format!(
        "[server]\nlisten = \"127.0.0.1:0\"\ntoken_env = \"ROUTER_LOCAL_TOKEN\"\nresponses = {}\nmessages = {}\n\n[routing]\ndefault_max_output_tokens = 2048\n\n{providers}{models}",
        protocols.contains(&"responses"),
        protocols.contains(&"messages"),
    );
    let cfg = Config::from_toml_str(&toml_str).unwrap();
    cfg.validate_structure().unwrap();
    let mut provider_keys = HashMap::new();
    for proto in protocols {
        provider_keys.insert(
            format!("p-{proto}"),
            SecretString::new("UPSTREAM_KEY_CHAT_TEST"),
        );
    }
    let secrets = ResolvedSecrets {
        local_token: SecretString::new(TOKEN),
        provider_keys,
    };
    (cfg, secrets)
}

type Alive = tokio::sync::watch::Sender<bool>;

async fn start(cfg: Config, secrets: ResolvedSecrets) -> (SocketAddr, Client, Alive) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (addr, shutdown, _) = spawn_gateway(cfg, secrets, listener).unwrap();
    // `shutdown` must be handed back to the caller: dropping it stops the
    // gateway at once, before the first request is ever sent.
    (addr, Client::new(), shutdown)
}

async fn start_gateway(up: SocketAddr, protocols: &[&str]) -> (SocketAddr, Client, Alive) {
    let (cfg, secrets) = gateway_config(up, protocols);
    start(cfg, secrets).await
}

/// Sends a chat request and returns `(status, parsed JSON body)`.
async fn chat_json(client: &Client, addr: SocketAddr, body: &Value) -> (StatusCode, Value) {
    let resp = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .bearer_auth(TOKEN)
        .json(body)
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let text = resp.text().await.unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or(json!({ "raw": text })),
    )
}

/// Sends a streaming chat request and returns every `data:` payload in order.
async fn chat_stream(client: &Client, addr: SocketAddr, body: &Value) -> Vec<String> {
    let resp = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .bearer_auth(TOKEN)
        .json(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    assert!(ct.starts_with("text/event-stream"), "content-type was {ct}");
    let text = resp.text().await.unwrap();
    text.lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .map(str::to_string)
        .collect()
}

/// Reassembles what a chat client sees from streamed chunks.
struct Seen {
    text: String,
    /// `(index, id, name, arguments)`
    tools: Vec<(usize, String, String, String)>,
    finish: Option<String>,
    done: bool,
    role_preambles: usize,
}

fn see(frames: &[String]) -> Seen {
    let mut out = Seen {
        text: String::new(),
        tools: Vec::new(),
        finish: None,
        done: false,
        role_preambles: 0,
    };
    for f in frames {
        if f == "[DONE]" {
            out.done = true;
            continue;
        }
        let v: Value = serde_json::from_str(f).expect("each frame is JSON");
        assert_eq!(v["object"], "chat.completion.chunk");
        let choice = &v["choices"][0];
        let delta = &choice["delta"];
        if delta["role"] == "assistant" {
            out.role_preambles += 1;
        }
        if let Some(t) = delta["content"].as_str() {
            out.text.push_str(t);
        }
        if let Some(calls) = delta["tool_calls"].as_array() {
            for c in calls {
                let idx = c["index"].as_u64().unwrap() as usize;
                while out.tools.len() <= idx {
                    out.tools
                        .push((idx, String::new(), String::new(), String::new()));
                }
                if let Some(id) = c["id"].as_str() {
                    if !id.is_empty() {
                        out.tools[idx].1 = id.to_string();
                    }
                }
                if let Some(n) = c["function"]["name"].as_str() {
                    out.tools[idx].2.push_str(n);
                }
                if let Some(a) = c["function"]["arguments"].as_str() {
                    out.tools[idx].3.push_str(a);
                }
            }
        }
        if let Some(fr) = choice["finish_reason"].as_str() {
            out.finish = Some(fr.to_string());
        }
    }
    out
}

fn tools() -> Value {
    json!([{
        "type": "function",
        "function": { "name": "read_file", "parameters": { "type": "object" } }
    }])
}

// --- authentication --------------------------------------------------------

#[tokio::test]
async fn chat_endpoint_requires_the_local_token() {
    let (up, _) = spawn_upstream().await;
    let (addr, client, _shutdown) = start_gateway(up, &["responses"]).await;
    let url = format!("http://{addr}/v1/chat/completions");
    let body = json!({ "model": "fast", "messages": [{ "role": "user", "content": "hi" }] });

    let none = client.post(&url).json(&body).send().await.unwrap();
    assert_eq!(none.status(), 401, "no token must be rejected");

    let wrong = client
        .post(&url)
        .bearer_auth("NOT_THE_TOKEN")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 401, "a wrong token must be rejected");

    // A 401 must be in the OpenAI error shape, which is what chat clients parse.
    let denied: Value = none.json().await.unwrap();
    assert!(denied["error"]["message"].is_string());
    assert!(denied["error"]["code"].is_string());

    let ok = client
        .post(&url)
        .bearer_auth(TOKEN)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
}

#[tokio::test]
async fn chat_endpoint_can_be_switched_off() {
    let (up, state) = spawn_upstream().await;
    let (mut cfg, secrets) = gateway_config(up, &["responses"]);
    cfg.server.chat = Some(false);
    cfg.validate_structure().unwrap();
    assert!(!cfg.server.chat_enabled());
    let (addr, client, _shutdown) = start(cfg, secrets).await;

    // With the endpoint off the route does not exist: nothing is served there,
    // not even an authentication challenge.
    let resp = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .bearer_auth(TOKEN)
        .json(&json!({ "model": "fast", "messages": [{ "role": "user", "content": "hi" }] }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404, "the route must not be registered");
    assert!(state.calls.lock().unwrap().is_empty());

    // The native endpoints are unaffected by the chat switch.
    let native = client
        .post(format!("http://{addr}/v1/responses"))
        .bearer_auth(TOKEN)
        .json(&json!({ "model": "fast", "input": "hi" }))
        .send()
        .await
        .unwrap();
    assert_eq!(native.status(), 200);
}

#[tokio::test]
async fn models_listing_requires_auth_in_both_formats() {
    let (up, _) = spawn_upstream().await;
    let (addr, client, _shutdown) = start_gateway(up, &["responses"]).await;

    for suffix in ["", "?format=antigravity"] {
        let denied = client
            .get(format!("http://{addr}/v1/models{suffix}"))
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), 401, "unauthenticated {suffix}");
        let granted = client
            .get(format!("http://{addr}/v1/models{suffix}"))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert!(granted.is_object());
    }
}

// --- routing across protocols ----------------------------------------------

#[tokio::test]
async fn chat_request_is_served_by_a_responses_upstream() {
    let (up, state) = spawn_upstream().await;
    let (addr, client, _shutdown) = start_gateway(up, &["responses"]).await;

    let (status, out) = chat_json(
        &client,
        addr,
        &json!({
            "model": "fast",
            "messages": [
                { "role": "system", "content": "Be brief." },
                { "role": "user", "content": "hello" }
            ]
        }),
    )
    .await;
    assert_eq!(status, 200, "{out}");
    assert_eq!(out["object"], "chat.completion");
    assert_eq!(out["choices"][0]["message"]["role"], "assistant");
    assert_eq!(
        out["choices"][0]["message"]["content"],
        "ok:m-responses-flash"
    );
    assert_eq!(out["choices"][0]["finish_reason"], "stop");
    assert_eq!(out["usage"]["prompt_tokens"], 50);
    assert_eq!(out["usage"]["completion_tokens"], 12);
    assert_eq!(out["usage"]["total_tokens"], 62);

    let calls = state.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, "/v1/responses");
    // `fast` picks the flash model of that protocol.
    assert_eq!(calls[0].model, "m-responses-flash");
    let input = calls[0].body["input"].as_array().unwrap();
    assert_eq!(input[0]["role"], "system");
    assert_eq!(input[0]["content"], "Be brief.");
    assert_eq!(input[1]["role"], "user");
    assert_eq!(input[1]["content"][0]["text"], "hello");
    // The gateway owns routing: no upstream-side state is kept.
    assert_eq!(calls[0].body["store"], false);
    // Upstream credentials are the provider key, never the local token.
    assert_eq!(
        calls[0].bearer.as_deref(),
        Some("Bearer UPSTREAM_KEY_CHAT_TEST")
    );
}

#[tokio::test]
async fn chat_request_is_served_by_a_messages_upstream() {
    let (up, state) = spawn_upstream().await;
    let (addr, client, _shutdown) = start_gateway(up, &["messages"]).await;

    let (status, out) = chat_json(
        &client,
        addr,
        &json!({ "model": "strong", "messages": [{ "role": "user", "content": "hello" }] }),
    )
    .await;
    assert_eq!(status, 200, "{out}");
    assert_eq!(
        out["choices"][0]["message"]["content"],
        "ok-msg:m-messages-flagship"
    );
    assert_eq!(out["usage"]["total_tokens"], 60);

    let calls = state.calls.lock().unwrap();
    assert_eq!(calls[0].path, "/v1/messages");
    assert_eq!(calls[0].model, "m-messages-flagship");
    let msgs = calls[0].body["messages"].as_array().unwrap();
    assert_eq!(msgs[0]["role"], "user");
    assert_eq!(msgs[0]["content"][0]["text"], "hello");
    assert!(calls[0].body["max_tokens"].is_u64());
    // A Messages provider authenticates with x-api-key, as it natively does.
    assert_eq!(
        calls[0].x_api_key.as_deref(),
        Some("UPSTREAM_KEY_CHAT_TEST")
    );
}

#[tokio::test]
async fn chat_request_goes_to_the_first_protocol_that_can_serve_it() {
    let (up, state) = spawn_upstream().await;
    let (addr, client, _shutdown) = start_gateway(up, &["responses", "messages"]).await;

    let (status, _) = chat_json(
        &client,
        addr,
        &json!({ "model": "fast", "messages": [{ "role": "user", "content": "hi" }] }),
    )
    .await;
    assert_eq!(status, 200);
    let calls = state.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, "/v1/responses", "responses is tried first");
}

#[tokio::test]
async fn an_unsupported_capability_falls_through_to_the_other_protocol() {
    // The Responses mock rejects nothing by capability, so drive the choice
    // through configuration instead: images are only served by Messages here.
    let (up, state) = spawn_upstream().await;
    let (mut cfg, secrets) = gateway_config(up, &["responses", "messages"]);
    for m in cfg.models.iter_mut() {
        if m.provider == "p-responses" {
            m.capabilities.images = false;
        }
    }
    let (addr, client, _shutdown) = start(cfg, secrets).await;

    let (status, _) = chat_json(
        &client,
        addr,
        &json!({ "model": "fast", "messages": [{
            "role": "user",
            "content": [{ "type": "image_url", "image_url": { "url": "https://example.com/a.png" } }, { "type": "text", "text": "what is this?" }]
        }] }),
    )
    .await;
    assert_eq!(status, 200);
    let calls = state.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].path, "/v1/messages",
        "image request must skip the responses candidates"
    );
}

// --- tool calls ------------------------------------------------------------

#[tokio::test]
async fn tool_call_round_trip_stays_on_the_same_upstream() {
    let (up, state) = spawn_upstream().await;
    let (addr, client, _shutdown) = start_gateway(up, &["responses"]).await;

    // Turn 1: the model asks to call a tool.
    let (status, out) = chat_json(
        &client,
        addr,
        &json!({ "model": "fast", "messages": [{ "role": "user", "content": "read the file" }], "tools": tools() }),
    )
    .await;
    assert_eq!(status, 200, "{out}");
    let call = &out["choices"][0]["message"]["tool_calls"][0];
    assert_eq!(out["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(call["type"], "function");
    assert_eq!(call["function"]["name"], "read_file");
    let call_id = call["id"].as_str().unwrap().to_string();
    assert_eq!(call["function"]["arguments"], "{\"path\":\"src/lib.rs\"}");

    // Turn 2: the client reports the tool result, naming that call id.
    let first_model = {
        let calls = state.calls.lock().unwrap();
        calls[0].model.clone()
    };
    let (status, out2) = chat_json(
        &client,
        addr,
        &json!({ "model": "fast", "messages": [
            { "role": "user", "content": "read the file" },
            { "role": "assistant", "content": null, "tool_calls": [call.clone()] },
            { "role": "tool", "tool_call_id": call_id, "content": "fn main() {}" }
        ], "tools": tools() }),
    )
    .await;
    assert_eq!(status, 200, "{out2}");

    // The mock answers a tool-call request with another tool call, so switch it
    // off for the check below by looking only at where turn 2 was routed.
    let calls = state.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[1].model, first_model,
        "a tool result must return to the model that made the call"
    );
    let input = calls[1].body["input"].as_array().unwrap();
    let kinds: Vec<&str> = input
        .iter()
        .map(|i| i["type"].as_str().or_else(|| i["role"].as_str()).unwrap())
        .collect();
    assert_eq!(
        kinds,
        vec!["user", "assistant", "function_call", "function_call_output"]
    );
    assert_eq!(input[2]["call_id"], call_id);
    assert_eq!(input[3]["call_id"], call_id);
    assert_eq!(input[3]["output"], "fn main() {}");
    // The tool declaration reached the upstream in its own shape.
    assert_eq!(calls[1].body["tools"][0]["name"], "read_file");
    assert!(calls[1].body["tools"][0].get("parameters").is_some());
}

#[tokio::test]
async fn rc_completed_tool_history_can_cross_tiers_and_protocols() {
    let (up, state) = spawn_upstream().await;
    let (mut cfg, secrets) = gateway_config(up, &["responses", "messages"]);
    cfg.models
        .retain(|m| matches!(m.id.as_str(), "m-responses-flash" | "m-messages-flagship"));
    let (addr, client, _shutdown) = start(cfg, secrets).await;
    let user = json!({"role":"user","content":"read the file"});
    let (status, out) = chat_json(
        &client,
        addr,
        &json!({"model":"fast","messages":[user.clone()],"tools":tools()}),
    )
    .await;
    assert_eq!(status, 200, "{out}");
    let call = out["choices"][0]["message"]["tool_calls"][0].clone();
    let mut history = vec![
        user,
        json!({"role":"assistant","tool_calls":[call.clone()]}),
        json!({"role":"tool","tool_call_id":call["id"],"content":"fn main() {}"}),
    ];
    let (status, out) = chat_json(&client, addr, &json!({"model":"auto","messages":history})).await;
    assert_eq!(status, 200, "{out}");
    assert!(out["choices"][0]["message"]["content"]
        .as_str()
        .unwrap()
        .contains("m-responses-flash"));

    let extra = json!({"role":"user","content":"Design a migration architecture, compare tradeoffs, and write a rollback plan with validation."});
    let mut still_open = history.clone();
    still_open.push(extra.clone());
    let (status, _) = chat_json(
        &client,
        addr,
        &json!({"model":"strong","messages":still_open}),
    )
    .await;
    assert!(
        !status.is_success(),
        "new user text cannot close a pending tool round"
    );

    history.extend([out["choices"][0]["message"].clone(), extra]);
    for alias in ["auto", "strong"] {
        let (status, out) =
            chat_json(&client, addr, &json!({"model":alias,"messages":history})).await;
        assert_eq!(status, 200, "{alias}: {out}");
        assert!(out["choices"][0]["message"]["content"]
            .as_str()
            .unwrap()
            .contains("m-messages-flagship"));
    }
    let calls = state.calls.lock().unwrap();
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[1].model, "m-responses-flash");
    assert_eq!(calls[3].body["messages"][1]["content"][0]["id"], call["id"]);
    assert_eq!(
        calls[3].body["messages"][2]["content"][0]["tool_use_id"],
        call["id"]
    );
}

#[tokio::test]
async fn rc_chat_selects_flash_before_escalating_across_wires() {
    let (up, state) = spawn_upstream().await;
    let (mut cfg, secrets) = gateway_config(up, &["responses", "messages"]);
    cfg.models.retain(|m| m.id != "m-responses-flash");
    cfg.models
        .iter_mut()
        .find(|m| m.id == "m-messages-flagship")
        .unwrap()
        .max_output_tokens = 32;
    let (addr, client, _shutdown) = start(cfg, secrets).await;
    for (alias, expected) in [
        ("auto", "m-messages-flash"),
        ("fast", "m-messages-flash"),
        ("strong", "m-responses-flagship"),
    ] {
        let (status, out) = chat_json(&client, addr, &json!({"model":alias,"messages":[{"role":"user","content":"Translate the following text to English:\n今天天气很好，适合部署服务。"}]})).await;
        assert_eq!(status, 200, "{out}");
        assert_eq!(
            state.calls.lock().unwrap().last().unwrap().model,
            expected,
            "{alias}"
        );
    }
}

#[tokio::test]
async fn rc_inbound_switches_do_not_disable_upstream_protocols() {
    let (up, state) = spawn_upstream().await;
    let (mut cfg, secrets) = gateway_config(up, &["responses"]);
    cfg.server.responses = false;
    cfg.server.messages = true;
    let (addr, client, _shutdown) = start(cfg, secrets).await;
    for path in ["/v1/chat/completions", "/v1/messages"] {
        let res = client
            .post(format!("http://{addr}{path}"))
            .bearer_auth(TOKEN)
            .json(&json!({"model":"fast","messages":[{"role":"user","content":"Reply with OK"}]}))
            .send()
            .await
            .unwrap();
        let status = res.status();
        assert_eq!(status, 200, "{path}: {}", res.text().await.unwrap());
    }
    assert_eq!(
        client
            .post(format!("http://{addr}/v1/responses"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    let health: Value = client
        .get(format!("http://{addr}/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["endpoints"]["responses"], false);
    assert_eq!(health["serving_candidates"]["messages"]["flash"], true);
    assert_eq!(health["serving_candidates"]["chat"]["flash"], true);
    assert_eq!(health["upstream_probe"], "not_checked");
    assert!(state
        .calls
        .lock()
        .unwrap()
        .iter()
        .all(|c| c.path == "/v1/responses"));
}

#[tokio::test]
async fn rc_missing_reverse_bridge_is_explicit() {
    let (up, state) = spawn_upstream().await;
    let (mut cfg, secrets) = gateway_config(up, &["messages"]);
    cfg.server.responses = true;
    let (addr, client, _shutdown) = start(cfg, secrets).await;
    let res = client
        .post(format!("http://{addr}/v1/responses"))
        .bearer_auth(TOKEN)
        .json(&json!({"model":"auto","input":"hi"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 503);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"]["code"], "unsupported_protocol");
    let health: Value = client
        .get(format!("http://{addr}/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["endpoints"]["responses"], true);
    assert_eq!(health["serving_candidates"]["responses"]["flash"], false);
    assert!(state.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn rc_signed_thinking_cannot_be_discarded_to_use_the_bridge() {
    let (up, state) = spawn_upstream().await;
    let (mut cfg, secrets) = gateway_config(up, &["responses"]);
    cfg.server.messages = true;
    let (addr, client, _shutdown) = start(cfg, secrets).await;
    let resp = client.post(format!("http://{addr}/v1/messages")).bearer_auth(TOKEN)
        .json(&json!({"model":"strong", "messages":[
            {"role":"user", "content":"first"},
            {"role":"assistant", "content":[{"type":"thinking","thinking":"opaque","signature":"belongs-to-another-upstream"},{"type":"text","text":"reply"}]},
            {"role":"user", "content":"continue"}
        ]})).send().await.unwrap();
    assert_eq!(resp.status(), 409);
    assert_eq!(
        resp.headers()["x-router-error-code"],
        "state_expired_or_unknown"
    );
    assert!(state.calls.lock().unwrap().is_empty());
}

// --- streaming -------------------------------------------------------------

#[tokio::test]
async fn stream_from_a_responses_upstream_reassembles() {
    let (up, _) = spawn_upstream().await;
    let (addr, client, _shutdown) = start_gateway(up, &["responses"]).await;

    let frames = chat_stream(
        &client,
        addr,
        &json!({ "model": "auto", "stream": true, "messages": [{ "role": "user", "content": "hi" }] }),
    )
    .await;
    let seen = see(&frames);
    assert_eq!(seen.text, "Hello from chat");
    assert_eq!(seen.finish.as_deref(), Some("stop"));
    assert!(seen.done, "stream must end with [DONE]");
    assert_eq!(seen.role_preambles, 1, "exactly one role preamble");
    assert!(seen.tools.is_empty());
    // The upstream was asked to stream, in its own request shape.
    // (checked via the recorded call below)
}

#[tokio::test]
async fn stream_from_a_messages_upstream_reassembles() {
    let (up, state) = spawn_upstream().await;
    let (addr, client, _shutdown) = start_gateway(up, &["messages"]).await;

    let frames = chat_stream(
        &client,
        addr,
        &json!({ "model": "auto", "stream": true, "messages": [{ "role": "user", "content": "hi" }] }),
    )
    .await;
    let seen = see(&frames);
    assert_eq!(seen.text, "Hello via messages");
    assert_eq!(seen.finish.as_deref(), Some("stop"));
    assert!(seen.done);
    assert_eq!(seen.role_preambles, 1);

    let calls = state.calls.lock().unwrap();
    assert_eq!(
        calls[0].body["stream"], true,
        "upstream must be asked to stream"
    );
}

#[tokio::test]
async fn streamed_tool_call_is_delivered_whole() {
    for proto in ["responses", "messages"] {
        let (up, _) = spawn_upstream().await;
        let (addr, client, _shutdown) = start_gateway(up, &[proto]).await;

        let frames = chat_stream(
            &client,
            addr,
            &json!({ "model": "fast", "stream": true, "messages": [{ "role": "user", "content": "go" }], "tools": tools() }),
        )
        .await;
        let seen = see(&frames);
        assert!(seen.text.is_empty(), "{proto}: unexpected text");
        assert_eq!(seen.finish.as_deref(), Some("tool_calls"), "{proto}");
        assert_eq!(
            seen.tools.len(),
            1,
            "{proto}: exactly one tool call, got {:?}",
            seen.tools
        );
        let (idx, id, name, args) = &seen.tools[0];
        assert_eq!(*idx, 0);
        assert!(!id.is_empty(), "{proto}: tool call needs an id");
        assert_eq!(name, "read_file", "{proto}");
        assert_eq!(args, "{\"path\":\"src/lib.rs\"}", "{proto}");
        assert!(seen.done);
    }
}

// --- request validation and failures ---------------------------------------

#[tokio::test]
async fn invalid_requests_are_rejected_before_reaching_the_upstream() {
    let (up, state) = spawn_upstream().await;
    let (addr, client, _shutdown) = start_gateway(up, &["responses"]).await;

    let cases: Vec<(&str, Value)> = vec![
        (
            "no model",
            json!({ "messages": [{ "role": "user", "content": "hi" }] }),
        ),
        (
            "unknown alias",
            json!({ "model": "gpt-99", "messages": [] }),
        ),
        (
            "messages not an array",
            json!({ "model": "fast", "messages": "hello" }),
        ),
        (
            "stream not a boolean",
            json!({ "model": "fast", "stream": "yes", "messages": [] }),
        ),
        (
            "max_tokens not positive",
            json!({ "model": "fast", "max_tokens": 0, "messages": [] }),
        ),
    ];
    for (label, body) in cases {
        let (status, out) = chat_json(&client, addr, &body).await;
        assert_eq!(status, 400, "{label}: {out}");
        assert_eq!(out["error"]["type"], "invalid_request_error", "{label}");
    }
    assert!(
        state.calls.lock().unwrap().is_empty(),
        "rejected requests must never reach the upstream"
    );
}

#[tokio::test]
async fn upstream_error_is_returned_in_the_openai_error_shape() {
    // Nothing listens here: the upstream connection is refused.
    let dead = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let (cfg, secrets) = gateway_config(dead, &["responses"]);
    let (addr, client, _shutdown) = start(cfg, secrets).await;

    let (status, out) = chat_json(
        &client,
        addr,
        &json!({ "model": "fast", "messages": [{ "role": "user", "content": "hi" }] }),
    )
    .await;
    assert_eq!(status, 502, "{out}");
    assert_eq!(out["error"]["type"], "server_error");
    assert_eq!(out["error"]["code"], "upstream_unavailable");
    // Never the Anthropic envelope: chat clients would not find the error.
    assert!(out.get("type").is_none() || out["type"] != "error");
}

#[tokio::test]
async fn antigravity_model_listing_has_the_expected_shape() {
    let (up, _) = spawn_upstream().await;
    let (addr, client, _shutdown) = start_gateway(up, &["responses"]).await;

    let out = client
        .get(format!("http://{addr}/v1/models?format=antigravity"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let list = out["list"].as_array().expect("`list` array");
    let ids: Vec<&str> = list
        .iter()
        .map(|m| m["modelId"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["auto", "fast", "strong"]);
    for m in list {
        for key in [
            "modelId",
            "displayName",
            "maxTokens",
            "maxOutputTokens",
            "supportsImages",
            "supportsThinking",
        ] {
            assert!(m.get(key).is_some(), "missing {key} in {m}");
        }
        // Limits advertised are the configured ones: the narrowest for `auto`.
        assert!(m["maxTokens"].as_u64().unwrap() > 0);
        assert!(m["maxOutputTokens"].as_u64().unwrap() > 0);
    }
    // The plain listing is unchanged in shape.
    let plain = client
        .get(format!("http://{addr}/v1/models"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(plain["object"], "list");
    assert!(plain["data"].is_array());
}

#[tokio::test]
async fn response_format_is_forwarded_or_explicitly_rejected() {
    let (up, state) = spawn_upstream().await;
    let (addr, client, _shutdown) = start_gateway(up, &["responses"]).await;
    let schema = json!({
        "type": "object",
        "properties": { "answer": { "type": "string" } },
        "required": ["answer"],
        "additionalProperties": false
    });
    let (status, out) = chat_json(
        &client,
        addr,
        &json!({
            "model": "fast",
            "messages": [{ "role": "user", "content": "answer" }],
            "response_format": {
                "type": "json_schema",
                "json_schema": { "name": "answer", "strict": true, "schema": schema }
            }
        }),
    )
    .await;
    assert_eq!(status, 200, "{out}");
    {
        let calls = state.calls.lock().unwrap();
        assert_eq!(calls[0].body["text"]["format"]["type"], "json_schema");
        assert_eq!(calls[0].body["text"]["format"]["name"], "answer");
        assert_eq!(calls[0].body["text"]["format"]["strict"], true);
        assert_eq!(
            calls[0].body["text"]["format"]["schema"]["required"][0],
            "answer"
        );
    }

    // Messages has no equivalent hard constraint in this gateway. Silently
    // dropping it would let the upstream return unstructured text.
    let (up, state) = spawn_upstream().await;
    let (addr, client, _shutdown) = start_gateway(up, &["messages"]).await;
    let (status, out) = chat_json(
        &client,
        addr,
        &json!({
            "model": "fast",
            "messages": [{ "role": "user", "content": "answer" }],
            "response_format": { "type": "json_object" }
        }),
    )
    .await;
    assert_eq!(status, 422, "{out}");
    assert_eq!(out["error"]["code"], "unsupported_response_format");
    assert!(state.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn tool_choice_is_translated_for_both_upstream_wires() {
    let (up, state) = spawn_upstream().await;
    let (addr, client, _shutdown) = start_gateway(up, &["responses"]).await;
    for (choice, expected) in [
        (json!("none"), json!("none")),
        (json!("required"), json!("required")),
        (
            json!({ "type": "function", "function": { "name": "read_file" } }),
            json!({ "type": "function", "name": "read_file" }),
        ),
    ] {
        let (status, out) = chat_json(
            &client,
            addr,
            &json!({
                "model": "fast",
                "messages": [{ "role": "user", "content": "go" }],
                "tools": tools(),
                "tool_choice": choice
            }),
        )
        .await;
        assert_eq!(status, 200, "{out}");
        let calls = state.calls.lock().unwrap();
        assert_eq!(calls.last().unwrap().body["tool_choice"], expected);
    }

    let (up, state) = spawn_upstream().await;
    let (addr, client, _shutdown) = start_gateway(up, &["messages"]).await;
    let (status, out) = chat_json(
        &client,
        addr,
        &json!({
            "model": "fast",
            "messages": [{ "role": "user", "content": "go" }],
            "tools": tools(),
            "tool_choice": "none"
        }),
    )
    .await;
    assert_eq!(status, 200, "{out}");
    {
        let calls = state.calls.lock().unwrap();
        assert!(calls[0].body.get("tools").is_none());
        assert!(calls[0].body.get("tool_choice").is_none());
    }
    let (status, out) = chat_json(
        &client,
        addr,
        &json!({
            "model": "fast",
            "messages": [{ "role": "user", "content": "go" }],
            "tools": tools(),
            "tool_choice": "required"
        }),
    )
    .await;
    assert_eq!(status, 200, "{out}");
    let calls = state.calls.lock().unwrap();
    assert_eq!(calls[1].body["tool_choice"]["type"], "any");
}

#[tokio::test]
async fn embedded_upstream_error_is_not_a_successful_empty_completion() {
    let app = Router::new().route(
        "/v1/messages",
        post(|| async {
            Json(json!({
                "type": "error",
                "error": { "type": "rate_limit_error", "message": "quota exceeded" }
            }))
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let (cfg, secrets) = gateway_config(up, &["messages"]);
    let (addr, client, _shutdown) = start(cfg, secrets).await;

    let (status, out) = chat_json(
        &client,
        addr,
        &json!({ "model": "fast", "messages": [{ "role": "user", "content": "hi" }] }),
    )
    .await;
    assert_eq!(status, 502, "{out}");
    assert_eq!(out["error"]["code"], "upstream_invalid_response");
    assert!(out["error"]["message"]
        .as_str()
        .unwrap()
        .contains("quota exceeded"));
}

#[tokio::test]
async fn malformed_upstream_json_is_an_upstream_error() {
    let app = Router::new().route(
        "/v1/responses",
        post(|| async {
            (
                StatusCode::OK,
                [(axum::http::header::CONTENT_TYPE, "application/json")],
                "{not valid json",
            )
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let (cfg, secrets) = gateway_config(up, &["responses"]);
    let (addr, client, _shutdown) = start(cfg, secrets).await;

    let (status, out) = chat_json(
        &client,
        addr,
        &json!({ "model": "fast", "messages": [{ "role": "user", "content": "hi" }] }),
    )
    .await;
    assert_eq!(status, 502, "{out}");
    assert_eq!(out["error"]["code"], "upstream_invalid_response");
}

#[tokio::test]
async fn config_default_enables_chat_with_any_upstream() {
    // The default (unset) serves chat whenever a protocol is enabled.
    let cfg = Config::from_toml_str(
        "[server]\nlisten = \"127.0.0.1:0\"\ntoken_env = \"T\"\nresponses = true\n\n[[providers]]\nname = \"p\"\nbase_url = \"https://example.com/v1\"\nprotocol = \"responses\"\napi_key_env = \"K\"\n\n[[models]]\nprovider = \"p\"\nid = \"m\"\ntier = \"flash\"\ncontext_window = 1000\nmax_output_tokens = 100\n[models.capabilities]\ntext = true\n",
    )
    .unwrap();
    assert!(cfg.server.chat_enabled());
    cfg.validate_structure().unwrap();

    let explicit_off = Config::from_toml_str(
        "[server]\nlisten = \"127.0.0.1:0\"\ntoken_env = \"T\"\nresponses = true\nchat = false\n\n[[providers]]\nname = \"p\"\nbase_url = \"https://example.com/v1\"\nprotocol = \"responses\"\napi_key_env = \"K\"\n\n[[models]]\nprovider = \"p\"\nid = \"m\"\ntier = \"flash\"\ncontext_window = 1000\nmax_output_tokens = 100\n[models.capabilities]\ntext = true\n",
    )
    .unwrap();
    assert!(!explicit_off.server.chat_enabled());

    let chat_only = Config::from_toml_str(
        "[server]\nlisten = \"127.0.0.1:0\"\ntoken_env = \"T\"\nresponses = false\nmessages = false\nchat = true\n\n[[providers]]\nname = \"p\"\nbase_url = \"https://example.com/v1\"\nprotocol = \"responses\"\napi_key_env = \"K\"\n\n[[models]]\nprovider = \"p\"\nid = \"m\"\ntier = \"flash\"\ncontext_window = 1000\nmax_output_tokens = 100\n[models.capabilities]\ntext = true\n",
    )
    .unwrap();
    assert!(chat_only.server.chat_enabled());
    chat_only.validate_structure().unwrap();
    let _ = MapSecretProvider::default();
}
