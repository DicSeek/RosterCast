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
    compute_usage_cost_usd, now_unix_ms, CostStatus, RequestTelemetry, TelemetryHub, UsageStats,
};
use crate::upstream::client::UpstreamCallError;
use crate::upstream::sse::SseFrame;

pub const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
pub const MAX_JSON_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// Runtime-only wrapper. Offline/synchronous selection remains free of IO.
/// Keep classification inside the request's existing concurrency permit.
pub async fn select_runtime_route(
    state: &AppState,
    request_id: &str,
    req: &crate::routing::RouteRequest,
    requested_model: &str,
    inbound: crate::routing::PreviewInbound,
) -> Result<(RoutePlan, Protocol), crate::routing::RouteError> {
    use crate::routing::selector;
    use crate::routing::PreviewInbound;
    // Keep TelemetryHub's bandit config synced with the active request snapshot so
    // Off mode never writes disk and mode toggles take effect immediately.
    state
        .telemetry
        .set_bandit_config(state.config.routing.bandit.clone());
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
            if target == "auto"
                && state.config.routing.bandit.mode != crate::routing::bandit::BanditMode::Off
            {
                let emb = state
                    .telemetry
                    .semantic()
                    .embed(&req.difficulty.latest_user_text);
                let _ = state.telemetry.bandit().observe_incoming_request(
                    request_id,
                    req,
                    emb,
                    &state.config.routing.bandit,
                );
            }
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
    if state.config.routing.bandit.mode != crate::routing::bandit::BanditMode::Off {
        let emb = state
            .telemetry
            .semantic()
            .embed(&req.difficulty.latest_user_text);
        let _ = state.telemetry.bandit().observe_incoming_request(
            request_id,
            req,
            emb,
            &state.config.routing.bandit,
        );
    }
    let ctx = selector::RuntimeRoutingContext {
        health: Some(state.telemetry.health().as_ref()),
        bandit: Some(state.telemetry.bandit().as_ref()),
        request_id: Some(request_id),
    };
    selector::select_for_inbound_with_context(
        &state.config,
        &state.affinity,
        req,
        mode,
        requested_model,
        inbound,
        ctx,
    )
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

/// Conservative UTF-8 byte-to-token conversion (~3 bytes per token, keeping CJK
/// near 1 token/char and consistent with `estimate_json_tokens`).
pub fn estimate_bytes_tokens(bytes: u64) -> u64 {
    if bytes == 0 {
        0
    } else {
        bytes.div_ceil(3).max(1)
    }
}

/// Tracks raw Anthropic Messages usage fields across `message_start` / `message_delta`
/// (or a single non-streaming JSON `usage` object) without double-counting cached tokens.
#[derive(Debug, Clone, Copy, Default)]
pub struct AnthropicUsageAccumulator {
    pub uncached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub cache_creation_input_tokens: Option<u64>,
}

impl AnthropicUsageAccumulator {
    pub fn observe(&mut self, u: &Value, accept_output: bool) {
        if let Some(i) = u.get("input_tokens").and_then(Value::as_u64) {
            self.uncached_input_tokens = Some(i);
        }
        if accept_output {
            if let Some(o) = u.get("output_tokens").and_then(Value::as_u64) {
                self.output_tokens = Some(o);
            }
        }
        if let Some(cr) = u.get("cache_read_input_tokens").and_then(Value::as_u64) {
            self.cache_read_input_tokens = Some(cr);
        }
        if let Some(cw) = u.get("cache_creation_input_tokens").and_then(Value::as_u64) {
            self.cache_creation_input_tokens = Some(cw);
        }
    }

    /// Converts raw Anthropic counts into normalized `UsageStats` where `input_tokens`
    /// is total prompt size (`uncached + cache_read + cache_creation`).
    pub fn finish(&self) -> UsageStats {
        let cache_read = self.cache_read_input_tokens.filter(|&v| v > 0);
        let cache_creation = self.cache_creation_input_tokens.filter(|&v| v > 0);
        let input_tokens = if self.uncached_input_tokens.is_some()
            || cache_read.is_some()
            || cache_creation.is_some()
        {
            Some(
                self.uncached_input_tokens
                    .unwrap_or(0)
                    .saturating_add(cache_read.unwrap_or(0))
                    .saturating_add(cache_creation.unwrap_or(0)),
            )
        } else {
            None
        };
        UsageStats {
            input_tokens,
            output_tokens: self.output_tokens,
            cache_read_input_tokens: cache_read,
            cache_creation_input_tokens: cache_creation,
        }
    }
}

/// Extracts OpenAI Responses / Chat Completions usage fields including prompt cache hits.
/// OpenAI's `input_tokens` / `prompt_tokens` already includes `cached_tokens`.
pub fn parse_responses_usage_object(u: &Value, usage: &mut UsageStats) {
    if let Some(i) = u
        .get("input_tokens")
        .or_else(|| u.get("prompt_tokens"))
        .and_then(Value::as_u64)
    {
        usage.input_tokens = Some(i);
    }
    if let Some(o) = u
        .get("output_tokens")
        .or_else(|| u.get("completion_tokens"))
        .and_then(Value::as_u64)
    {
        usage.output_tokens = Some(o);
    }
    if let Some(cr) = u
        .get("input_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(Value::as_u64)
        .or_else(|| {
            u.get("prompt_tokens_details")
                .and_then(|d| d.get("cached_tokens"))
                .and_then(Value::as_u64)
        })
        .or_else(|| u.get("cached_tokens").and_then(Value::as_u64))
        .or_else(|| u.get("prompt_cache_hit_tokens").and_then(Value::as_u64))
        .filter(|&v| v > 0)
    {
        usage.cache_read_input_tokens = Some(cr);
    }
    if let Some(cw) = u
        .get("cache_creation_input_tokens")
        .or_else(|| u.get("prompt_cache_write_tokens"))
        .and_then(Value::as_u64)
        .filter(|&v| v > 0)
    {
        usage.cache_creation_input_tokens = Some(cw);
    }
}

pub fn build_cost_summary(
    candidate: &ResolvedCandidate,
    protocol: Protocol,
    usage: UsageStats,
) -> (Option<f64>, CostStatus) {
    match candidate.pricing() {
        Some(pricing) => {
            if let Some(cost) = compute_usage_cost_usd(usage, protocol, pricing) {
                (Some(cost), CostStatus::Reconciled)
            } else {
                (None, CostStatus::UnknownUsage)
            }
        }
        None => {
            if usage.is_complete() {
                (None, CostStatus::NoPricing)
            } else {
                (None, CostStatus::UnknownUsage)
            }
        }
    }
}

/// Resolves final usage, cost, and `CostStatus` for a finished SSE stream.
///
/// When the upstream stream completes (`Completed` / `Incomplete`) without
/// reporting complete usage (or leaves placeholder `0` counts), falls back to
/// local byte-based estimation and marks priced requests as
/// `CostStatus::EstimatedOnly` so token/savings dashboards and Bandit cost
/// rewards remain populated without conflating estimates with reconciled billing.
pub(crate) fn resolve_stream_usage_and_cost(
    candidate: &ResolvedCandidate,
    protocol: Protocol,
    raw_usage: UsageStats,
    end_allows_estimate: bool,
    estimated_input_tokens: u64,
    unestimable_input: bool,
    output_bytes: u64,
) -> (UsageStats, Option<f64>, CostStatus) {
    let reported_input = raw_usage.input_tokens.filter(|&v| v > 0);
    let reported_output = raw_usage
        .output_tokens
        .filter(|&v| v > 0 || output_bytes == 0);
    let cache_read = raw_usage.cache_read_input_tokens.filter(|&v| v > 0);
    let cache_creation = raw_usage.cache_creation_input_tokens.filter(|&v| v > 0);

    if let (Some(u_in), Some(u_out)) = (reported_input, reported_output) {
        let usage = UsageStats {
            input_tokens: Some(u_in),
            output_tokens: Some(u_out),
            cache_read_input_tokens: cache_read,
            cache_creation_input_tokens: cache_creation,
        };
        let (actual_cost_usd, cost_status) = build_cost_summary(candidate, protocol, usage);
        return (usage, actual_cost_usd, cost_status);
    }

    if !end_allows_estimate {
        let (actual_cost_usd, cost_status) = build_cost_summary(candidate, protocol, raw_usage);
        return (raw_usage, actual_cost_usd, cost_status);
    }

    let (input_tokens, used_input_est) = match reported_input {
        Some(v) => (Some(v), false),
        None if !unestimable_input => (Some(estimated_input_tokens.max(1)), true),
        None => (None, false),
    };
    let (output_tokens, used_output_est) = match reported_output {
        Some(v) => (Some(v), false),
        None => (Some(estimate_bytes_tokens(output_bytes)), true),
    };
    let usage = UsageStats {
        input_tokens,
        output_tokens,
        cache_read_input_tokens: if used_input_est { None } else { cache_read },
        cache_creation_input_tokens: if used_input_est { None } else { cache_creation },
    };
    let used_estimate = used_input_est || used_output_est;

    let (actual_cost_usd, cost_status) = match candidate.pricing() {
        Some(pricing) => match compute_usage_cost_usd(usage, protocol, pricing) {
            Some(cost) => (
                Some(cost),
                if used_estimate {
                    CostStatus::EstimatedOnly
                } else {
                    CostStatus::Reconciled
                },
            ),
            None => (None, CostStatus::UnknownUsage),
        },
        None => {
            if usage.is_complete() {
                (None, CostStatus::NoPricing)
            } else {
                (None, CostStatus::UnknownUsage)
            }
        }
    };
    (usage, actual_cost_usd, cost_status)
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
    pub estimated_input_tokens: u64,
    pub unestimable_input: bool,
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
        estimated_input_tokens,
        unestimable_input,
    } = ctx;
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    let idle_timeout = state.upstream.stream_idle_timeout;
    let header_reason = HeaderValue::from_str(&plan.reason_code).ok();

    tokio::spawn(async move {
        let _permit = permit;
        let outcome = forward_sse(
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
        let mut end = outcome.end;
        let first_byte_at = outcome.first_byte_at;
        if !end.forward_event()
            && end != End::ClientDisconnected
            && tx.send(Ok(stream_error(protocol, end))).await.is_err()
        {
            end = End::ClientDisconnected;
        }

        let raw_usage = extractor.finish_usage();
        let (usage, actual_cost_usd, cost_status) = resolve_stream_usage_and_cost(
            &candidate,
            protocol,
            raw_usage,
            end.allows_usage_estimate(),
            estimated_input_tokens,
            unestimable_input,
            outcome.output_bytes,
        );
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

    #[test]
    fn resolve_stream_usage_and_cost_falls_back_to_estimated_only_when_missing() {
        use crate::telemetry::compute_cost_usd;
        let priced = ResolvedCandidate {
            provider: "p".into(),
            model_id: "m".into(),
            tier: crate::config::Tier::Flash,
            reasoning_effort: None,
            estimated_cost_usd: Some(0.01),
            input_price_per_million_usd: Some(1.0),
            output_price_per_million_usd: Some(2.0),
            cache_read_price_per_million_usd: None,
            cache_write_price_per_million_usd: None,
        };
        let unpriced = ResolvedCandidate {
            input_price_per_million_usd: None,
            output_price_per_million_usd: None,
            ..priced.clone()
        };

        // 1) Complete upstream usage -> Reconciled, exact values preserved.
        let (u, cost, st) = resolve_stream_usage_and_cost(
            &priced,
            Protocol::Responses,
            UsageStats {
                input_tokens: Some(100),
                output_tokens: Some(50),
                ..Default::default()
            },
            true,
            999,
            false,
            999,
        );
        assert_eq!(u.input_tokens, Some(100));
        assert_eq!(u.output_tokens, Some(50));
        assert_eq!(st, CostStatus::Reconciled);
        assert_eq!(cost, Some(compute_cost_usd(100, 50, 1.0, 2.0)));

        // 2) Missing usage on completed stream -> local fallback + EstimatedOnly.
        let (u, cost, st) = resolve_stream_usage_and_cost(
            &priced,
            Protocol::Responses,
            UsageStats::default(),
            true,
            120,
            false,
            36,
        );
        assert_eq!(u.input_tokens, Some(120));
        assert_eq!(u.output_tokens, Some(12)); // 36 bytes / 3
        assert_eq!(st, CostStatus::EstimatedOnly);
        assert_eq!(cost, Some(compute_cost_usd(120, 12, 1.0, 2.0)));

        // 3) Partial usage (upstream gave input_tokens, omitted output_tokens) -> hybrid EstimatedOnly.
        let (u, cost, st) = resolve_stream_usage_and_cost(
            &priced,
            Protocol::Responses,
            UsageStats {
                input_tokens: Some(80),
                output_tokens: Some(0), // placeholder zero while bytes were streamed
                ..Default::default()
            },
            true,
            120,
            false,
            30,
        );
        assert_eq!(u.input_tokens, Some(80));
        assert_eq!(u.output_tokens, Some(10));
        assert_eq!(st, CostStatus::EstimatedOnly);
        assert_eq!(cost, Some(compute_cost_usd(80, 10, 1.0, 2.0)));

        // 4) Unpriced model with missing usage -> estimated tokens populated, status NoPricing.
        let (u, cost, st) = resolve_stream_usage_and_cost(
            &unpriced,
            Protocol::Responses,
            UsageStats::default(),
            true,
            120,
            false,
            30,
        );
        assert_eq!(u.input_tokens, Some(120));
        assert_eq!(u.output_tokens, Some(10));
        assert_eq!(st, CostStatus::NoPricing);
        assert_eq!(cost, None);

        // 5) Abnormal stream termination (cancelled/error) -> never fabricate usage.
        let (u, cost, st) = resolve_stream_usage_and_cost(
            &priced,
            Protocol::Responses,
            UsageStats::default(),
            false,
            120,
            false,
            36,
        );
        assert_eq!(u, UsageStats::default());
        assert_eq!(cost, None);
        assert_eq!(st, CostStatus::UnknownUsage);

        // 6) Unestimable binary input + missing upstream input -> keeps UnknownUsage.
        let (u, cost, st) = resolve_stream_usage_and_cost(
            &priced,
            Protocol::Responses,
            UsageStats::default(),
            true,
            120,
            true,
            36,
        );
        assert_eq!(u.input_tokens, None);
        assert_eq!(u.output_tokens, Some(12));
        assert_eq!(cost, None);
        assert_eq!(st, CostStatus::UnknownUsage);
    }

    #[test]
    fn prompt_cache_parsers_and_cost_accounting_match_anthropic_and_openai_semantics() {
        // Anthropic: input_tokens is uncached only; cache read 0.1x, cache write 1.25x.
        let mut acc = AnthropicUsageAccumulator::default();
        acc.observe(
            &json!({
                "input_tokens": 100,
                "cache_read_input_tokens": 100_000,
                "cache_creation_input_tokens": 2_000,
                "output_tokens": 1
            }),
            false,
        );
        acc.observe(&json!({ "output_tokens": 500 }), true);
        let usage = acc.finish();
        assert_eq!(usage.input_tokens, Some(102_100));
        assert_eq!(usage.uncached_input_tokens(), Some(100));
        assert_eq!(usage.cache_read_input_tokens, Some(100_000));
        assert_eq!(usage.cache_creation_input_tokens, Some(2_000));
        assert_eq!(usage.output_tokens, Some(500));

        let claude = ResolvedCandidate {
            provider: "anthropic".into(),
            model_id: "claude-sonnet".into(),
            tier: crate::config::Tier::Flagship,
            reasoning_effort: None,
            estimated_cost_usd: None,
            input_price_per_million_usd: Some(3.0),
            output_price_per_million_usd: Some(15.0),
            cache_read_price_per_million_usd: None,
            cache_write_price_per_million_usd: None,
        };
        let (cost, status) = build_cost_summary(&claude, Protocol::Messages, usage);
        // 100*3 + 100_000*0.30 + 2_000*3.75 + 500*15 = 300 + 30_000 + 7_500 + 7_500 = 45_300 / 1e6 = 0.0453
        assert_eq!(status, CostStatus::Reconciled);
        assert!((cost.unwrap() - 0.0453).abs() < 1e-12, "cost={cost:?}");

        // OpenAI Responses: input_tokens already includes input_tokens_details.cached_tokens.
        let mut oa_usage = UsageStats::default();
        parse_responses_usage_object(
            &json!({
                "input_tokens": 100_000,
                "input_tokens_details": { "cached_tokens": 80_000 },
                "output_tokens": 1_000
            }),
            &mut oa_usage,
        );
        assert_eq!(oa_usage.input_tokens, Some(100_000));
        assert_eq!(oa_usage.uncached_input_tokens(), Some(20_000));
        assert_eq!(oa_usage.cache_read_input_tokens, Some(80_000));
        assert_eq!(oa_usage.output_tokens, Some(1_000));

        let gpt5 = ResolvedCandidate {
            provider: "openai".into(),
            model_id: "gpt-5".into(),
            tier: crate::config::Tier::Flagship,
            reasoning_effort: None,
            estimated_cost_usd: None,
            input_price_per_million_usd: Some(1.25),
            output_price_per_million_usd: Some(10.0),
            cache_read_price_per_million_usd: Some(0.125),
            cache_write_price_per_million_usd: None,
        };
        let (oa_cost, oa_status) = build_cost_summary(&gpt5, Protocol::Responses, oa_usage);
        // 20_000*1.25 + 80_000*0.125 + 1_000*10 = 25_000 + 10_000 + 10_000 = 45_000 / 1e6 = 0.045
        assert_eq!(oa_status, CostStatus::Reconciled);
        assert!((oa_cost.unwrap() - 0.045).abs() < 1e-12, "cost={oa_cost:?}");
    }
}
