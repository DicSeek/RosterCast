//! Standalone local mock upstream for offline demo & manual client verification.
//! Run with: `cargo run --example mock_upstream`
//! Listens on `127.0.0.1:18787` (override via `MOCK_UPSTREAM_LISTEN`) and validates
//! `MOCK_UPSTREAM_KEY` (defaults to `mock-upstream-demo-key` for local demo).

use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use tokio::net::TcpListener;

#[derive(Clone)]
struct MockState {
    expected_key: String,
    seq: std::sync::Arc<AtomicU64>,
}

#[tokio::main]
async fn main() {
    let listen =
        std::env::var("MOCK_UPSTREAM_LISTEN").unwrap_or_else(|_| "127.0.0.1:18787".to_string());
    let expected_key =
        std::env::var("MOCK_UPSTREAM_KEY").unwrap_or_else(|_| "mock-upstream-demo-key".to_string());

    let state = MockState {
        expected_key,
        seq: std::sync::Arc::new(AtomicU64::new(1)),
    };

    let app = Router::new()
        .route("/v1/responses", post(mock_responses))
        .route("/v1/messages", post(mock_messages))
        .route("/v1/messages/count_tokens", post(mock_count_tokens))
        .with_state(state);

    let listener = TcpListener::bind(&listen)
        .await
        .expect("failed to bind mock upstream loopback address");
    println!("mock_upstream listening on http://{listen}/v1");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .expect("mock_upstream failed");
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
    let seq = state.seq.fetch_add(1, Ordering::Relaxed);
    let resp_id = format!("resp_mock_{seq}");
    let has_tools = payload
        .get("tools")
        .and_then(|v| v.as_array())
        .map(|a| !a.is_empty())
        .unwrap_or(false);
    let has_tool_output = payload
        .get("input")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter().any(|item| {
                item.get("type").and_then(|t| t.as_str()) == Some("function_call_output")
            })
        })
        .unwrap_or(false);

    let text_reply = if has_tool_output {
        format!("[mock:{model}] Completed tool round successfully.")
    } else {
        format!("[mock:{model}] Handled request via Responses API.")
    };

    if !stream {
        let output = if has_tools && !has_tool_output {
            let tool_name = payload["tools"][0]["name"]
                .as_str()
                .unwrap_or("read_status");
            json!([{
                "id": format!("fc_{seq}"),
                "type": "function_call",
                "call_id": format!("call_mock_{seq}"),
                "name": tool_name,
                "arguments": "{\"path\":\"README.md\"}"
            }])
        } else {
            json!([{
                "id": format!("msg_{seq}"),
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": text_reply }]
            }])
        };

        return Json(json!({
            "id": resp_id,
            "object": "response",
            "model": model,
            "status": "completed",
            "output": output,
            "usage": { "input_tokens": 120, "output_tokens": 32, "total_tokens": 152 }
        }))
        .into_response();
    }

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(16);
    tokio::spawn(async move {
        let mut events = vec![format!(
            "event: response.created\ndata: {}\n\n",
            json!({
                "type": "response.created",
                "response": { "id": resp_id, "object": "response", "model": model, "status": "in_progress" }
            })
        )];

        if has_tools && !has_tool_output {
            let call_id = format!("call_mock_{seq}");
            let item_id = format!("fc_{seq}");
            events.push(format!(
                "event: response.output_item.added\ndata: {}\n\n",
                json!({
                    "type": "response.output_item.added",
                    "output_index": 0,
                    "item": { "id": item_id, "type": "function_call", "call_id": call_id, "name": "read_status", "arguments": "" }
                })
            ));
            events.push(format!(
                "event: response.function_call_arguments.delta\ndata: {}\n\n",
                json!({ "type": "response.function_call_arguments.delta", "item_id": item_id, "output_index": 0, "delta": "{\"path\":\"README.md\"}" })
            ));
            events.push(format!(
                "event: response.output_item.done\ndata: {}\n\n",
                json!({
                    "type": "response.output_item.done",
                    "output_index": 0,
                    "item": { "id": item_id, "type": "function_call", "call_id": call_id, "name": "read_status", "arguments": "{\"path\":\"README.md\"}" }
                })
            ));
        } else {
            events.push(format!(
                "event: response.output_text.delta\ndata: {}\n\n",
                json!({ "type": "response.output_text.delta", "output_index": 0, "delta": text_reply })
            ));
        }

        events.push(format!(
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
        ));

        for ev in events {
            if tx.send(Ok(Bytes::from(ev))).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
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
    let seq = state.seq.fetch_add(1, Ordering::Relaxed);
    let msg_id = format!("msg_mock_{seq}");
    let has_tools = payload
        .get("tools")
        .and_then(|v| v.as_array())
        .map(|a| !a.is_empty())
        .unwrap_or(false);
    let has_tool_result = payload
        .get("messages")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter().any(|m| {
                m.get("content")
                    .and_then(|c| c.as_array())
                    .map(|blocks| {
                        blocks
                            .iter()
                            .any(|b| b.get("type").and_then(|t| t.as_str()) == Some("tool_result"))
                    })
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false);

    let reply_text = if has_tool_result {
        format!("[mock:{model}] Completed Messages tool_result round.")
    } else {
        format!("[mock:{model}] Handled request via Messages API.")
    };

    if !stream {
        let (content, stop_reason) = if has_tools && !has_tool_result {
            let tool_name = payload["tools"][0]["name"]
                .as_str()
                .unwrap_or("read_status");
            (
                json!([{
                    "type": "tool_use",
                    "id": format!("toolu_mock_{seq}"),
                    "name": tool_name,
                    "input": { "path": "README.md" }
                }]),
                "tool_use",
            )
        } else {
            (json!([{ "type": "text", "text": reply_text }]), "end_turn")
        };
        return Json(json!({
            "id": msg_id,
            "type": "message",
            "role": "assistant",
            "model": model,
            "content": content,
            "stop_reason": stop_reason,
            "usage": { "input_tokens": 110, "output_tokens": 28 }
        }))
        .into_response();
    }

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(16);
    tokio::spawn(async move {
        let mut events = vec![
            format!(
                "event: message_start\ndata: {}\n\n",
                json!({
                    "type": "message_start",
                    "message": {
                        "id": msg_id,
                        "type": "message",
                        "role": "assistant",
                        "model": model,
                        "content": [],
                        "usage": { "input_tokens": 110, "output_tokens": 1 }
                    }
                })
            ),
            "event: ping\ndata: {\"type\":\"ping\"}\n\n".to_string(),
        ];

        let stop_reason = if has_tools && !has_tool_result {
            let tool_id = format!("toolu_mock_{seq}");
            events.push(format!(
                "event: content_block_start\ndata: {}\n\n",
                json!({
                    "type": "content_block_start",
                    "index": 0,
                    "content_block": { "type": "tool_use", "id": tool_id, "name": "read_status", "input": {} }
                })
            ));
            events.push(format!(
                "event: content_block_delta\ndata: {}\n\n",
                json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "{\"path\":\"README.md\"}" } })
            ));
            events.push("event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n".to_string());
            "tool_use"
        } else {
            events.push(
                "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n"
                    .to_string(),
            );
            events.push(format!(
                "event: content_block_delta\ndata: {}\n\n",
                json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": reply_text } })
            ));
            events.push("event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n".to_string());
            "end_turn"
        };

        events.push(format!(
            "event: message_delta\ndata: {}\n\n",
            json!({
                "type": "message_delta",
                "delta": { "stop_reason": stop_reason, "stop_sequence": null },
                "usage": { "output_tokens": 28 }
            })
        ));
        events.push("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_string());

        for ev in events {
            if tx.send(Ok(Bytes::from(ev))).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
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
