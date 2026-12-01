//! Streaming half of the Chat Completions endpoint.
//!
//! Reads the upstream SSE stream, translates each event into chat chunks and
//! records telemetry when the stream ends. The translation itself lives in
//! `chat_response::ChatStreamTranslator`.

use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use tokio::sync::OwnedSemaphorePermit;

use crate::affinity::AffinityTarget;
use crate::api::chat_response::{ChatStreamTranslator, StreamWire};
use crate::api::common::build_cost_summary;
use crate::api::stream_end::{forward_sse, End};
use crate::api::AppState;
use crate::config::{ModelAlias, Protocol};
use crate::routing::{ResolvedCandidate, RoutePlan};
use crate::telemetry::{now_unix_ms, RequestTelemetry, TelemetryHub, UsageStats};

fn usage_stats(usage: (u64, u64)) -> UsageStats {
    // A zero count means the upstream reported nothing, not "used zero tokens".
    UsageStats {
        input_tokens: (usage.0 > 0).then_some(usage.0),
        output_tokens: (usage.1 > 0).then_some(usage.1),
    }
}

/// Starts the relay task and returns the streaming response to the client.
#[allow(clippy::too_many_arguments)]
pub fn spawn_chat_stream(
    state: Arc<AppState>,
    permit: OwnedSemaphorePermit,
    resp: reqwest::Response,
    upstream_proto: Protocol,
    requested_model: String,
    alias: ModelAlias,
    plan: RoutePlan,
    candidate: ResolvedCandidate,
    attempts: usize,
    request_id: String,
    started_at: Instant,
    affinity_target: AffinityTarget,
) -> Response {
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
        let (end, first_byte_at) = forward_sse(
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
        let end = if !end.forward_event() && end != End::ClientDisconnected {
            let message = end.error_code().unwrap_or_default();
            let mut result = end;
            for chunk in tr.finish_with_error(&message) {
                if tx.send(Ok(Bytes::from(chunk))).await.is_err() {
                    result = End::ClientDisconnected;
                    break;
                }
            }
            result
        } else {
            end
        };

        let usage = usage_stats(tr.usage());
        let (actual_cost_usd, cost_status) = build_cost_summary(&candidate, usage);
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
