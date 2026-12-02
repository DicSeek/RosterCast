use std::collections::HashMap;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use reqwest::Client;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use router_core::config::{Config, ResolvedSecrets, SecretString, UnrecognizedModelPolicy};
use router_core::controller::GatewayController;
use router_core::routing::RuntimeModeOverride;
use router_core::secrets::MapSecretProvider;
use router_core::spawn_gateway;

static LOG_BUFFER: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();

#[derive(Clone)]
struct SharedLogWriter(Arc<Mutex<Vec<u8>>>);

impl Write for SharedLogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for SharedLogWriter {
    type Writer = SharedLogWriter;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

fn ensure_log_capture() -> Arc<Mutex<Vec<u8>>> {
    LOG_BUFFER
        .get_or_init(|| {
            let buf = Arc::new(Mutex::new(Vec::new()));
            let writer = SharedLogWriter(buf.clone());
            let _ = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::DEBUG)
                .with_ansi(false)
                .with_writer(writer)
                .try_init();
            buf
        })
        .clone()
}

#[derive(Clone)]
#[allow(dead_code)]
struct RecordedCall {
    path: String,
    model: String,
    auth_header: Option<String>,
    x_api_key: Option<String>,
    body: Value,
}

#[derive(Clone, Copy)]
enum UpstreamBehavior {
    Normal,
    RateLimit429,
    HangFirstByte,
    MidStreamDrop,
    Redirect302,
    ContextLength400,
    RawSecretLeakError,
    /// HTTP 200 但载荷宣示失败（Responses `status:"failed"` / Messages 错误信封）。
    FailedPayload200,
}

struct MockUpstreamState {
    calls: Mutex<Vec<RecordedCall>>,
    behavior: Mutex<UpstreamBehavior>,
    cancel_notify: Mutex<Option<oneshot::Sender<()>>>,
    seq: AtomicUsize,
    redirect_target: String,
    raw_err_sentinel: String,
}

async fn spawn_controllable_upstream(
    behavior: UpstreamBehavior,
    redirect_target: String,
    raw_err_sentinel: String,
) -> (SocketAddr, Arc<MockUpstreamState>) {
    let state = Arc::new(MockUpstreamState {
        calls: Mutex::new(Vec::new()),
        behavior: Mutex::new(behavior),
        cancel_notify: Mutex::new(None),
        seq: AtomicUsize::new(1),
        redirect_target,
        raw_err_sentinel,
    });

    let app = Router::new()
        .route("/v1/responses", post(up_responses))
        .route("/v1/messages", post(up_messages))
        .route("/v1/messages/count_tokens", post(up_count_tokens))
        .with_state(state.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, state)
}

async fn up_responses(
    State(state): State<Arc<MockUpstreamState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let val: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
    let model = val["model"].as_str().unwrap_or("").to_string();
    state.calls.lock().unwrap().push(RecordedCall {
        path: "/v1/responses".into(),
        model: model.clone(),
        auth_header: headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
        x_api_key: headers
            .get("x-api-key")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
        body: val.clone(),
    });

    let behavior = *state.behavior.lock().unwrap();
    match behavior {
        UpstreamBehavior::RateLimit429 => {
            let mut resp = (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({"error": {"message": "rate limit"}})),
            )
                .into_response();
            // Upstream backoff advice the gateway must forward, not erase.
            resp.headers_mut().insert(
                axum::http::header::RETRY_AFTER,
                HeaderValue::from_static("37"),
            );
            return resp;
        }
        UpstreamBehavior::HangFirstByte => {
            tokio::time::sleep(Duration::from_secs(5)).await;
            return StatusCode::OK.into_response();
        }
        UpstreamBehavior::Redirect302 => {
            let mut resp = StatusCode::FOUND.into_response();
            resp.headers_mut().insert(
                axum::http::header::LOCATION,
                HeaderValue::from_str(&state.redirect_target).unwrap(),
            );
            return resp;
        }
        UpstreamBehavior::ContextLength400 => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": {"message": "context_length_exceeded: max 128k"}})),
            )
                .into_response();
        }
        UpstreamBehavior::RawSecretLeakError => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                state.raw_err_sentinel.clone(),
            )
                .into_response();
        }
        UpstreamBehavior::FailedPayload200 => {
            return Json(json!({
                "status": "failed",
                "error": { "message": "upstream exploded mid-flight" },
                "incomplete_details": { "reason": "server_error" },
                "output": []
            }))
            .into_response();
        }
        UpstreamBehavior::MidStreamDrop => {
            let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);
            let cancel_tx = state.cancel_notify.lock().unwrap().take();
            tokio::spawn(async move {
                struct DropFlag(Option<oneshot::Sender<()>>);
                impl Drop for DropFlag {
                    fn drop(&mut self) {
                        if let Some(tx) = self.0.take() {
                            let _ = tx.send(());
                        }
                    }
                }
                let _flag = DropFlag(cancel_tx);
                let _ = tx
                    .send(Ok(Bytes::from(
                        "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_drop_1\"}}\n\n",
                    )))
                    .await;
                tokio::time::sleep(Duration::from_millis(40)).await;
                let _ = tx
                    .send(Err(std::io::Error::new(
                        std::io::ErrorKind::ConnectionReset,
                        "abrupt upstream drop",
                    )))
                    .await;
            });
            let mut resp = Response::new(axum::body::Body::from_stream(
                tokio_stream::wrappers::ReceiverStream::new(rx),
            ));
            resp.headers_mut().insert(
                axum::http::header::CONTENT_TYPE,
                HeaderValue::from_static("text/event-stream"),
            );
            return resp;
        }
        UpstreamBehavior::Normal => {}
    }

    let seq = state.seq.fetch_add(1, Ordering::Relaxed);
    let behavior = *state.behavior.lock().unwrap();
    if let UpstreamBehavior::ContextLength400 = behavior {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "type": "error",
                "error": {
                    "type": "invalid_request_error",
                    "message": "prompt is too long: 210000 tokens > 200000 maximum (SENTINEL_UPSTREAM_KEY_XYZ)"
                }
            })),
        )
            .into_response();
    }
    let stream = val["stream"].as_bool().unwrap_or(false);
    let has_tools = val["tools"]
        .as_array()
        .map(|a| !a.is_empty())
        .unwrap_or(false);
    let has_tool_output = val["input"]
        .as_array()
        .map(|a| a.iter().any(|i| i["type"] == "function_call_output"))
        .unwrap_or(false);

    if !stream {
        return Json(json!({
            "id": format!("resp_json_{seq}"),
            "object": "response",
            "model": model,
            "status": "completed",
            "output": [{
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": format!("ok:{model}") }]
            }],
            "usage": { "input_tokens": 50, "output_tokens": 12 }
        }))
        .into_response();
    }

    // Stream deliberately splits multi-byte Chinese UTF-8 and CRLF across TCP chunks,
    // and pauses before final event so tests can verify incremental TTFT!
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    let cancel_tx = state.cancel_notify.lock().unwrap().take();
    tokio::spawn(async move {
        struct CancelGuard(Option<oneshot::Sender<()>>);
        impl Drop for CancelGuard {
            fn drop(&mut self) {
                if let Some(c) = self.0.take() {
                    let _ = c.send(());
                }
            }
        }
        let _guard = CancelGuard(cancel_tx);

        let ev1 = format!(
            "event: response.created\r\ndata: {}\r\n\r\n",
            json!({
                "type": "response.created",
                "response": { "id": format!("resp_sse_{seq}"), "model": model }
            })
        );
        if tx.send(Ok(Bytes::from(ev1))).await.is_err() {
            return;
        }

        if has_tools && !has_tool_output {
            let call_ev = format!(
                "event: response.output_item.done\r\ndata: {}\r\n\r\n",
                json!({
                    "type": "response.output_item.done",
                    "item": {
                        "id": "fc_1",
                        "type": "function_call",
                        "call_id": format!("call_sse_{seq}"),
                        "name": "lookup_file",
                        "arguments": "{\"file\":\"lib.rs\"}"
                    }
                })
            );
            if tx.send(Ok(Bytes::from(call_ev))).await.is_err() {
                return;
            }
        } else {
            let text_ev = format!(
                "event: response.output_text.delta\r\ndata: {}\r\n\r\n",
                json!({
                    "type": "response.output_text.delta",
                    "delta": format!("中文分片测试:{model}")
                })
            );
            let bytes = text_ev.as_bytes();
            let mid = bytes.iter().position(|&b| b > 0x7f).unwrap() + 1;
            if tx
                .send(Ok(Bytes::copy_from_slice(&bytes[..mid])))
                .await
                .is_err()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
            if tx
                .send(Ok(Bytes::copy_from_slice(&bytes[mid..])))
                .await
                .is_err()
            {
                return;
            }
        }

        // Delay final chunk to verify client received earlier events before generation finished
        tokio::time::sleep(Duration::from_millis(80)).await;
        let enc_blob = if model == "mock-resp-flash" {
            "enc_secret_blob_12345"
        } else {
            "enc_secret_blob_flagship"
        };
        let done_ev = format!(
            "event: response.completed\r\ndata: {}\r\n\r\n",
            json!({
                "type": "response.completed",
                "response": {
                    "id": format!("resp_sse_{seq}"),
                    "model": model,
                    "status": "completed",
                    "output": [{
                        "type": "reasoning",
                        "encrypted_content": enc_blob
                    }],
                    "usage": { "input_tokens": 60, "output_tokens": 20 }
                }
            })
        );
        let _ = tx.send(Ok(Bytes::from(done_ev))).await;
    });

    let mut resp = Response::new(axum::body::Body::from_stream(
        tokio_stream::wrappers::ReceiverStream::new(rx),
    ));
    resp.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    resp
}

async fn up_messages(
    State(state): State<Arc<MockUpstreamState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let val: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
    let model = val["model"].as_str().unwrap_or("").to_string();
    state.calls.lock().unwrap().push(RecordedCall {
        path: "/v1/messages".into(),
        model: model.clone(),
        auth_header: headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
        x_api_key: headers
            .get("x-api-key")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
        body: val.clone(),
    });

    let seq = state.seq.fetch_add(1, Ordering::Relaxed);
    let behavior = *state.behavior.lock().unwrap();
    if let UpstreamBehavior::ContextLength400 = behavior {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "type": "error",
                "error": {
                    "type": "invalid_request_error",
                    "message": "prompt is too long: 210000 tokens > 200000 maximum (SENTINEL_UPSTREAM_KEY_XYZ)"
                }
            })),
        )
            .into_response();
    }
    if let UpstreamBehavior::FailedPayload200 = behavior {
        return Json(json!({
            "type": "error",
            "error": { "type": "api_error", "message": "messages upstream exploded" }
        }))
        .into_response();
    }
    let stream = val["stream"].as_bool().unwrap_or(false);
    let has_tools = val["tools"]
        .as_array()
        .map(|a| !a.is_empty())
        .unwrap_or(false);
    let has_tool_result = val["messages"]
        .as_array()
        .map(|arr| {
            arr.iter().any(|m| {
                m["content"]
                    .as_array()
                    .map(|blocks| blocks.iter().any(|b| b["type"] == "tool_result"))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false);

    if !stream {
        return Json(json!({
            "id": format!("msg_json_{seq}"),
            "type": "message",
            "role": "assistant",
            "model": model,
            "content": [
                { "type": "thinking", "thinking": "...", "signature": "sig_native_xyz" },
                { "type": "text", "text": format!("ok-msg:{model}") }
            ],
            "stop_reason": "end_turn",
            "usage": { "input_tokens": 45, "output_tokens": 15 }
        }))
        .into_response();
    }

    let mut chunks = vec![
        format!(
            "event: message_start\ndata: {}\n\n",
            json!({
                "type": "message_start",
                "message": { "id": format!("msg_sse_{seq}"), "model": model, "usage": { "input_tokens": 70, "output_tokens": 1 } }
            })
        ),
        "event: ping\ndata: {\"type\":\"ping\"}\n\n".to_string(),
    ];

    let stop_reason = if has_tools && !has_tool_result {
        chunks.push(format!(
            "event: content_block_start\ndata: {}\n\n",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": { "type": "tool_use", "id": format!("toolu_sse_{seq}"), "name": "read_file", "input": {} }
            })
        ));
        chunks.push(
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"p\\\":\\\"a\\\"}\"}}\n\n"
                .to_string(),
        );
        chunks.push(
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n"
                .to_string(),
        );
        "tool_use"
    } else {
        chunks.push(
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n"
                .to_string(),
        );
        chunks.push(format!(
            "event: content_block_delta\ndata: {}\n\n",
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": format!("你好Claude:{model}") } })
        ));
        chunks.push(
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n"
                .to_string(),
        );
        "end_turn"
    };
    chunks.push(format!(
        "event: message_delta\ndata: {}\n\n",
        json!({ "type": "message_delta", "delta": { "stop_reason": stop_reason }, "usage": { "output_tokens": 22 } })
    ));
    chunks.push("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_string());

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    tokio::spawn(async move {
        for c in chunks {
            if tx.send(Ok(Bytes::from(c))).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    let mut resp = Response::new(axum::body::Body::from_stream(
        tokio_stream::wrappers::ReceiverStream::new(rx),
    ));
    resp.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    resp
}

async fn up_count_tokens(
    State(state): State<Arc<MockUpstreamState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let val: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
    state.calls.lock().unwrap().push(RecordedCall {
        path: "/v1/messages/count_tokens".into(),
        model: val["model"].as_str().unwrap_or("").to_string(),
        auth_header: headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
        x_api_key: headers
            .get("x-api-key")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
        body: val,
    });
    Json(json!({ "input_tokens": 77 })).into_response()
}

fn build_gateway_config(
    up_addr: SocketAddr,
    dead_port: u16,
    alt_addr: Option<SocketAddr>,
    allow_cross_fallback: bool,
) -> (Config, ResolvedSecrets) {
    let alt_base = alt_addr
        .map(|a| format!("http://{a}/v1"))
        .unwrap_or_else(|| format!("http://127.0.0.1:{dead_port}/v1"));
    let cross_list = if allow_cross_fallback {
        "[\"p-resp-alt\"]"
    } else {
        "[]"
    };
    let toml_str = format!(
        r#"
[server]
listen = "127.0.0.1:0"
token_env = "ROUTER_LOCAL_TOKEN"
responses = true
messages = true
max_body_bytes = 4096
max_concurrency = 16
connect_timeout_ms = 2500
first_byte_timeout_ms = 3000
stream_idle_timeout_ms = 1000
request_timeout_ms = 4000
shutdown_grace_ms = 1000

[routing]
default_max_output_tokens = 1024
cross_provider_fallback_destinations = {cross_list}
affinity_ttl_secs = 60
affinity_capacity = 128
max_connect_retries = 1

[[providers]]
name = "p-resp-dead"
base_url = "http://127.0.0.1:{dead_port}/v1"
protocol = "responses"
api_key_env = "UP_KEY"
allow_insecure_loopback = true

[[providers]]
name = "p-resp-main"
base_url = "http://{up_addr}/v1"
protocol = "responses"
api_key_env = "UP_KEY"
allow_insecure_loopback = true

[[providers]]
name = "p-resp-alt"
base_url = "{alt_base}"
protocol = "responses"
api_key_env = "UP_KEY"
allow_insecure_loopback = true

[[providers]]
name = "p-msg-main"
base_url = "http://{up_addr}/v1"
protocol = "messages"
api_key_env = "UP_KEY"
auth_mode = "x_api_key"
allow_insecure_loopback = true

[[models]]
provider = "p-resp-main"
id = "mock-resp-flash"
tier = "flash"
context_window = 128000
max_output_tokens = 4096
input_price_per_million_usd = 0.1
output_price_per_million_usd = 0.4
[models.capabilities]
text = true
function_tools = true
images = true
structured_output = true
upstream_state = true

[[models]]
provider = "p-resp-main"
id = "mock-resp-flagship"
tier = "flagship"
context_window = 128000
max_output_tokens = 8192
input_price_per_million_usd = 2.0
output_price_per_million_usd = 8.0
[models.capabilities]
text = true
function_tools = true
images = true
structured_output = true
upstream_state = true

[[models]]
provider = "p-msg-main"
id = "mock-msg-flash"
tier = "flash"
context_window = 128000
max_output_tokens = 4096
input_price_per_million_usd = 0.2
output_price_per_million_usd = 1.0
[models.capabilities]
text = true
function_tools = true
images = true
structured_output = true
upstream_state = true

[[models]]
provider = "p-msg-main"
id = "mock-msg-flagship"
tier = "flagship"
context_window = 128000
max_output_tokens = 8192
input_price_per_million_usd = 3.0
output_price_per_million_usd = 15.0
[models.capabilities]
text = true
function_tools = true
images = true
structured_output = true
upstream_state = true
"#
    );
    let cfg = Config::from_toml_str(&toml_str).unwrap();
    cfg.validate_structure().unwrap();
    let mut keys = HashMap::new();
    keys.insert(
        "p-resp-dead".to_string(),
        SecretString::new("SENTINEL_UPSTREAM_KEY_XYZ"),
    );
    keys.insert(
        "p-resp-main".to_string(),
        SecretString::new("SENTINEL_UPSTREAM_KEY_XYZ"),
    );
    keys.insert(
        "p-resp-alt".to_string(),
        SecretString::new("SENTINEL_UPSTREAM_KEY_XYZ"),
    );
    keys.insert(
        "p-msg-main".to_string(),
        SecretString::new("SENTINEL_UPSTREAM_KEY_XYZ"),
    );
    let secrets = ResolvedSecrets {
        local_token: SecretString::new("SENTINEL_LOCAL_TOKEN_ABC"),
        provider_keys: keys,
    };
    (cfg, secrets)
}

/// Only a Responses provider is configured, but `/v1/messages` is enabled: every
/// Messages request must be translated onto `/v1/responses` and translated back.
fn build_responses_only_bridge_config(up_addr: SocketAddr) -> (Config, ResolvedSecrets) {
    let toml_str = format!(
        r#"
[server]
listen = "127.0.0.1:0"
token_env = "ROUTER_LOCAL_TOKEN"
responses = true
messages = true
max_body_bytes = 65536
max_concurrency = 16
connect_timeout_ms = 2500
first_byte_timeout_ms = 3000
stream_idle_timeout_ms = 1000
request_timeout_ms = 4000
shutdown_grace_ms = 1000

[routing]
default_max_output_tokens = 1024
cross_provider_fallback_destinations = []
affinity_ttl_secs = 60
affinity_capacity = 128
max_connect_retries = 1

[[providers]]
name = "p-resp-only"
base_url = "http://{up_addr}/v1"
protocol = "responses"
api_key_env = "UP_KEY"
allow_insecure_loopback = true

[[models]]
provider = "p-resp-only"
id = "mock-resp-flash"
tier = "flash"
context_window = 128000
max_output_tokens = 4096
input_price_per_million_usd = 0.1
output_price_per_million_usd = 0.4
[models.capabilities]
text = true
function_tools = true
images = true
structured_output = true
upstream_state = true

[[models]]
provider = "p-resp-only"
id = "mock-resp-flagship"
tier = "flagship"
context_window = 128000
max_output_tokens = 8192
input_price_per_million_usd = 2.0
output_price_per_million_usd = 8.0
[models.capabilities]
text = true
function_tools = true
images = true
structured_output = true
upstream_state = true
"#
    );
    let cfg = Config::from_toml_str(&toml_str).unwrap();
    // 启用 /v1/messages 但没有 Messages 上游只应是警告，不是错误。
    let warnings = cfg.validate_structure().unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("server.messages is enabled")),
        "expected a translation warning, got {warnings:?}"
    );
    let mut keys = HashMap::new();
    keys.insert(
        "p-resp-only".to_string(),
        SecretString::new("SENTINEL_UPSTREAM_KEY_XYZ"),
    );
    let secrets = ResolvedSecrets {
        local_token: SecretString::new("SENTINEL_LOCAL_TOKEN_ABC"),
        provider_keys: keys,
    };
    (cfg, secrets)
}

async fn get_unused_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let p = l.local_addr().unwrap().port();
    drop(l);
    p
}

#[tokio::test]
async fn s01_and_s02_responses_and_messages_end_to_end() {
    let _log_buf = ensure_log_capture();
    let (up_addr, up_state) =
        spawn_controllable_upstream(UpstreamBehavior::Normal, String::new(), String::new()).await;
    let dead_port = get_unused_port().await;
    let (cfg, secrets) = build_gateway_config(up_addr, dead_port, None, false);

    let gw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (gw_addr, shutdown_tx, _handle) = spawn_gateway(cfg, secrets, gw_listener).unwrap();
    let client = Client::new();

    // 1. Responses SSE incremental delivery + split UTF-8 + affinity recording
    let t0 = Instant::now();
    let mut resp = client
        .post(format!("http://{gw_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({
            "model": "auto",
            "stream": true,
            "input": "请润色下面这段文字：\n网关支持流式响应。"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers().get("x-router-tier").unwrap(), "flash");
    assert!(resp.headers().get("x-router-request-id").is_some());

    let mut collected = String::new();
    let mut saw_first_delta_before_completion = false;
    while let Some(chunk) = resp.chunk().await.unwrap() {
        let s = String::from_utf8(chunk.to_vec()).unwrap();
        collected.push_str(&s);
        if collected.contains("中文分片测试:mock-resp-flash")
            && !collected.contains("response.completed")
        {
            // Confirm first usable output arrived before the 80ms final chunk delay
            if t0.elapsed() < Duration::from_millis(75) {
                saw_first_delta_before_completion = true;
            }
        }
    }
    assert!(
        saw_first_delta_before_completion,
        "SSE must stream incrementally before completion"
    );
    assert!(collected.contains("中文分片测试:mock-resp-flash"));
    assert!(collected.contains("response.completed"));

    // 2. Responses tool round: complex request -> Flagship, tool call -> tool output回传
    let mut tool_resp = client
        .post(format!("http://{gw_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({
            "model": "auto",
            "stream": true,
            "tools": [{ "type": "function", "name": "lookup_file", "parameters": {} }],
            "input": "Debug the cross-module race condition in src/lib.rs."
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(tool_resp.status(), 200);
    assert_eq!(
        tool_resp.headers().get("x-router-tier").unwrap(),
        "flagship"
    );
    let mut tool_sse = String::new();
    while let Some(chunk) = tool_resp.chunk().await.unwrap() {
        tool_sse.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(tool_sse.contains("call_sse_2"));

    // Send function_call_output with `call_sse_2` -> pinned back to Flagship
    let follow_resp = client
        .post(format!("http://{gw_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({
            "model": "auto",
            "stream": false,
            "input": [{ "type": "function_call_output", "call_id": "call_sse_2", "output": "ok" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(follow_resp.status(), 200);
    let follow_json: Value = follow_resp.json().await.unwrap();
    assert_eq!(follow_json["model"], "mock-resp-flagship");

    // 3. Continuation via `reasoning.encrypted_content` -> pinned to Flash/Flagship that emitted it
    // In step 1, `resp_sse_1` emitted `enc_secret_blob_12345` on `mock-resp-flash`!
    // Even with a complex prompt, opaque state pins to `mock-resp-flash`!
    let enc_resp = client
        .post(format!("http://{gw_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({
            "model": "auto",
            "stream": false,
            "input": [
                { "type": "reasoning", "encrypted_content": "enc_secret_blob_12345" },
                { "role": "user", "content": "Diagnose architecture" }
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(enc_resp.status(), 200);
    let enc_json: Value = enc_resp.json().await.unwrap();
    assert_eq!(enc_json["model"], "mock-resp-flash");

    // Unknown `previous_response_id` -> 409 Conflict and 0 upstream calls
    let calls_before = up_state.calls.lock().unwrap().len();
    let missing_prev = client
        .post(format!("http://{gw_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({
            "model": "auto",
            "previous_response_id": "resp_does_not_exist",
            "input": "hello"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_prev.status(), 409);
    assert_eq!(up_state.calls.lock().unwrap().len(), calls_before);

    // 4. Messages SSE tool_use -> tool_result & signed thinking & count_tokens
    let mut msg_resp = client
        .post(format!("http://{gw_addr}/v1/messages"))
        .header("x-api-key", "SENTINEL_LOCAL_TOKEN_ABC")
        .header("anthropic-version", "2023-06-01")
        .json(&json!({
            "model": "auto",
            "stream": true,
            "max_tokens": 1024,
            "tools": [{ "name": "read_file", "input_schema": { "type": "object" } }],
            "messages": [{ "role": "user", "content": "Please translate this text to English:\n今天天气很好，适合部署服务。" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(msg_resp.status(), 200);
    assert_eq!(msg_resp.headers().get("x-router-tier").unwrap(), "flash");
    let mut msg_sse = String::new();
    while let Some(chunk) = msg_resp.chunk().await.unwrap() {
        msg_sse.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(msg_sse.contains("message_start"));
    assert!(msg_sse.contains("toolu_sse_"));
    assert!(msg_sse.contains("message_stop"));

    // Extract toolu_sse_ id and send tool_result
    let calls_snapshot = up_state.calls.lock().unwrap().clone();
    assert_eq!(
        calls_snapshot.last().unwrap().x_api_key.as_deref(),
        Some("SENTINEL_UPSTREAM_KEY_XYZ")
    );
    assert!(calls_snapshot.last().unwrap().auth_header.is_none());

    let count_resp = client
        .post(format!("http://{gw_addr}/v1/messages/count_tokens"))
        .header("x-api-key", "SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({
            "model": "fast",
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(count_resp.status(), 200);
    let count_json: Value = count_resp.json().await.unwrap();
    assert_eq!(count_json["input_tokens"], 77);

    let _ = shutdown_tx.send(true);
}

#[tokio::test]
async fn f01_retry_policy_timeout_cancel_and_body_limits() {
    let _log_buf = ensure_log_capture();
    let (up_addr, up_state) =
        spawn_controllable_upstream(UpstreamBehavior::Normal, String::new(), String::new()).await;
    let dead_port = get_unused_port().await;

    // Case A: Dead primary, unauthorized cross-provider alt -> MUST NOT fall back across providers
    let (mut cfg_no_cross, secrets) =
        build_gateway_config(up_addr, dead_port, Some(up_addr), false);
    // Point first flash model to dead provider, second flash model to `p-resp-alt`
    cfg_no_cross.models[0].provider = "p-resp-dead".into();
    cfg_no_cross.models.insert(
        1,
        router_core::config::ModelConfig {
            provider: "p-resp-alt".into(),
            id: "mock-resp-flash-alt".into(),
            tier: Some(router_core::config::Tier::Flash),
            reasoning_effort: None,
            context_window: 128000,
            max_output_tokens: 4096,
            capabilities: cfg_no_cross.models[0].capabilities,
            input_price_per_million_usd: Some(0.1),
            output_price_per_million_usd: Some(0.4),
            cache_read_price_per_million_usd: None,
            cache_write_price_per_million_usd: None,
        },
    );

    let gw1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (gw1_addr, sd1, _) = spawn_gateway(cfg_no_cross.clone(), secrets.clone(), gw1).unwrap();
    let client = Client::new();

    let r_no_cross = client
        .post(format!("http://{gw1_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({ "model": "fast", "input": "Polish: hello world today." }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_no_cross.status(), 502);
    assert_eq!(up_state.calls.lock().unwrap().len(), 0);
    let _ = sd1.send(true);

    // Case B: Authorize `p-resp-alt` -> connects cleanly on retry!
    let mut cfg_with_cross = cfg_no_cross;
    cfg_with_cross.routing.cross_provider_fallback_destinations = vec!["p-resp-alt".into()];
    let gw2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (gw2_addr, sd2, _) = spawn_gateway(cfg_with_cross, secrets.clone(), gw2).unwrap();
    let r_cross = client
        .post(format!("http://{gw2_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({ "model": "fast", "input": "Polish: hello world today." }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_cross.status(), 200);
    assert_eq!(up_state.calls.lock().unwrap().len(), 1);
    assert_eq!(
        up_state.calls.lock().unwrap()[0].model,
        "mock-resp-flash-alt"
    );
    let _ = sd2.send(true);

    // Case C: 429 MUST NOT retry even when a second same-provider Flash exists
    *up_state.behavior.lock().unwrap() = UpstreamBehavior::RateLimit429;
    up_state.calls.lock().unwrap().clear();
    let (mut cfg_same, _) = build_gateway_config(up_addr, dead_port, None, false);
    cfg_same.models.insert(
        1,
        router_core::config::ModelConfig {
            provider: "p-resp-main".into(),
            id: "mock-resp-flash-2".into(),
            tier: Some(router_core::config::Tier::Flash),
            reasoning_effort: None,
            context_window: 128000,
            max_output_tokens: 4096,
            capabilities: cfg_same.models[0].capabilities,
            input_price_per_million_usd: Some(0.1),
            output_price_per_million_usd: Some(0.4),
            cache_read_price_per_million_usd: None,
            cache_write_price_per_million_usd: None,
        },
    );
    let gw3 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (gw3_addr, sd3, _) = spawn_gateway(cfg_same.clone(), secrets.clone(), gw3).unwrap();
    let r_429 = client
        .post(format!("http://{gw3_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({ "model": "fast", "input": "Polish: hello world today." }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_429.status(), 429);
    assert_eq!(
        r_429
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()),
        Some("37"),
        "upstream Retry-After must reach the client"
    );
    assert_eq!(up_state.calls.lock().unwrap().len(), 1);

    // Case D: First-byte timeout MUST NOT retry
    *up_state.behavior.lock().unwrap() = UpstreamBehavior::HangFirstByte;
    up_state.calls.lock().unwrap().clear();
    let r_to = client
        .post(format!("http://{gw3_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({ "model": "fast", "input": "Polish: hello world today." }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_to.status(), 504);
    assert_eq!(up_state.calls.lock().unwrap().len(), 1);

    // Case E: Client disconnect cancels upstream SSE stream
    *up_state.behavior.lock().unwrap() = UpstreamBehavior::Normal;
    let (cancel_tx, cancel_rx) = oneshot::channel();
    *up_state.cancel_notify.lock().unwrap() = Some(cancel_tx);
    let mut r_stream = client
        .post(format!("http://{gw3_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({ "model": "fast", "stream": true, "input": "Polish: hello world today." }))
        .send()
        .await
        .unwrap();
    let _first = r_stream.chunk().await.unwrap();
    drop(r_stream);
    tokio::time::timeout(Duration::from_millis(500), cancel_rx)
        .await
        .expect("upstream stream should cancel promptly after client disconnect")
        .unwrap();

    // Case F: Mid-stream drop must NOT retry or replay partial output
    *up_state.behavior.lock().unwrap() = UpstreamBehavior::MidStreamDrop;
    up_state.calls.lock().unwrap().clear();
    let mut r_drop = client
        .post(format!("http://{gw3_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({ "model": "fast", "stream": true, "input": "Polish: hello world today." }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_drop.status(), 200);
    let mut drop_buf = String::new();
    let mut saw_stream_err = false;
    while let Some(res) = r_drop.chunk().await.transpose() {
        match res {
            Ok(b) => drop_buf.push_str(&String::from_utf8_lossy(&b)),
            Err(_) => {
                saw_stream_err = true;
                break;
            }
        }
    }
    assert!(drop_buf.contains("resp_drop_1"));
    assert!(!drop_buf.contains("response.completed"));
    assert!(saw_stream_err || !drop_buf.contains("response.completed"));
    assert_eq!(up_state.calls.lock().unwrap().len(), 1);

    // Case G: Upstream context-length error preserves sanitized context semantic
    *up_state.behavior.lock().unwrap() = UpstreamBehavior::ContextLength400;
    let r_ctx = client
        .post(format!("http://{gw3_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({ "model": "fast", "input": "Polish: hello world today." }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_ctx.status(), 400);
    let ctx_json: Value = r_ctx.json().await.unwrap();
    assert_eq!(ctx_json["error"]["code"], "upstream_context_length");

    // Case H: Oversized request returns 413 with Responses JSON error envelope
    let big = "x".repeat(8192);
    let r_big = client
        .post(format!("http://{gw3_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({ "model": "fast", "input": big }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_big.status(), 413);
    let big_json: Value = r_big.json().await.unwrap();
    assert_eq!(big_json["error"]["code"], "request_too_large");

    let _ = sd3.send(true);
}

#[tokio::test]
async fn a01_auth_redirects_models_health_and_log_redaction() {
    let log_buf = ensure_log_capture();
    let (redir_addr, redir_state) =
        spawn_controllable_upstream(UpstreamBehavior::Normal, String::new(), String::new()).await;
    let raw_err_sentinel = "SENTINEL_RAW_UPSTREAM_ERROR_SECRET";
    let (up_addr, up_state) = spawn_controllable_upstream(
        UpstreamBehavior::Redirect302,
        format!("http://{redir_addr}/v1/responses"),
        raw_err_sentinel.to_string(),
    )
    .await;
    let dead_port = get_unused_port().await;
    let (cfg, secrets) = build_gateway_config(up_addr, dead_port, None, false);

    let gw = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (gw_addr, sd, _) = spawn_gateway(cfg, secrets, gw).unwrap();
    let client = Client::new();

    // 1. /health requires no auth and leaks nothing
    let health = client
        .get(format!("http://{gw_addr}/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status(), 200);
    let health_json: Value = health.json().await.unwrap();
    assert_eq!(health_json["status"], "ok");
    assert_eq!(health_json["endpoints"]["responses"], true);
    assert_eq!(health_json["endpoints"]["messages"], true);
    assert_eq!(health_json["tiers"]["responses"]["flash"], true);
    assert_eq!(health_json["tiers"]["responses"]["flagship"], true);

    // 2. /v1/models requires auth and only returns local aliases
    let models_unauth = client
        .get(format!("http://{gw_addr}/v1/models"))
        .send()
        .await
        .unwrap();
    assert_eq!(models_unauth.status(), 401);

    let models_ok = client
        .get(format!("http://{gw_addr}/v1/models"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .send()
        .await
        .unwrap();
    assert_eq!(models_ok.status(), 200);
    let models_json: Value = models_ok.json().await.unwrap();
    let ids: Vec<&str> = models_json["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["auto", "fast", "strong"]);

    let models_x_api_key = client
        .get(format!("http://{gw_addr}/v1/models"))
        .header("x-api-key", "SENTINEL_LOCAL_TOKEN_ABC")
        .send()
        .await
        .unwrap();
    assert_eq!(models_x_api_key.status(), 200);

    // 3. Conflicting dual auth headers rejected
    let conflict_auth = client
        .post(format!("http://{gw_addr}/v1/messages"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .header("x-api-key", "WRONG_SECOND_KEY")
        .json(&json!({ "model": "auto", "messages": [{"role": "user", "content": "hi"}] }))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict_auth.status(), 401);

    // 4. Upstream redirect is blocked and target receives 0 requests
    let redir_res = client
        .post(format!("http://{gw_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({ "model": "fast", "input": "Polish: SENTINEL_PROMPT_BODY_999" }))
        .send()
        .await
        .unwrap();
    assert_eq!(redir_res.status(), 502);
    assert_eq!(redir_state.calls.lock().unwrap().len(), 0);

    // 5. Upstream raw error body with sensitive string is NOT forwarded or logged
    *up_state.behavior.lock().unwrap() = UpstreamBehavior::RawSecretLeakError;
    let err_res = client
        .post(format!("http://{gw_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({ "model": "fast", "input": "Polish: SENTINEL_PROMPT_BODY_999" }))
        .send()
        .await
        .unwrap();
    assert_eq!(err_res.status(), 502);
    let err_body = err_res.text().await.unwrap();
    assert!(!err_body.contains(raw_err_sentinel));

    // 6. Verify logs contain zero secret/prompt/raw-error sentinels even at DEBUG level
    let logs = String::from_utf8_lossy(&log_buf.lock().unwrap()).to_string();
    for sentinel in [
        "SENTINEL_LOCAL_TOKEN_ABC",
        "SENTINEL_UPSTREAM_KEY_XYZ",
        "SENTINEL_PROMPT_BODY_999",
        raw_err_sentinel,
    ] {
        assert!(
            !logs.contains(sentinel),
            "log output leaked sentinel '{sentinel}'"
        );
    }

    let _ = sd.send(true);
}

#[tokio::test]
async fn v2_fix4_context_length_keywords_and_controller_g02_g04_g05() {
    let (up_addr, up_state) =
        spawn_controllable_upstream(UpstreamBehavior::Normal, String::new(), String::new()).await;
    let dead_port = get_unused_port().await;
    let (mut cfg, _) = build_gateway_config(up_addr, dead_port, None, false);
    cfg.routing.unrecognized_model_policy = UnrecognizedModelPolicy::MapToAuto;

    let mut secret_map = MapSecretProvider::default();
    secret_map.insert("ROUTER_LOCAL_TOKEN", "SENTINEL_LOCAL_TOKEN_ABC");
    secret_map.insert("UP_KEY", "SENTINEL_UPSTREAM_KEY_XYZ");

    let controller = GatewayController::new(cfg.clone());
    let status = controller.start(&secret_map).await.unwrap();
    assert!(status.running);
    let gw_addr = status.listen_addr.clone().unwrap();

    // Invalid reload must fail WITHOUT stopping the running gateway (G02)
    let mut bad_cfg = cfg.clone();
    bad_cfg.server.listen = "0.0.0.0:8787".to_string();
    assert!(controller
        .reload_config(bad_cfg, &secret_map)
        .await
        .is_err());
    assert!(controller.status().await.running);

    let client = Client::new();

    // Unknown model name maps to `auto` when policy is `map_to_auto` (FIX-3 / G05)
    let r_flash = client
        .post(format!("http://{gw_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({
            "model": "gpt-4o-client-builtin",
            "stream": false,
            "input": "Please polish this sentence:\nThe gateway started cleanly."
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_flash.status(), 200);
    assert_eq!(r_flash.headers().get("x-router-tier").unwrap(), "flash");

    // Complex task goes to flagship and produces a response ID for affinity test
    let r_flag = client
        .post(format!("http://{gw_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({
            "model": "auto",
            "stream": false,
            "input": "Diagnose this cross-module concurrency deadlock."
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_flag.status(), 200);
    assert_eq!(r_flag.headers().get("x-router-tier").unwrap(), "flagship");
    let flag_json: Value = r_flag.json().await.unwrap();
    let resp_id = flag_json["id"].as_str().unwrap().to_string();

    // TelemetryHub recorded both requests & computed non-negative savings (FIX-2 / G04)
    let recent = controller.telemetry().recent();
    assert_eq!(recent.len(), 2);
    let summary = controller.telemetry().summary();
    assert_eq!(summary.flash_requests, 1);
    assert_eq!(summary.flagship_requests, 1);
    assert!(summary.estimated_savings_usd > 0.0);

    // RuntimeModeOverride ForceFlash affects new `auto` requests, NOT affinity-pinned ones (FIX-5 / G05)
    controller.set_mode_override(RuntimeModeOverride::ForceFlash);
    let r_forced = client
        .post(format!("http://{gw_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({
            "model": "auto",
            "stream": false,
            "input": "Design a multi-file migration plan."
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_forced.headers().get("x-router-tier").unwrap(), "flash");

    let r_pinned = client
        .post(format!("http://{gw_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({
            "model": "auto",
            "stream": false,
            "previous_response_id": resp_id,
            "input": "continue"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_pinned.headers().get("x-router-tier").unwrap(), "flagship");

    // FIX-4: Context length error preserves protocol-specific keywords without leaking upstream secrets
    *up_state.behavior.lock().unwrap() = UpstreamBehavior::ContextLength400;
    let r_msg_ctx = client
        .post(format!("http://{gw_addr}/v1/messages"))
        .header("x-api-key", "SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({
            "model": "auto",
            "max_tokens": 256,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_msg_ctx.status(), 400);
    let msg_err_body = r_msg_ctx.text().await.unwrap();
    assert!(msg_err_body.contains("prompt is too long"));
    assert!(!msg_err_body.contains("SENTINEL_UPSTREAM_KEY_XYZ"));

    let r_resp_ctx = client
        .post(format!("http://{gw_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({ "model": "auto", "input": "hi" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_resp_ctx.status(), 400);
    let resp_err_body = r_resp_ctx.text().await.unwrap();
    assert!(resp_err_body.contains("context_length_exceeded"));

    // Live token reload: rotating local_token immediately invalidates old token and accepts new token on /v1/models
    let mut rotated_secrets = MapSecretProvider::default();
    rotated_secrets.insert("ROUTER_LOCAL_TOKEN", "SENTINEL_LOCAL_TOKEN_ROTATED");
    rotated_secrets.insert("UP_KEY", "SENTINEL_UPSTREAM_KEY_XYZ");
    let reloaded = controller
        .reload_config(controller.config_snapshot(), &rotated_secrets)
        .await
        .unwrap();
    assert!(reloaded.running);
    let reloaded_addr = reloaded.listen_addr.unwrap();

    let old_tok_res = client
        .get(format!("http://{reloaded_addr}/v1/models"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .send()
        .await
        .unwrap();
    assert_eq!(old_tok_res.status(), 401);

    let new_tok_res = client
        .get(format!("http://{reloaded_addr}/v1/models"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ROTATED")
        .send()
        .await
        .unwrap();
    assert_eq!(new_tok_res.status(), 200);

    let stopped = controller.stop().await.unwrap();
    assert!(!stopped.running);
}

#[tokio::test]
async fn bridge_serves_messages_from_a_responses_only_upstream() {
    let (up_addr, up_state) =
        spawn_controllable_upstream(UpstreamBehavior::Normal, String::new(), String::new()).await;
    let (cfg, secrets) = build_responses_only_bridge_config(up_addr);

    let gw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (gw_addr, shutdown_tx, _handle) = spawn_gateway(cfg, secrets, gw_listener).unwrap();
    let client = Client::new();
    let auth = |req: reqwest::RequestBuilder| req.header("x-api-key", "SENTINEL_LOCAL_TOKEN_ABC");

    // 1. 非流式：请求被改写成 Responses 形状发往 /v1/responses，回复翻回 Anthropic 形状。
    let resp = auth(client.post(format!("http://{gw_addr}/v1/messages")))
        .json(&json!({
            "model": "auto",
            "max_tokens": 256,
            "system": "You are terse.",
            "messages": [
                {"role": "user", "content": [
                    {"type": "text", "text": "请润色这句话"},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}}
                ]}
            ],
            "tools": [{ "name": "lookup_file", "description": "read a file", "input_schema": {"type": "object", "properties": {"file": {"type": "string"}}} }],
            "tool_choice": {"type": "auto"}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let first_tier = resp
        .headers()
        .get("x-router-tier")
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["type"], "message");
    assert_eq!(body["role"], "assistant");
    assert_eq!(body["content"][0]["type"], "text");
    let first_text = body["content"][0]["text"].as_str().unwrap();
    assert!(first_text.starts_with("ok:mock-resp-"));
    assert_eq!(body["stop_reason"], "end_turn");
    assert_eq!(body["usage"]["input_tokens"], 50);
    assert_eq!(body["usage"]["output_tokens"], 12);

    // 上游看到的是 Responses 请求，且只带网关自己的鉴权头。
    let calls = up_state.calls.lock().unwrap().clone();
    let call = calls
        .iter()
        .find(|c| c.path == "/v1/responses")
        .expect("request must be dispatched to /v1/responses");
    assert!(calls.iter().all(|c| c.path != "/v1/messages"));
    let served_model = first_text.strip_prefix("ok:").unwrap().to_string();
    assert_eq!(call.model, served_model);
    assert_eq!(
        first_tier,
        if served_model.ends_with("flagship") {
            "flagship"
        } else {
            "flash"
        }
    );
    assert_eq!(
        call.auth_header.as_deref(),
        Some("Bearer SENTINEL_UPSTREAM_KEY_XYZ")
    );
    let sent = &call.body;
    assert_eq!(sent["instructions"], "You are terse.");
    assert_eq!(sent["store"], false);
    assert_eq!(sent["max_output_tokens"], 256);
    assert_eq!(sent["input"][0]["role"], "user");
    assert_eq!(sent["input"][0]["content"][0]["type"], "input_text");
    assert_eq!(sent["input"][0]["content"][0]["text"], "请润色这句话");
    assert_eq!(sent["input"][0]["content"][1]["type"], "input_image");
    assert!(sent["input"][0]["content"][1]["image_url"]
        .as_str()
        .unwrap()
        .starts_with("data:image/png;base64,AAAA"));
    assert_eq!(sent["tools"][0]["type"], "function");
    assert_eq!(sent["tools"][0]["name"], "lookup_file");
    assert_eq!(sent["tools"][0]["parameters"]["type"], "object");
    assert!(sent.get("system").is_none());

    // 2. 流式纯文本：Responses SSE 被翻成 Anthropic 事件序列。
    let mut stream_resp = auth(client.post(format!("http://{gw_addr}/v1/messages")))
        .json(&json!({
            "model": "auto",
            "stream": true,
            "max_tokens": 256,
            "messages": [{"role": "user", "content": "写一句话"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(stream_resp.status(), 200);
    let ctype = stream_resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    assert!(ctype.starts_with("text/event-stream"));
    let mut sse = String::new();
    while let Some(chunk) = stream_resp.chunk().await.unwrap() {
        sse.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(sse.contains("event: message_start"));
    assert!(sse.contains("\"type\":\"text_delta\""));
    assert!(sse.contains("中文分片测试:mock-resp-"));
    assert!(sse.contains("\"stop_reason\":\"end_turn\""));
    assert!(sse.contains("event: message_stop"));

    // 3. 工具回合：streaming 工具调用翻成 tool_use 块，call_id 记录下来供后续亲和复用。
    let mut tool_resp = auth(client.post(format!("http://{gw_addr}/v1/messages")))
        .json(&json!({
            "model": "auto",
            "stream": true,
            "max_tokens": 256,
            "tools": [{ "name": "lookup_file", "input_schema": {"type": "object"} }],
            "messages": [{"role": "user", "content": "Debug the cross-module race condition in src/lib.rs."}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(tool_resp.status(), 200);
    assert_eq!(
        tool_resp.headers().get("x-router-tier").unwrap(),
        "flagship"
    );
    let mut tool_sse = String::new();
    while let Some(chunk) = tool_resp.chunk().await.unwrap() {
        tool_sse.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(tool_sse.contains("\"type\":\"tool_use\""));
    assert!(tool_sse.contains("\"name\":\"lookup_file\""));
    assert!(tool_sse.contains("\"type\":\"input_json_delta\""));
    assert!(tool_sse.contains("\"stop_reason\":\"tool_use\""));
    let call_id = tool_sse
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|data| serde_json::from_str::<Value>(data).ok())
        .find_map(|frame| {
            let block = frame.get("content_block")?;
            (block["type"] == "tool_use").then(|| block["id"].as_str().unwrap().to_string())
        })
        .expect("tool_use block must carry a call id");

    // 4. 把工具结果送回：翻成 function_call / function_call_output，并沿用同一档位。
    let follow = auth(client.post(format!("http://{gw_addr}/v1/messages")))
        .json(&json!({
            "model": "auto",
            "max_tokens": 256,
            "tools": [{ "name": "lookup_file", "input_schema": {"type": "object"} }],
            "messages": [
                {"role": "user", "content": "Debug the cross-module race condition in src/lib.rs."},
                {"role": "assistant", "content": [
                    {"type": "text", "text": "我先读一下文件。"},
                    {"type": "tool_use", "id": call_id, "name": "lookup_file", "input": {"file": "lib.rs"}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": call_id, "content": "fn main() {}"}
                ]}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(follow.status(), 200);
    assert_eq!(follow.headers().get("x-router-tier").unwrap(), "flagship");
    let follow_body: Value = follow.json().await.unwrap();
    assert_eq!(follow_body["stop_reason"], "end_turn");
    assert!(follow_body["content"][0]["text"]
        .as_str()
        .unwrap()
        .starts_with("ok:mock-resp-flagship"));

    let calls = up_state.calls.lock().unwrap().clone();
    let last = calls
        .iter()
        .rev()
        .find(|c| c.path == "/v1/responses")
        .unwrap();
    let input = last.body["input"].as_array().unwrap();
    let fc = input
        .iter()
        .find(|i| i["type"] == "function_call")
        .expect("assistant tool_use must become a function_call item");
    assert_eq!(fc["call_id"], call_id.as_str());
    assert_eq!(fc["name"], "lookup_file");
    // 入参以字符串形式随 function_call 一起发出。
    assert_eq!(
        serde_json::from_str::<Value>(fc["arguments"].as_str().unwrap()).unwrap(),
        json!({"file": "lib.rs"})
    );
    let fco = input
        .iter()
        .find(|i| i["type"] == "function_call_output")
        .expect("tool_result must become a function_call_output item");
    assert_eq!(fco["call_id"], call_id.as_str());
    assert_eq!(fco["output"], "fn main() {}");

    // 5. count_tokens 没有 Responses 上游可转发时明确报不可用，而不是编造计数。
    let count = auth(client.post(format!("http://{gw_addr}/v1/messages/count_tokens")))
        .json(&json!({
            "model": "auto",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(count.status(), 501);
    let count_body: Value = count.json().await.unwrap();
    assert_eq!(count_body["type"], "error");
    assert_eq!(count_body["error"]["type"], "api_error");
    assert!(count_body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("no token-counting endpoint"));

    let _ = shutdown_tx.send(true);
}

/// 上游用 HTTP 200 返回失败载荷时，三个非流式入口都必须回错误信封，而不是
/// 把空回复当成功交给客户端（P0-1 / P0-2 的契约）。
#[tokio::test]
async fn http_200_failure_payload_is_an_error_on_every_entry_point() {
    let (up_addr, up_state) = spawn_controllable_upstream(
        UpstreamBehavior::FailedPayload200,
        String::new(),
        String::new(),
    )
    .await;
    let dead_port = get_unused_port().await;

    // --- Responses 原生非流式 ---
    let (cfg, secrets) = build_gateway_config(up_addr, dead_port, None, false);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (gw_addr, shutdown_tx, _handle) = spawn_gateway(cfg, secrets, listener).unwrap();
    let client = Client::new();

    let resp = client
        .post(format!("http://{gw_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({ "model": "fast", "input": "hi" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 502);
    assert_eq!(
        resp.headers().get("x-router-error-code").unwrap(),
        "upstream_invalid_response"
    );
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"]["code"], "upstream_invalid_response");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("upstream exploded mid-flight"));

    // --- Messages 原生非流式 ---
    let resp = client
        .post(format!("http://{gw_addr}/v1/messages"))
        .header("x-api-key", "SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({
            "model": "fast",
            "max_tokens": 64,
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 502);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["type"], "error");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("messages upstream exploded"));

    let _ = shutdown_tx.send(true);

    // --- Messages → Responses 桥接分支：绝不能是 end_turn 空消息 ---
    let (cfg, secrets) = build_responses_only_bridge_config(up_addr);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (gw_addr, shutdown_tx, _handle) = spawn_gateway(cfg, secrets, listener).unwrap();

    let resp = client
        .post(format!("http://{gw_addr}/v1/messages"))
        .header("x-api-key", "SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({
            "model": "auto",
            "max_tokens": 64,
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        502,
        "bridge must not fabricate a 200 end_turn"
    );
    assert_eq!(
        resp.headers().get("x-router-error-code").unwrap(),
        "upstream_invalid_response"
    );
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["type"], "error");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("upstream exploded mid-flight"));

    let _ = shutdown_tx.send(true);
    let _ = up_state;
}

/// 客户端只发 headers、迟迟不传 body 时，请求必须在读取超时后失败，且不占用
/// 并发名额：超时之后正常请求仍能被接受（P0-3）。
#[tokio::test]
async fn slow_request_body_times_out_without_holding_a_permit() {
    let (up_addr, _up_state) =
        spawn_controllable_upstream(UpstreamBehavior::Normal, String::new(), String::new()).await;
    let dead_port = get_unused_port().await;
    let (mut cfg, secrets) = build_gateway_config(up_addr, dead_port, None, false);
    cfg.server.max_concurrency = 1;
    cfg.server.body_timeout_ms = 150;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (gw_addr, shutdown_tx, _handle) = spawn_gateway(cfg, secrets, listener).unwrap();

    // 原始 TCP：写出 headers 与半截 body，然后什么都不发。
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut raw = tokio::net::TcpStream::connect(gw_addr).await.unwrap();
    raw.write_all(
        b"POST /v1/responses HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer SENTINEL_LOCAL_TOKEN_ABC\r\nContent-Type: application/json\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{\"model\":",
    )
    .await
    .unwrap();

    // 服务器必须在读取超时后自己回 408，而不是干等客户端补齐 body。
    let mut reply = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), raw.read_to_end(&mut reply))
        .await
        .expect("gateway must answer a stalled request body before the test timeout")
        .unwrap();
    let reply_text = String::from_utf8_lossy(&reply);
    assert!(
        reply_text.starts_with("HTTP/1.1 408"),
        "expected a 408 body-timeout response, got: {}",
        reply_text.lines().next().unwrap_or("")
    );
    drop(raw);

    // 名额若被那条滴流连接占住，这里会 503；超时归还后应正常 200。
    let client = Client::new();
    let resp = client
        .post(format!("http://{gw_addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({ "model": "fast", "input": "hi" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        200,
        "permit was not returned after body timeout"
    );

    let _ = shutdown_tx.send(true);
}

// Exercise both native wires, both Chat translations and the Messages bridge over TCP.
async fn assert_stream_outcomes(path: &str, native: bool, messages_wire: bool) {
    use axum::body::Body;
    use futures_util::stream;

    for (scenario, status) in [
        ("normal", "completed"),
        ("incomplete", "incomplete"),
        ("eof", "upstream_stream_error"),
        ("error", "upstream_error_event"),
        ("half_tool", "upstream_stream_error"),
        ("invalid_terminal", "upstream_stream_error"),
        ("cancel", "cancelled"),
    ] {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = upstream.local_addr().unwrap();
        let app = Router::new().route(
            if messages_wire { "/v1/messages" } else { "/v1/responses" },
            post(move || async move {
                let mut data = if messages_wire {
                    concat!(
                        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\"}}\n\n",
                        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"partial text\"}}\n\n",
                        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                    ).to_string()
                } else {
                    "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"partial text\"}\n\n".to_string()
                };
                match (messages_wire, scenario) {
                    (false, "normal") => data.push_str("event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"status\":\"completed\"}}\n\n"),
                    (false, "incomplete") => data.push_str("event: response.incomplete\ndata: {\"type\":\"response.incomplete\",\"response\":{\"id\":\"r1\",\"status\":\"incomplete\",\"incomplete_details\":{\"reason\":\"max_output_tokens\"}}}\n\n"),
                    (false, "error") => data.push_str("event: response.failed\ndata: {\"type\":\"response.failed\",\"response\":{\"id\":\"r1\",\"status\":\"failed\",\"error\":{\"message\":\"mock failure\"}}}\n\n"),
                    (false, "half_tool") => data.push_str(concat!(
                        "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"function_call\",\"id\":\"fc1\",\"call_id\":\"call1\",\"name\":\"read\"}}\n\n",
                        "data: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc1\",\"delta\":\"{\\\"path\\\":\"}\n\n",
                    )),
                    (false, "invalid_terminal") => data.push_str("event: response.completed\ndata: {}\n\n"),
                    (true, "normal" | "incomplete") => {
                        let reason = if scenario == "normal" { "end_turn" } else { "max_tokens" };
                        data.push_str(&format!("data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"{reason}\"}}}}\n\nevent: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n"));
                    }
                    (true, "error") => data.push_str("event: error\ndata: {\"type\":\"error\",\"error\":{\"message\":\"mock failure\"}}\n\n"),
                    (true, "half_tool") => data.push_str(concat!(
                        "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tool1\",\"name\":\"read\",\"input\":{}}}\n\n",
                        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\"}}\n\n",
                    )),
                    (true, "invalid_terminal") => data.push_str("event: message_stop\ndata: {}\n\n"),
                    _ => {}
                }
                let body = if scenario == "cancel" {
                    use futures_util::StreamExt;
                    Body::from_stream(stream::iter([Ok::<_, std::io::Error>(Bytes::from(data))]).chain(stream::pending()))
                } else {
                    Body::from(data)
                };
                ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], body)
            }),
        );
        tokio::spawn(async move { axum::serve(upstream, app).await.unwrap() });
        let (mut cfg, _) = build_gateway_config(addr, addr.port(), None, false);
        cfg.models.retain(|m| {
            m.provider
                == if messages_wire {
                    "p-msg-main"
                } else {
                    "p-resp-main"
                }
        });
        let mut secrets = MapSecretProvider::default();
        secrets.insert("ROUTER_LOCAL_TOKEN", "SENTINEL_LOCAL_TOKEN_ABC");
        secrets.insert("UP_KEY", "SENTINEL_UPSTREAM_KEY_XYZ");
        let controller = GatewayController::new(cfg);
        let gw = controller
            .start(&secrets)
            .await
            .unwrap()
            .listen_addr
            .unwrap();
        let mut resp = Client::new().post(format!("http://{gw}{path}"))
            .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
            .json(&if path == "/v1/responses" {
                json!({"model":"fast","input":"hello","stream":true})
            } else {
                json!({"model":"fast","messages":[{"role":"user","content":"hello"}],"max_tokens":128,"stream":true})
            }).send().await.unwrap();
        assert_eq!(resp.status(), 200, "{path}/{scenario}");

        if scenario == "cancel" {
            assert!(resp.chunk().await.unwrap().is_some());
            drop(resp);
        } else {
            let mut output = String::new();
            let abnormal = loop {
                match resp.chunk().await {
                    Ok(Some(chunk)) => output.push_str(&String::from_utf8_lossy(&chunk)),
                    Ok(None) => break false,
                    Err(_) => break true,
                }
            };
            let chat = path == "/v1/chat/completions";
            let (success, incomplete) = if chat {
                ("\"finish_reason\":\"stop\"", "\"finish_reason\":\"length\"")
            } else if path == "/v1/messages" {
                (
                    "\"stop_reason\":\"end_turn\"",
                    "\"stop_reason\":\"max_tokens\"",
                )
            } else {
                ("event: response.completed", "event: response.incomplete")
            };
            let label = format!(
                "{path}, native={native}, messages_wire={messages_wire}, {scenario}: {output}"
            );
            if matches!(scenario, "normal" | "incomplete") {
                assert!(!abnormal && output.contains("partial text"), "{label}");
                assert!(
                    output.contains(if scenario == "normal" {
                        success
                    } else {
                        incomplete
                    }),
                    "{label}"
                );
            } else {
                assert!(
                    !output.contains(success)
                        && !output.contains("\"finish_reason\":\"tool_calls\"")
                        && !output.contains("\"stop_reason\":\"tool_use\""),
                    "{label}"
                );
                assert!(
                    abnormal || output.contains("\"error\":") || output.contains("event: error\n"),
                    "no recognizable error: {label}"
                );
            }
        }
        let telemetry = controller.telemetry();
        let row = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(row) = telemetry.recent().into_iter().next() {
                    break row;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(row.status, status, "{path}/{scenario}");
        if matches!(scenario, "normal" | "incomplete") {
            // Mock stream emits `"partial text"` (12 bytes -> 4 estimated output tokens)
            // without an upstream `usage` object: local fallback must populate tokens,
            // actual_cost_usd, baseline_flagship_cost_usd, and CostStatus::EstimatedOnly.
            assert!(
                row.usage.input_tokens.is_some_and(|n| n > 0),
                "{path}/{scenario}: expected estimated input_tokens, got {:?}",
                row.usage
            );
            assert_eq!(
                row.usage.output_tokens,
                Some(4),
                "{path}/{scenario}: expected 12 bytes -> 4 estimated output tokens"
            );
            assert_eq!(
                row.cost_status,
                router_core::telemetry::CostStatus::EstimatedOnly,
                "{path}/{scenario}"
            );
            assert!(row.actual_cost_usd.is_some(), "{path}/{scenario}");
            assert!(
                row.baseline_flagship_cost_usd.is_some(),
                "{path}/{scenario}"
            );
        } else {
            // Abnormal endings without upstream usage must NOT fabricate EstimatedOnly billing.
            assert_eq!(
                row.cost_status,
                router_core::telemetry::CostStatus::UnknownUsage,
                "{path}/{scenario}"
            );
            assert!(row.actual_cost_usd.is_none(), "{path}/{scenario}");
        }
        if scenario == "eof" {
            assert_eq!(row.error_code.as_deref(), Some("upstream_missing_terminal"));
        }
        if scenario == "cancel" {
            assert_eq!(row.error_code.as_deref(), Some("client_disconnected"));
        }
        controller.stop().await.unwrap();
    }
}

#[tokio::test]
async fn stream_outcomes_native_responses() {
    assert_stream_outcomes("/v1/responses", true, false).await;
}

#[tokio::test]
async fn stream_outcomes_native_messages() {
    assert_stream_outcomes("/v1/messages", true, true).await;
}

#[tokio::test]
async fn stream_outcomes_messages_bridge() {
    assert_stream_outcomes("/v1/messages", false, false).await;
}

#[tokio::test]
async fn stream_outcomes_chat_from_responses() {
    assert_stream_outcomes("/v1/chat/completions", false, false).await;
}

#[tokio::test]
async fn stream_outcomes_chat_from_messages() {
    assert_stream_outcomes("/v1/chat/completions", false, true).await;
}

/// reload 校验通过、但新配置绑不上端口（被别的进程抢占）时，控制器必须把内存
/// 配置与运行实例回滚到旧配置，而不是留下"新配置 + 已停止"的状态（P0-5）。
#[tokio::test]
async fn reload_bind_failure_rolls_back_to_the_previous_config() {
    let (up_addr, _up_state) =
        spawn_controllable_upstream(UpstreamBehavior::Normal, String::new(), String::new()).await;
    let dead_port = get_unused_port().await;
    let (mut cfg, _) = build_gateway_config(up_addr, dead_port, None, false);

    let old_port = get_unused_port().await;
    cfg.server.listen = format!("127.0.0.1:{old_port}");

    let mut secret_map = MapSecretProvider::default();
    secret_map.insert("ROUTER_LOCAL_TOKEN", "SENTINEL_LOCAL_TOKEN_ABC");
    secret_map.insert("UP_KEY", "SENTINEL_UPSTREAM_KEY_XYZ");

    let controller = GatewayController::new(cfg.clone());
    let status = controller.start(&secret_map).await.unwrap();
    assert!(status.running);

    // 抢占新端口：校验会通过，但 bind 必然失败。
    let squatter = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let taken = squatter.local_addr().unwrap();
    let mut new_cfg = cfg.clone();
    new_cfg.server.listen = taken.to_string();

    let err = controller
        .reload_config(new_cfg, &secret_map)
        .await
        .expect_err("reload must fail when the new address is taken");
    assert!(err.contains("reload 失败"), "{err}");

    let after = controller.status().await;
    assert!(
        after.running,
        "old gateway must be running again after rollback"
    );
    assert_eq!(
        after.configured_listen,
        format!("127.0.0.1:{old_port}"),
        "in-memory config must be rolled back"
    );

    // 回滚后的网关仍可用。
    let addr = after.listen_addr.clone().unwrap();
    let resp = Client::new()
        .get(format!("http://{addr}/health"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    drop(squatter);
    let _ = controller.stop().await;
}

#[tokio::test]
async fn prompt_cache_tokens_are_parsed_and_billed_accurately_across_protocols() {
    use axum::response::IntoResponse;
    use axum::routing::post;
    use axum::Router;

    let up_app = Router::new()
        .route(
            "/v1/messages",
            post(|Json(body): Json<Value>| async move {
                let is_stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
                if is_stream {
                    let sse = concat!(
                        "event: message_start\n",
                        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_c1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"m\",\"usage\":{\"input_tokens\":100,\"cache_read_input_tokens\":100000,\"cache_creation_input_tokens\":2000,\"output_tokens\":1}}}\n\n",
                        "event: content_block_start\n",
                        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                        "event: content_block_delta\n",
                        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"cached ok\"}}\n\n",
                        "event: content_block_stop\n",
                        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                        "event: message_delta\n",
                        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":500}}\n\n",
                        "event: message_stop\n",
                        "data: {\"type\":\"message_stop\"}\n\n"
                    );
                    (
                        StatusCode::OK,
                        [(
                            axum::http::header::CONTENT_TYPE,
                            "text/event-stream; charset=utf-8",
                        )],
                        sse,
                    )
                        .into_response()
                } else {
                    Json(json!({
                        "id": "msg_c2",
                        "type": "message",
                        "role": "assistant",
                        "model": "m",
                        "content": [{"type": "text", "text": "ok"}],
                        "stop_reason": "end_turn",
                        "usage": {
                            "input_tokens": 100,
                            "cache_read_input_tokens": 100_000,
                            "cache_creation_input_tokens": 2_000,
                            "output_tokens": 500
                        }
                    }))
                    .into_response()
                }
            }),
        )
        .route(
            "/v1/responses",
            post(|Json(body): Json<Value>| async move {
                let is_stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
                if is_stream {
                    let sse = concat!(
                        "event: response.output_text.delta\n",
                        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"cached resp\"}\n\n",
                        "event: response.completed\n",
                        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_c1\",\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"cached resp\"}]}],\"usage\":{\"input_tokens\":100000,\"input_tokens_details\":{\"cached_tokens\":80000},\"output_tokens\":1000}}}\n\n"
                    );
                    (
                        StatusCode::OK,
                        [(
                            axum::http::header::CONTENT_TYPE,
                            "text/event-stream; charset=utf-8",
                        )],
                        sse,
                    )
                        .into_response()
                } else {
                    Json(json!({
                        "id": "resp_c2",
                        "object": "response",
                        "status": "completed",
                        "output": [{"type": "message", "content": [{"type": "output_text", "text": "ok"}]}],
                        "usage": {
                            "input_tokens": 100_000,
                            "input_tokens_details": { "cached_tokens": 80_000 },
                            "output_tokens": 1_000
                        }
                    }))
                    .into_response()
                }
            }),
        );

    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    let up_task = tokio::spawn(async move { axum::serve(up_listener, up_app).await.unwrap() });

    let dead_port = get_unused_port().await;
    let (mut cfg, _) = build_gateway_config(up_addr, dead_port, None, false);
    cfg.server.listen = format!("127.0.0.1:{}", get_unused_port().await);
    for m in &mut cfg.models {
        if m.id == "mock-resp-flagship" {
            m.input_price_per_million_usd = Some(1.25);
            m.output_price_per_million_usd = Some(10.0);
            m.cache_read_price_per_million_usd = Some(0.125);
        } else if m.id == "mock-msg-flagship" {
            m.input_price_per_million_usd = Some(3.0);
            m.output_price_per_million_usd = Some(15.0);
        }
    }

    let mut secret_map = MapSecretProvider::default();
    secret_map.insert("ROUTER_LOCAL_TOKEN", "SENTINEL_LOCAL_TOKEN_ABC");
    secret_map.insert("UP_KEY", "SENTINEL_UPSTREAM_KEY_XYZ");

    let controller = GatewayController::new(cfg);
    let status = controller.start(&secret_map).await.unwrap();
    let addr = status.listen_addr.unwrap();
    let client = Client::new();

    // 1) Anthropic Messages streaming with cache read + cache creation
    let r_msg = client
        .post(format!("http://{addr}/v1/messages"))
        .header("x-api-key", "SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({
            "model": "strong",
            "max_tokens": 128,
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_msg.status(), 200);
    let _ = r_msg.text().await.unwrap();

    // 2) OpenAI Responses streaming with input_tokens_details.cached_tokens
    let r_resp = client
        .post(format!("http://{addr}/v1/responses"))
        .bearer_auth("SENTINEL_LOCAL_TOKEN_ABC")
        .json(&json!({
            "model": "strong",
            "stream": true,
            "input": "hi"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_resp.status(), 200);
    let _ = r_resp.text().await.unwrap();

    for _ in 0..40 {
        if controller.telemetry().recent().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let rows = controller.telemetry().recent();
    assert_eq!(rows.len(), 2);

    let msg_row = rows
        .iter()
        .find(|r| r.protocol == router_core::config::Protocol::Messages)
        .expect("messages telemetry");
    assert_eq!(msg_row.usage.input_tokens, Some(102_100));
    assert_eq!(msg_row.usage.cache_read_input_tokens, Some(100_000));
    assert_eq!(msg_row.usage.cache_creation_input_tokens, Some(2_000));
    assert_eq!(msg_row.usage.output_tokens, Some(500));
    assert_eq!(
        msg_row.cost_status,
        router_core::telemetry::CostStatus::Reconciled
    );
    // 100*3 + 100_000*0.30 + 2_000*3.75 + 500*15 = $0.0453
    assert!(
        (msg_row.actual_cost_usd.unwrap() - 0.0453).abs() < 1e-9,
        "msg actual_cost_usd={:?}",
        msg_row.actual_cost_usd
    );

    let resp_row = rows
        .iter()
        .find(|r| r.protocol == router_core::config::Protocol::Responses)
        .expect("responses telemetry");
    assert_eq!(resp_row.usage.input_tokens, Some(100_000));
    assert_eq!(resp_row.usage.cache_read_input_tokens, Some(80_000));
    assert_eq!(resp_row.usage.cache_creation_input_tokens, None);
    assert_eq!(resp_row.usage.output_tokens, Some(1_000));
    // 20_000*1.25 + 80_000*0.125 + 1_000*10 = $0.045
    assert!(
        (resp_row.actual_cost_usd.unwrap() - 0.045).abs() < 1e-9,
        "resp actual_cost_usd={:?}",
        resp_row.actual_cost_usd
    );

    let summary = controller.telemetry().summary();
    assert_eq!(summary.total_cache_read_tokens, 180_000);
    assert_eq!(summary.total_cache_creation_tokens, 2_000);

    let _ = controller.stop().await;
    up_task.abort();
}
