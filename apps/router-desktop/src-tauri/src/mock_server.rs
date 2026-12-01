use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::{watch, Mutex};
use tokio::task::JoinHandle;

use router_core::config::{
    AuthMode, BasicRoutingConfig, Capabilities, Config, ModelConfig, Protocol, ProviderConfig,
    RouteMember, RoutingConfig, SecretSource, SecretString, ServerConfig,
};

pub const MOCK_LOCAL_TOKEN: &str = "demo-local-token";
pub const MOCK_UPSTREAM_KEY: &str = "mock-upstream-demo-key";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MockDemoStatus {
    pub active: bool,
    pub mock_upstream_addr: Option<String>,
    pub demo_token_hint: Option<String>,
}

#[derive(Clone)]
struct MockState {
    expected_key: String,
    seq: Arc<AtomicU64>,
}

struct RunningMock {
    addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
    join_handle: JoinHandle<()>,
}

#[derive(Default)]
pub struct MockServerManager {
    running: Mutex<Option<RunningMock>>,
}

impl MockServerManager {
    pub async fn status(&self) -> MockDemoStatus {
        let guard = self.running.lock().await;
        match guard.as_ref() {
            Some(r) if !r.join_handle.is_finished() => MockDemoStatus {
                active: true,
                mock_upstream_addr: Some(format!("http://{}/v1", r.addr)),
                demo_token_hint: Some(MOCK_LOCAL_TOKEN.to_string()),
            },
            _ => MockDemoStatus {
                active: false,
                mock_upstream_addr: None,
                demo_token_hint: None,
            },
        }
    }

    pub async fn ensure_started(&self) -> Result<SocketAddr, String> {
        let mut guard = self.running.lock().await;
        if let Some(r) = guard.as_ref() {
            if !r.join_handle.is_finished() {
                return Ok(r.addr);
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("启动模拟上游失败: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("读取模拟上游地址失败: {e}"))?;

        let state = MockState {
            expected_key: MOCK_UPSTREAM_KEY.to_string(),
            seq: Arc::new(AtomicU64::new(1)),
        };

        let app = Router::new()
            .route("/v1/models", get(mock_models))
            .route("/v1/responses", post(mock_responses))
            .route("/v1/messages", post(mock_messages))
            .route("/v1/messages/count_tokens", post(mock_count_tokens))
            .with_state(state);

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let join_handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    while !*shutdown_rx.borrow() {
                        if shutdown_rx.changed().await.is_err() {
                            break;
                        }
                    }
                })
                .await;
        });

        *guard = Some(RunningMock {
            addr,
            shutdown_tx,
            join_handle,
        });
        Ok(addr)
    }

    pub async fn stop(&self) {
        let mut guard = self.running.lock().await;
        if let Some(r) = guard.take() {
            let _ = r.shutdown_tx.send(true);
            let mut h = r.join_handle;
            if tokio::time::timeout(Duration::from_secs(2), &mut h)
                .await
                .is_err()
            {
                h.abort();
            }
        }
    }
}

pub fn build_mock_config(listen: String, mock_addr: SocketAddr) -> Config {
    let base_url = format!("http://{mock_addr}/v1");
    Config {
        server: ServerConfig {
            listen,
            token_env: "ROUTER_LOCAL_TOKEN".to_string(),
            token_source: SecretSource::EnvOrKeyring,
            responses: true,
            messages: true,
            ..ServerConfig::default()
        },
        providers: vec![
            ProviderConfig {
                name: "mock-responses".to_string(),
                base_url: base_url.clone(),
                protocol: Protocol::Responses,
                api_key_env: "MOCK_UPSTREAM_KEY".to_string(),
                secret_source: SecretSource::EnvOrKeyring,
                auth_mode: Some(AuthMode::Bearer),
                allow_insecure_loopback: true,
                default_anthropic_version: None,
                user_agent: None,
            },
            ProviderConfig {
                name: "mock-messages".to_string(),
                base_url,
                protocol: Protocol::Messages,
                api_key_env: "MOCK_UPSTREAM_KEY".to_string(),
                secret_source: SecretSource::EnvOrKeyring,
                auth_mode: Some(AuthMode::XApiKey),
                allow_insecure_loopback: true,
                default_anthropic_version: Some("2023-06-01".to_string()),
                user_agent: None,
            },
        ],
        models: vec![
            ModelConfig {
                provider: "mock-responses".to_string(),
                id: "mock-resp-flash".to_string(),
                tier: None,
                context_window: 128_000,
                max_output_tokens: 8_192,
                capabilities: Capabilities {
                    text: true,
                    function_tools: true,
                    images: false,
                    structured_output: true,
                    upstream_state: true,
                },
                input_price_per_million_usd: Some(0.15),
                output_price_per_million_usd: Some(0.60),
            },
            ModelConfig {
                provider: "mock-responses".to_string(),
                id: "mock-resp-flagship".to_string(),
                tier: None,
                context_window: 256_000,
                max_output_tokens: 16_384,
                capabilities: Capabilities {
                    text: true,
                    function_tools: true,
                    images: true,
                    structured_output: true,
                    upstream_state: true,
                },
                input_price_per_million_usd: Some(2.50),
                output_price_per_million_usd: Some(10.00),
            },
            ModelConfig {
                provider: "mock-messages".to_string(),
                id: "mock-msg-flash".to_string(),
                tier: None,
                context_window: 128_000,
                max_output_tokens: 8_192,
                capabilities: Capabilities {
                    text: true,
                    function_tools: true,
                    images: false,
                    structured_output: true,
                    upstream_state: true,
                },
                input_price_per_million_usd: Some(0.25),
                output_price_per_million_usd: Some(1.25),
            },
            ModelConfig {
                provider: "mock-messages".to_string(),
                id: "mock-msg-flagship".to_string(),
                tier: None,
                context_window: 200_000,
                max_output_tokens: 16_384,
                capabilities: Capabilities {
                    text: true,
                    function_tools: true,
                    images: true,
                    structured_output: true,
                    upstream_state: true,
                },
                input_price_per_million_usd: Some(3.00),
                output_price_per_million_usd: Some(15.00),
            },
        ],
        route_groups: Vec::new(),
        routing: RoutingConfig {
            basic_routing: Some(BasicRoutingConfig {
                flash: vec![
                    RouteMember {
                        provider: "mock-responses".into(),
                        id: "mock-resp-flash".into(),
                    },
                    RouteMember {
                        provider: "mock-messages".into(),
                        id: "mock-msg-flash".into(),
                    },
                ],
                flagship: vec![
                    RouteMember {
                        provider: "mock-responses".into(),
                        id: "mock-resp-flagship".into(),
                    },
                    RouteMember {
                        provider: "mock-messages".into(),
                        id: "mock-msg-flagship".into(),
                    },
                ],
            }),
            ..RoutingConfig::default()
        },
    }
}

pub fn build_mock_secrets() -> HashMap<String, SecretString> {
    let mut map = HashMap::new();
    map.insert(
        "ROUTER_LOCAL_TOKEN".to_string(),
        SecretString::new(MOCK_LOCAL_TOKEN),
    );
    map.insert(
        "MOCK_UPSTREAM_KEY".to_string(),
        SecretString::new(MOCK_UPSTREAM_KEY),
    );
    map
}

fn check_auth(headers: &HeaderMap, expected: &str) -> bool {
    let bearer_ok = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(|t| t == expected)
        .unwrap_or(false);
    let x_api_ok = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(|t| t == expected)
        .unwrap_or(false);
    bearer_ok || x_api_ok
}

async fn mock_models(State(state): State<MockState>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.expected_key) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": { "message": "invalid mock upstream key" } })),
        )
            .into_response();
    }
    Json(json!({
        "object": "list",
        "data": [
            { "id": "mock-resp-flash", "owned_by": "mock-responses" },
            { "id": "mock-resp-flagship", "owned_by": "mock-responses" },
            { "id": "mock-msg-flash", "display_name": "Mock Messages Flash", "owned_by": "mock-messages" },
            { "id": "mock-msg-flagship", "display_name": "Mock Messages Flagship", "owned_by": "mock-messages" }
        ]
    }))
    .into_response()
}

async fn mock_responses(
    State(state): State<MockState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !check_auth(&headers, &state.expected_key) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "invalid upstream api key", "type": "authentication_error"}})),
        )
            .into_response();
    }

    let payload: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(
                    json!({"error": {"message": "invalid JSON", "type": "invalid_request_error"}}),
                ),
            )
                .into_response();
        }
    };

    let model = payload
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("mock-resp-flash")
        .to_string();
    let stream = payload
        .get("stream")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if let Some(response) = mock_ai_draft(&payload, Protocol::Responses).await {
        return response;
    }
    let seq = state.seq.fetch_add(1, Ordering::Relaxed);
    let resp_id = format!("resp_mock_{seq}");
    let text_reply = format!("[mock:{model}] Handled request via Responses API.");

    if !stream {
        return Json(json!({
            "id": resp_id,
            "object": "response",
            "model": model,
            "status": "completed",
            "output": [{
                "id": format!("msg_{seq}"),
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": text_reply }]
            }],
            "usage": { "input_tokens": 120, "output_tokens": 32, "total_tokens": 152 }
        }))
        .into_response();
    }

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(8);
    tokio::spawn(async move {
        let events = [
            format!(
                "event: response.created\ndata: {}\n\n",
                json!({
                    "type": "response.created",
                    "response": { "id": resp_id, "object": "response", "model": model, "status": "in_progress" }
                })
            ),
            format!(
                "event: response.output_text.delta\ndata: {}\n\n",
                json!({ "type": "response.output_text.delta", "output_index": 0, "delta": text_reply })
            ),
            format!(
                "event: response.completed\ndata: {}\n\n",
                json!({
                    "type": "response.completed",
                    "response": {
                        "id": resp_id,
                        "object": "response",
                        "model": model,
                        "status": "completed",
                        "usage": { "input_tokens": 120, "output_tokens": 32, "total_tokens": 152 }
                    }
                })
            ),
        ];
        for ev in events {
            if tx.send(Ok(Bytes::from(ev))).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(12)).await;
        }
    });

    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    let mut resp = Response::new(axum::body::Body::from_stream(stream));
    resp.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    resp
}

async fn mock_messages(
    State(state): State<MockState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !check_auth(&headers, &state.expected_key) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"type": "error", "error": {"type": "authentication_error", "message": "invalid upstream api key"}})),
        )
            .into_response();
    }

    let payload: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"type": "error", "error": {"type": "invalid_request_error", "message": "invalid JSON"}})),
            )
                .into_response();
        }
    };

    let model = payload
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("mock-msg-flash")
        .to_string();
    let stream = payload
        .get("stream")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if let Some(response) = mock_ai_draft(&payload, Protocol::Messages).await {
        return response;
    }
    let seq = state.seq.fetch_add(1, Ordering::Relaxed);
    let msg_id = format!("msg_mock_{seq}");
    let reply_text = format!("[mock:{model}] Handled request via Messages API.");

    if !stream {
        return Json(json!({
            "id": msg_id,
            "type": "message",
            "role": "assistant",
            "model": model,
            "content": [{ "type": "text", "text": reply_text }],
            "stop_reason": "end_turn",
            "usage": { "input_tokens": 110, "output_tokens": 28 }
        }))
        .into_response();
    }

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(8);
    tokio::spawn(async move {
        let events = [
            format!(
                "event: message_start\ndata: {}\n\n",
                json!({
                    "type": "message_start",
                    "message": { "id": msg_id, "type": "message", "role": "assistant", "model": model, "content": [], "usage": { "input_tokens": 110, "output_tokens": 1 } }
                })
            ),
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n".to_string(),
            format!(
                "event: content_block_delta\ndata: {}\n\n",
                json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": reply_text } })
            ),
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n".to_string(),
            format!(
                "event: message_delta\ndata: {}\n\n",
                json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 28 } })
            ),
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_string(),
        ];
        for ev in events {
            if tx.send(Ok(Bytes::from(ev))).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });

    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    let mut resp = Response::new(axum::body::Body::from_stream(stream));
    resp.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    resp
}

/// Fixed draft responses behind the existing loopback-only mock upstream.
/// They are not used by the deterministic runtime selector.
async fn mock_ai_draft(payload: &Value, protocol: Protocol) -> Option<Response> {
    let prompt = match protocol {
        Protocol::Responses => payload["input"].as_str()?,
        Protocol::Messages => payload["messages"][0]["content"].as_str()?,
    };
    if !prompt.starts_with("只生成 JSON 草案。输入数据：\n") {
        return None;
    }
    let input: Value = serde_json::from_str(prompt.lines().nth(1)?).ok()?;
    let members = input["members"].as_array()?;
    if members.len() < 2 {
        return None;
    }
    let member =
        |index: usize| json!({"provider":members[index]["provider"],"id":members[index]["id"]});
    let model = payload["model"].as_str().unwrap_or("");
    if model.ends_with("4xx") || model.ends_with("5xx") {
        let status = if model.ends_with("4xx") {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::INTERNAL_SERVER_ERROR
        };
        return Some(
            (
                status,
                Json(json!({"error":{"message":input["description"]}})),
            )
                .into_response(),
        );
    }
    if model.ends_with("timeout") {
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let target = if input["description"]
        .as_str()
        .unwrap_or("")
        .contains("改给 B")
    {
        member(1)
    } else {
        member(0)
    };
    let mut draft = json!({
        "rules":[{"id":"translation","name":"翻译任务","match_mode":"any",
            "conditions":[{"type":"keywords","keywords":["翻译","translate"]}],"target":target}],
        "default_member":member(0),"on_no_match":"default",
        "member_responsibilities":members.iter().enumerate().map(|(i, _)| json!({
            "member":member(i),"responsibility":if i == 0 {"处理常规任务"} else {"处理复杂任务"}
        })).collect::<Vec<_>>()
    });
    if model.ends_with("fabricated") {
        draft["rules"]
            .as_array_mut()?
            .push(json!({"id":"fabricated","name":"编造规则",
            "match_mode":"any","conditions":[{"type":"has_images"}],
            "target":{"provider":"invented-provider","id":"invented-model"}}));
        draft["member_responsibilities"].as_array_mut()?.push(json!({
            "member":{"provider":"invented-provider","id":"invented-model"},"responsibility":"编造职责"}));
    }
    if input["strategy"] == "hybrid_v1" {
        let role = |id: &str, index: usize, template: &str, positive: &str, negative: &str| {
            json!({
                "id":id, "name":id,"target":member(index),"evidence":{"builtin_template":template},
                "positive_examples":[positive],"negative_examples":[negative]
            })
        };
        draft = json!({
            "hard_rules":[], "roles":[
                role("engineering",0,"engineering_analysis","写数据库迁移脚本","写关于数据库的诗"),
                role("writing",1,"writing_translation","写关于数据库的诗","写数据库迁移脚本")
            ],
            "default_member":member(0),"on_no_match":"reject",
            "warnings":["MOCK_WARNING_PRESERVED"]
        });
        if model.ends_with("fabricated") {
            draft["hard_rules"] = json!([{"id":"invented","name":"invented","match_mode":"any",
                "conditions":[{"type":"has_images"}],"target":{"provider":"invented","id":"invented"}}]);
            let mut invented = draft["roles"][0].clone();
            invented["id"] = json!("invented");
            invented["target"] = json!({"provider":"invented","id":"invented"});
            draft["roles"].as_array_mut()?.push(invented);
            let fabricated = json!({"provider":"invented","id":"invented"});
            draft["default_member"] = fabricated.clone();
        }
        if model.ends_with("fabricated-fallback") {
            let fabricated = json!({"provider":"invented","id":"invented"});
            draft["default_fallbacks"] = json!([fabricated.clone(), member(1)]);
            draft["roles"][0]["fallback_members"] = json!([fabricated, member(1)]);
        }
        if model.ends_with("weak") {
            draft["roles"][0]["evidence"] = json!({});
            draft["roles"][0]["description"] = json!("判断特殊审美取向");
        }
        for (suffix, word) in [
            ("broad-write", "写"),
            ("broad-analysis", "分析"),
            ("broad-fast", "快速"),
        ] {
            if model.ends_with(suffix) {
                draft["hard_rules"] = json!([{"id":"broad","name":"broad","match_mode":"any",
                    "conditions":[{"type":"keywords","keywords":[word]}],"target":member(0)}]);
            }
        }
        if model.ends_with("difficulty") {
            draft["hard_rules"] = json!(["simple","complex"].into_iter().map(|level| json!({
                "id":level,"name":level,"match_mode":"any","conditions":[{"type":"difficulty","difficulty":level}],
                "target":member(0)
            })).collect::<Vec<_>>());
        }
        if model.ends_with("private-shape") {
            draft["roles"][0]["id"] = input["description"].clone();
            draft["roles"][0]["evidence"] = json!({"deliverables":["x".repeat(257)]});
        }
        if model.ends_with("private-json") {
            draft[input["description"].as_str()?] = json!("private");
        }
    }
    let text = if model.ends_with("non-json") {
        "not JSON".into()
    } else {
        draft.to_string()
    };
    Some(
        Json(match protocol {
            Protocol::Responses => json!({"id":"mock-ai-draft","status":"completed",
            "output":[{"type":"message","content":[{"type":"output_text","text":text}]}]}),
            Protocol::Messages => {
                json!({"id":"mock-ai-draft","type":"message","stop_reason":"end_turn",
            "content":[{"type":"text","text":text}]})
            }
        })
        .into_response(),
    )
}

async fn mock_count_tokens(
    State(state): State<MockState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !check_auth(&headers, &state.expected_key) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"type": "error", "error": {"type": "authentication_error", "message": "invalid upstream api key"}})),
        )
            .into_response();
    }
    let approx = (body.len() / 4).max(1);
    Json(json!({ "input_tokens": approx })).into_response()
}
