use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use futures_util::StreamExt;
use serde_json::Value;
use tokio::sync::OwnedSemaphorePermit;

use crate::api::errors::GatewayError;
use crate::api::stream_end::{forward_sse, stream_error, End};
use crate::api::AppState;
use crate::config::Protocol;
use crate::routing::{ResolvedCandidate, RoutePlan};
use crate::telemetry::{
    compute_cost_usd, now_unix_ms, CostStatus, RequestTelemetry, TelemetryHub, UsageStats,
};
use crate::upstream::client::UpstreamCallError;
use crate::upstream::sse::SseFrame;

pub const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
pub const MAX_JSON_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// Runtime-only wrapper. Offline/synchronous selection remains free of IO.
/// Keep classification inside the request's existing concurrency permit.
pub async fn select_runtime_route(
    state: &AppState,
    req: &crate::routing::RouteRequest,
    requested_model: &str,
    inbound: crate::routing::PreviewInbound,
) -> Result<(RoutePlan, Protocol), crate::routing::RouteError> {
    use crate::routing::selector;
    use crate::routing::PreviewInbound;
    let mode = *state.mode_override.read().expect("mode lock poisoned");
    let protocols: &[_] = match inbound {
        PreviewInbound::Responses => &[Protocol::Responses],
        PreviewInbound::Chat if req.required_capabilities.structured_output => {
            &[Protocol::Responses]
        }
        PreviewInbound::Chat => &[Protocol::Responses, Protocol::Messages],
        PreviewInbound::Messages if req.required_capabilities.upstream_state => {
            &[Protocol::Messages]
        }
        PreviewInbound::Messages => &[Protocol::Messages, Protocol::Responses],
    };
    // Snapshot the control once before any await. Original state bindings win,
    // even if the newly selected group was removed/disabled or excludes them.
    let target = state
        .auto_route_target
        .read()
        .expect("auto target lock poisoned")
        .clone();
    let normalized_model = crate::config::normalize_gateway_model_alias(requested_model);
    let requested_model = if normalized_model.as_ref() == "auto" {
        if let Some(pinned) =
            selector::select_auto_continuation(&state.config, &state.affinity, req, protocols)?
        {
            return Ok(pinned);
        }
        if target != "auto"
            && !state
                .config
                .route_group_for_model(&target)
                .is_some_and(|g| g.enabled)
        {
            return Err(crate::routing::RouteError::new(
                crate::routing::RouteErrorKind::NoQualifiedCandidate,
                format!("全局 auto 目标 '{target}' 已删除或禁用，请在总览重新选择路由目标"),
            ));
        }
        target.as_str()
    } else {
        normalized_model.as_ref()
    };
    if let Some(group) = state.config.route_group_for_model(requested_model) {
        use crate::routing::classifier::hybrid::{classify_hybrid, ClassifierGate, RemoteOutcome};
        use crate::routing::hybrid::{HybridLocalOutcome, HybridUndecidedReason};
        use crate::routing::selector::groups::hybrid::{
            finish_hybrid, finish_hybrid_semantic, hybrid_gate, prepare_hybrid,
        };
        let prepared = prepare_hybrid(&state.config, &state.affinity, req, group, protocols);
        // L2a (user feedback semantic memory) & L2b (optional role prototype similarity)
        // run only when L1 abstained without a hard ambiguity/conflict guard.
        if let HybridLocalOutcome::Undecided { reason, meta, .. } = &prepared.local {
            if !meta.skip_remote_classifier
                && *reason != HybridUndecidedReason::ConflictingDeliverables
            {
                let eligible_members: Vec<_> =
                    prepared.eligible.iter().map(|(m, _)| m.clone()).collect();
                if let Some(hit) = state.telemetry.semantic().resolve_hybrid_semantic(
                    group,
                    &req.difficulty.latest_user_text,
                    &eligible_members,
                    &state.config.routing.semantic_routing,
                ) {
                    return finish_hybrid_semantic(
                        &state.config,
                        group,
                        protocols,
                        &prepared,
                        &hit,
                    );
                }
            }
        }
        let remote = match hybrid_gate(&state.config, group, &prepared) {
            ClassifierGate::Skipped(reason) => RemoteOutcome::skipped(reason),
            ClassifierGate::Ready(request) => {
                classify_hybrid(
                    &state.config,
                    &state.secrets,
                    &state.upstream,
                    group,
                    request,
                )
                .await
            }
        };
        return finish_hybrid(&state.config, group, protocols, &prepared, remote);
    }
    // Keep TelemetryHub's bandit reward weights synced with the live config and
    // run implicit quality-signal detection on incoming requests.
    state
        .telemetry
        .set_bandit_config(state.config.routing.bandit.clone());
    if state.config.routing.bandit.mode != crate::routing::bandit::BanditMode::Off {
        let emb = state
            .telemetry
            .semantic()
            .embed(&req.difficulty.latest_user_text);
        let _ = state.telemetry.bandit().observe_incoming_request(req, emb);
    }
    let health = Some(state.telemetry.health().as_ref());
    let bandit = Some(state.telemetry.bandit().as_ref());
    match inbound {
        PreviewInbound::Responses => selector::select_route_plan_for_model_with_runtime(
            &state.config,
            &state.affinity,
            req,
            mode,
            requested_model,
            health,
            bandit,
        )
        .map(|plan| (plan, Protocol::Responses)),
        PreviewInbound::Chat => selector::select_chat_route_for_model_with_runtime(
            &state.config,
            &state.affinity,
            req,
            mode,
            requested_model,
            health,
            bandit,
        ),
        PreviewInbound::Messages => selector::select_messages_route_for_model_with_runtime(
            &state.config,
            &state.affinity,
            req,
            mode,
            requested_model,
            health,
            bandit,
        ),
    }
}

pub async fn read_bounded_request_body(
    body: Body,
    max_bytes: usize,
    timeout: std::time::Duration,
    protocol: Protocol,
) -> Result<Bytes, GatewayError> {
    let read_fut = async {
        let mut stream = body.into_data_stream();
        let mut buf = Vec::new();
        while let Some(item) = stream.next().await {
            let chunk = item.map_err(|_| {
                GatewayError::new(
                    protocol,
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "failed to read request body",
                )
            })?;
            if buf.len().saturating_add(chunk.len()) > max_bytes {
                return Err(GatewayError::new(
                    protocol,
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "request_too_large",
                    format!("request body exceeded max_body_bytes ({max_bytes} bytes)"),
                ));
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(Bytes::from(buf))
    };

    tokio::time::timeout(timeout, read_fut).await.map_err(|_| {
        GatewayError::new(
            protocol,
            StatusCode::REQUEST_TIMEOUT,
            "request_body_timeout",
            "timed out while reading the request body",
        )
    })?
}

pub fn attach_router_headers(
    resp: &mut Response,
    request_id: &str,
    reason_code: &str,
    tier: crate::config::Tier,
) {
    if let Ok(val) = HeaderValue::from_str(request_id) {
        resp.headers_mut().insert("x-router-request-id", val);
    }
    if let Ok(val) = HeaderValue::from_str(reason_code) {
        resp.headers_mut().insert("x-router-reason", val);
    }
    if let Ok(val) = HeaderValue::from_str(&tier.to_string()) {
        resp.headers_mut().insert("x-router-tier", val);
    }
}

/// Conservative token estimator: ~3 UTF-8 bytes per token plus structured overhead.
/// Counting bytes (not chars) keeps CJK text at ~1 token per character instead of
/// under-estimating it threefold, and is O(1) per string instead of a full decode.
/// Returns `(tokens, unestimable_for_budget)`.
pub fn estimate_json_tokens(val: &Value) -> (u64, bool) {
    let mut bytes: u64 = 0;
    let mut images: u64 = 0;
    let mut unestimable = false;
    walk_for_estimate(val, &mut bytes, &mut images, &mut unestimable);
    let text_tokens = bytes.div_ceil(3);
    let image_tokens = images.saturating_mul(1024);
    (text_tokens.saturating_add(image_tokens).max(1), unestimable)
}

fn walk_for_estimate(val: &Value, bytes: &mut u64, images: &mut u64, unestimable: &mut bool) {
    match val {
        Value::Null => *bytes += 4,
        Value::Bool(b) => *bytes += if *b { 4 } else { 5 },
        Value::Number(n) => *bytes += n.to_string().len() as u64,
        Value::String(s) => {
            if s.starts_with("data:image/") && s.contains(";base64,") {
                *images += 1;
            } else {
                *bytes += s.len() as u64;
            }
        }
        Value::Array(arr) => {
            for item in arr {
                walk_for_estimate(item, bytes, images, unestimable);
            }
        }
        Value::Object(map) => {
            let block_type = map.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if matches!(block_type, "image" | "input_image" | "image_url") {
                *images += 1;
                return;
            }
            if matches!(
                block_type,
                "input_audio" | "audio" | "video" | "document" | "input_file"
            ) {
                // Non-text binary/media payload whose token count cannot be reliably estimated locally.
                *unestimable = true;
                return;
            }
            for (k, v) in map {
                *bytes += k.len() as u64;
                if k == "encrypted_content" && v.is_string() {
                    *bytes += 1024;
                    continue;
                }
                walk_for_estimate(v, bytes, images, unestimable);
            }
        }
    }
}

pub fn build_cost_summary(
    candidate: &ResolvedCandidate,
    usage: UsageStats,
) -> (Option<f64>, CostStatus) {
    match (
        candidate.input_price_per_million_usd,
        candidate.output_price_per_million_usd,
    ) {
        (Some(in_p), Some(out_p)) => {
            if let (Some(u_in), Some(u_out)) = (usage.input_tokens, usage.output_tokens) {
                (
                    Some(compute_cost_usd(u_in, u_out, in_p, out_p)),
                    CostStatus::Reconciled,
                )
            } else {
                (None, CostStatus::UnknownUsage)
            }
        }
        _ => {
            if usage.is_complete() {
                (None, CostStatus::NoPricing)
            } else {
                (None, CostStatus::UnknownUsage)
            }
        }
    }
}

/// Maps a non-2xx upstream status onto a gateway error.
///
/// `retry_after` is the upstream response's `Retry-After` header, verbatim, and is
/// only forwarded on the 429 branch: that is the one case where the client can act
/// correctly on advice the proxy would otherwise erase. Callers running a body
/// timeout get an empty map (`unwrap_or_default()`), which naturally yields `None`.
pub fn sanitize_upstream_status_error(
    protocol: Protocol,
    status: StatusCode,
    raw_body: &[u8],
    retry_after: Option<HeaderValue>,
) -> GatewayError {
    let lower = String::from_utf8_lossy(raw_body).to_ascii_lowercase();
    if lower.contains("context_length_exceeded")
        || lower.contains("maximum context length")
        || lower.contains("prompt is too long")
        || lower.contains("too many tokens")
        || lower.contains("context window")
    {
        let msg = match protocol {
            Protocol::Responses => {
                "upstream rejected request: context_length_exceeded (context length limit exceeded)"
            }
            Protocol::Messages => {
                "upstream rejected request: prompt is too long (context length limit exceeded)"
            }
        };
        return GatewayError::new(
            protocol,
            StatusCode::BAD_REQUEST,
            "upstream_context_length",
            msg,
        );
    }

    if status == StatusCode::TOO_MANY_REQUESTS {
        return GatewayError::new(
            protocol,
            StatusCode::TOO_MANY_REQUESTS,
            "upstream_rate_limited",
            "upstream provider rate limited the request",
        )
        .with_retry_after(retry_after);
    }

    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return GatewayError::new(
            protocol,
            StatusCode::BAD_GATEWAY,
            "upstream_auth_failed",
            "upstream provider rejected configured gateway credentials",
        );
    }

    if status.is_client_error() {
        return GatewayError::new(
            protocol,
            StatusCode::BAD_REQUEST,
            "upstream_bad_request",
            format!("upstream rejected request with status {}", status.as_u16()),
        );
    }

    GatewayError::new(
        protocol,
        StatusCode::BAD_GATEWAY,
        "upstream_unavailable",
        format!("upstream returned error status {}", status.as_u16()),
    )
}

/// Extracts a human-readable error message from an upstream JSON payload that
/// signals failure while still using HTTP 200.
pub fn embedded_upstream_error(root: &Value) -> Option<String> {
    root.get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            root.get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

/// Rejects a 200-status upstream payload that actually reports a failure.
///
/// Some providers answer `HTTP 200` with `{"status":"failed"}` (Responses) or an
/// Anthropic error envelope, or omit the payload array entirely. Passing that
/// through unconverted makes the client see an empty successful reply, so every
/// non-streaming success path validates it first.
pub fn validate_upstream_json(root: &Value, wire: Protocol) -> Result<(), String> {
    if let Some(message) = embedded_upstream_error(root) {
        return Err(format!("upstream returned an error payload: {message}"));
    }
    match wire {
        Protocol::Responses => {
            if root.get("status").and_then(Value::as_str) == Some("failed") {
                return Err("upstream response status is failed".into());
            }
            if root.get("output").and_then(Value::as_array).is_none() {
                return Err("Responses reply is missing an output array".into());
            }
        }
        Protocol::Messages => {
            if root.get("type").and_then(Value::as_str) == Some("error") {
                return Err("upstream returned a Messages error payload".into());
            }
            if root.get("content").and_then(Value::as_array).is_none() {
                return Err("Messages reply is missing a content array".into());
            }
        }
    }
    Ok(())
}

pub fn map_call_error(protocol: Protocol, err: UpstreamCallError) -> GatewayError {
    match err {
        UpstreamCallError::ConnectUnaccepted(_) => GatewayError::new(
            protocol,
            StatusCode::BAD_GATEWAY,
            "upstream_unavailable",
            "unable to connect to upstream provider",
        ),
        UpstreamCallError::Timeout(msg) => GatewayError::new(
            protocol,
            StatusCode::GATEWAY_TIMEOUT,
            "upstream_timeout",
            msg,
        ),
        UpstreamCallError::RedirectBlocked => GatewayError::new(
            protocol,
            StatusCode::BAD_GATEWAY,
            "upstream_redirect_blocked",
            "upstream attempted a disallowed HTTP redirect",
        ),
        UpstreamCallError::Transport(msg) => GatewayError::new(
            protocol,
            StatusCode::BAD_GATEWAY,
            "upstream_unavailable",
            msg,
        ),
    }
}

/// Applies a per-model reasoning effort override when configured (`None` keeps
/// the client-supplied reasoning parameters untouched).
pub fn apply_reasoning_effort(
    map: &mut serde_json::Map<String, Value>,
    upstream_protocol: Protocol,
    effort: Option<crate::config::ReasoningEffort>,
) {
    let Some(effort) = effort else {
        return;
    };
    match upstream_protocol {
        Protocol::Responses => {
            let entry = map
                .entry("reasoning".to_string())
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
            if !entry.is_object() {
                *entry = Value::Object(serde_json::Map::new());
            }
            if let Some(obj) = entry.as_object_mut() {
                obj.insert("effort".to_string(), Value::String(effort.as_str().into()));
            }
        }
        Protocol::Messages => {
            if effort == crate::config::ReasoningEffort::None {
                map.remove("thinking");
                if let Some(Value::Object(cfg)) = map.get_mut("output_config") {
                    cfg.remove("effort");
                    if cfg.is_empty() {
                        map.remove("output_config");
                    }
                }
            } else {
                let entry = map
                    .entry("output_config".to_string())
                    .or_insert_with(|| Value::Object(serde_json::Map::new()));
                if !entry.is_object() {
                    *entry = Value::Object(serde_json::Map::new());
                }
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert("effort".to_string(), Value::String(effort.as_str().into()));
                }
            }
        }
    }
}

#[allow(clippy::result_large_err)]
pub async fn dispatch_with_retry<F>(
    state: &Arc<AppState>,
    protocol: Protocol,
    plan: &mut RoutePlan,
    endpoint_suffix: &str,
    query: Option<&str>,
    extra_headers: &HeaderMap,
    mut build_body: F,
) -> Result<
    (reqwest::Response, ResolvedCandidate, usize),
    (GatewayError, Option<ResolvedCandidate>, usize),
>
where
    F: FnMut(&ResolvedCandidate) -> Result<Vec<u8>, GatewayError>,
{
    let mut candidates = Vec::with_capacity(1 + plan.fallbacks.len());
    candidates.push(plan.primary.clone());
    candidates.extend(plan.fallbacks.clone());

    let mut attempts = 0usize;
    let total = candidates.len();

    for (idx, cand) in candidates.into_iter().enumerate() {
        attempts += 1;
        let provider = match state.config.provider_by_name(&cand.provider) {
            Some(p) => p,
            None => {
                return Err((
                    GatewayError::new(
                        protocol,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "internal_config_error",
                        "selected provider missing from configuration",
                    ),
                    Some(cand),
                    attempts,
                ));
            }
        };

        if idx > 0 && plan.reason_code.starts_with("group:") {
            plan.audit.used_fallback = Some(true);
            if plan.reason_code.split(':').count() == 3 {
                plan.reason_code.push_str(":fallback");
            }
            plan.target_tier = cand.tier;
        }
        let body_bytes = match build_body(&cand) {
            Ok(b) => b,
            Err(e) => return Err((e, Some(cand), attempts)),
        };

        match state
            .upstream
            .post_json(
                provider,
                &state.secrets,
                endpoint_suffix,
                query,
                extra_headers,
                body_bytes,
            )
            .await
        {
            Ok(resp) => return Ok((resp, cand, attempts)),
            Err(UpstreamCallError::ConnectUnaccepted(_)) if idx + 1 < total => {
                // Proven unaccepted connection error with an authorized fallback candidate remaining.
                state
                    .telemetry
                    .health()
                    .record_connect_failure(&cand.provider, &cand.model_id);
                continue;
            }
            Err(err) => {
                return Err((map_call_error(protocol, err), Some(cand), attempts));
            }
        }
    }

    Err((
        GatewayError::new(
            protocol,
            StatusCode::BAD_GATEWAY,
            "upstream_unavailable",
            "all candidate upstream attempts failed",
        ),
        None,
        attempts,
    ))
}

pub async fn read_bounded_bytes(
    resp: reqwest::Response,
    max_bytes: usize,
    timeout: std::time::Duration,
    protocol: Protocol,
) -> Result<Vec<u8>, GatewayError> {
    let mut stream = resp.bytes_stream();
    let mut buf = Vec::new();

    let read_fut = async {
        while let Some(item) = stream.next().await {
            let chunk = item.map_err(|_| {
                GatewayError::new(
                    protocol,
                    StatusCode::BAD_GATEWAY,
                    "upstream_stream_error",
                    "error reading upstream response body",
                )
            })?;
            if buf.len().saturating_add(chunk.len()) > max_bytes {
                return Err(GatewayError::new(
                    protocol,
                    StatusCode::BAD_GATEWAY,
                    "upstream_response_too_large",
                    "upstream response body exceeded maximum size limit",
                ));
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(buf)
    };

    tokio::time::timeout(timeout, read_fut).await.map_err(|_| {
        GatewayError::new(
            protocol,
            StatusCode::GATEWAY_TIMEOUT,
            "upstream_timeout",
            "upstream response body timed out",
        )
    })?
}

pub trait SseMetadataExtractor: Send + 'static {
    fn on_frame(&mut self, frame: &SseFrame);
    fn finish_usage(&self) -> UsageStats;
}

pub struct StreamRelayContext {
    pub state: Arc<AppState>,
    pub permit: OwnedSemaphorePermit,
    pub resp: reqwest::Response,
    pub requested_model: String,
    pub alias: crate::config::ModelAlias,
    pub plan: RoutePlan,
    pub candidate: ResolvedCandidate,
    pub attempts: usize,
    pub request_id: String,
    pub started_at: Instant,
    pub affinity_target: crate::affinity::AffinityTarget,
}

pub fn spawn_sse_relay<E: SseMetadataExtractor>(
    ctx: StreamRelayContext,
    protocol: Protocol,
    mut extractor: E,
) -> Response {
    let StreamRelayContext {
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
        affinity_target: target,
    } = ctx;
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    let idle_timeout = state.upstream.stream_idle_timeout;
    let header_reason = HeaderValue::from_str(&plan.reason_code).ok();

    tokio::spawn(async move {
        let _permit = permit;
        let (mut end, first_byte_at) = forward_sse(
            resp,
            protocol,
            &tx,
            state.shutdown_rx.clone(),
            idle_timeout,
            |frame, _, _| {
                extractor.on_frame(&frame);
                Ok(vec![frame.raw_bytes])
            },
            |id| {
                state.affinity.record(
                    crate::affinity::AffinityKey::ToolCallId(id.into()),
                    target.clone(),
                )
            },
        )
        .await;
        if !end.forward_event()
            && end != End::ClientDisconnected
            && tx.send(Ok(stream_error(protocol, end))).await.is_err()
        {
            end = End::ClientDisconnected;
        }

        let usage = extractor.finish_usage();
        let (actual_cost_usd, cost_status) = build_cost_summary(&candidate, usage);
        let baseline_flagship_cost_usd =
            TelemetryHub::compute_flagship_baseline_cost(&state.config, protocol, usage);

        state.telemetry.record(RequestTelemetry {
            audit: plan.audit.clone(),
            request_id,
            timestamp_ms: now_unix_ms(),
            protocol,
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
    let mut resp = Response::new(Body::from_stream(stream));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    resp.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache"),
    );
    if let Some(val) = header_reason {
        resp.headers_mut().insert("x-router-reason", val);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn estimate_json_tokens_avoids_inflating_encrypted_content_and_data_uri_images() {
        let huge_encrypted = "A".repeat(600_000);
        let payload = json!({
            "model": "auto",
            "input": [
                {
                    "type": "reasoning",
                    "encrypted_content": huge_encrypted
                },
                {
                    "role": "user",
                    "content": "hello"
                }
            ]
        });
        let (tokens, unestimable) = estimate_json_tokens(&payload);
        assert!(!unestimable);
        assert!(tokens < 2_000, "unexpected inflated estimate: {tokens}");

        let huge_b64 = format!("data:image/png;base64,{}", "B".repeat(500_000));
        let img_payload = json!({
            "model": "auto",
            "input": [{ "role": "user", "image": huge_b64 }]
        });
        let (img_tokens, img_unestimable) = estimate_json_tokens(&img_payload);
        assert!(!img_unestimable);
        assert!(
            img_tokens < 2_000,
            "unexpected inflated image estimate: {img_tokens}"
        );
    }

    /// 中文按 UTF-8 字节估算：一个字 3 字节 ≈ 1 token，不再按字符数算成 1/3 token。
    #[test]
    fn estimate_json_tokens_counts_cjk_at_about_one_token_per_character() {
        let text = "中".repeat(300);
        let payload = json!({ "input": text });
        let (tokens, unestimable) = estimate_json_tokens(&payload);
        assert!(!unestimable);
        // 300 字 ≈ 900 字节 ≈ 300 token；此前 chars()/3 只会得到 100。
        assert!(
            (295..=305).contains(&tokens),
            "expected ~300 tokens for 300 CJK chars, got {tokens}"
        );

        // 英文 ASCII：字节数与字符数相同，结果不变。
        let ascii = json!({ "input": "a".repeat(900) });
        let (ascii_tokens, _) = estimate_json_tokens(&ascii);
        assert!((295..=305).contains(&ascii_tokens), "got {ascii_tokens}");
    }

    #[test]
    fn validate_upstream_json_rejects_embedded_failures() {
        // HTTP 200 但载荷宣示失败 / 缺必备数组，都必须被拒绝。
        let failed = json!({"status": "failed", "error": {"message": "boom"}, "output": []});
        assert!(validate_upstream_json(&failed, Protocol::Responses).is_err());

        let embedded = json!({"error": {"message": "quota exceeded"}, "content": []});
        assert!(validate_upstream_json(&embedded, Protocol::Messages).is_err());

        let no_output = json!({"id": "resp_1", "status": "completed"});
        assert!(validate_upstream_json(&no_output, Protocol::Responses).is_err());

        let msg_error_type = json!({
            "type": "error",
            "error": {"type": "rate_limit_error", "message": "slow down"}
        });
        assert!(validate_upstream_json(&msg_error_type, Protocol::Messages).is_err());

        // 正常载荷照常通过。
        let ok = json!({
            "status": "completed",
            "output": [{"type": "message", "content": [{"type": "output_text", "text": "hi"}]}]
        });
        assert!(validate_upstream_json(&ok, Protocol::Responses).is_ok());
        let ok_msg = json!({"type": "message", "content": [{"type": "text", "text": "hi"}]});
        assert!(validate_upstream_json(&ok_msg, Protocol::Messages).is_ok());
    }

    #[test]
    fn bridge_refuses_to_turn_upstream_failure_into_empty_success() {
        use crate::api::messages_bridge::responses_json_to_messages;
        let mut usage = UsageStats::default();

        // `status: "failed"` + 空 output 曾是"end_turn 空消息"的来源。
        let failed = json!({
            "status": "failed",
            "incomplete_details": {"reason": "server_error"},
            "output": [],
            "error": {"message": "upstream exploded"}
        });
        let err = responses_json_to_messages(&failed, "msg_1", "auto", &mut usage)
            .expect_err("failed status must not translate into a success");
        assert!(err.contains("upstream exploded"), "{err}");

        // 缺 status 且无内容块：不能静默补空文本。
        let statusless = json!({"output": []});
        assert!(responses_json_to_messages(&statusless, "msg_1", "auto", &mut usage).is_err());

        // 明确 completed 的空回复仍按真实空消息返回。
        let empty_completed = json!({"status": "completed", "output": []});
        let (msg, _) = responses_json_to_messages(&empty_completed, "msg_1", "auto", &mut usage)
            .expect("completed empty reply stays a success");
        assert_eq!(msg["content"][0]["text"], "");
        assert_eq!(msg["stop_reason"], "end_turn");
    }

    #[test]
    fn apply_reasoning_effort_respects_follow_client_and_forces_when_configured() {
        use crate::config::ReasoningEffort;
        // 跟随客户端 (None)：保持原请求参数不变
        let mut req = json!({ "model": "auto", "reasoning": { "effort": "low" } });
        apply_reasoning_effort(req.as_object_mut().unwrap(), Protocol::Responses, None);
        assert_eq!(req["reasoning"]["effort"], "low");

        // 强制指定 (High)：覆盖 Responses 的 reasoning.effort
        apply_reasoning_effort(
            req.as_object_mut().unwrap(),
            Protocol::Responses,
            Some(ReasoningEffort::High),
        );
        assert_eq!(req["reasoning"]["effort"], "high");

        // Messages 协议：None 时移除 thinking 与 output_config.effort，Xhigh 时写入 output_config.effort
        let mut msg = json!({
            "model": "auto",
            "thinking": { "type": "enabled" },
            "output_config": { "effort": "low" }
        });
        apply_reasoning_effort(
            msg.as_object_mut().unwrap(),
            Protocol::Messages,
            Some(ReasoningEffort::None),
        );
        assert!(msg.get("thinking").is_none());
        assert!(msg.get("output_config").is_none());

        apply_reasoning_effort(
            msg.as_object_mut().unwrap(),
            Protocol::Messages,
            Some(ReasoningEffort::Xhigh),
        );
        assert_eq!(msg["output_config"]["effort"], "xhigh");
    }
}
