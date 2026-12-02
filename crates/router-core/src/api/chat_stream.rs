//! Streaming half of the Chat Completions endpoint.
//!
//! Reads the upstream SSE stream, translates each event into chat chunks and
//! records telemetry when the stream ends. The translation itself lives in
//! `chat_response::ChatStreamTranslator`.

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;

use crate::api::chat_response::{ChatStreamTranslator, StreamWire};
use crate::api::common::resolve_stream_usage_and_cost;
use crate::api::stream_end::{forward_sse, End};
use crate::config::Protocol;
use crate::telemetry::{now_unix_ms, RequestTelemetry, TelemetryHub};

/// Starts the relay task and returns the streaming response to the client.
pub fn spawn_chat_stream(
    ctx: crate::api::common::StreamRelayContext,
    upstream_proto: Protocol,
) -> Response {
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
    let wire = match upstream_proto {
        Protocol::Responses => StreamWire::Responses,
        Protocol::Messages => StreamWire::Messages,
    };
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    let mut tr =
        ChatStreamTranslator::new(wire, &format!("chatcmpl-{request_id}"), &requested_model);

    // The task below owns the plan and request id; keep what the response
    // headers need before they are moved into it.
    let header_reason = HeaderValue::from_str(&plan.reason_code).ok();
    let header_request_id = HeaderValue::from_str(&request_id).ok();
    let header_tier = HeaderValue::from_str(&plan.target_tier.to_string()).ok();

    tokio::spawn(async move {
        let _permit = permit;
        let outcome = forward_sse(
            resp,
            upstream_proto,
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
                state.affinity.record(
                    crate::affinity::AffinityKey::ToolCallId(id.into()),
                    affinity_target.clone(),
                )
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

        let raw_usage = tr.usage_stats();
        let (usage, actual_cost_usd, cost_status) = resolve_stream_usage_and_cost(
            &candidate,
            upstream_proto,
            raw_usage,
            end.allows_usage_estimate(),
            estimated_input_tokens,
            unestimable_input,
            outcome.output_bytes,
        );
        let baseline_flagship_cost_usd =
            TelemetryHub::compute_flagship_baseline_cost(&state.config, upstream_proto, usage);
        state.telemetry.record(RequestTelemetry {
            audit: plan.audit.clone(),
            request_id,
            timestamp_ms: now_unix_ms(),
            protocol: upstream_proto,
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
