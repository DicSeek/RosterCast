use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use serde_json::Value;

use crate::affinity::{AffinityKey, AffinityStore, AffinityTarget};
use crate::api::auth::authenticate_request;
use crate::api::common::select_runtime_route;
use crate::api::common::{
    attach_router_headers, build_cost_summary, dispatch_with_retry, estimate_json_tokens,
    read_bounded_bytes, read_bounded_request_body, sanitize_upstream_status_error, spawn_sse_relay,
    validate_upstream_json, SseMetadataExtractor, MAX_ERROR_BODY_BYTES, MAX_JSON_RESPONSE_BYTES,
};
use crate::api::errors::GatewayError;
use crate::api::messages_bridge::{
    messages_to_responses_body, responses_json_to_messages, spawn_messages_stream,
};
use crate::api::AppState;
use crate::config::Protocol;
use crate::routing::selector::select_route_plan_for_model;
use crate::routing::PreviewInbound;
use crate::routing::{DifficultyInput, RequiredCapabilities, RouteRequest, ToolResultSignal};
use crate::telemetry::{
    next_request_id, now_unix_ms, CostStatus, RequestTelemetry, TelemetryHub, UsageStats,
};
use crate::upstream::sse::SseFrame;

const MAX_SIGNATURE_BUFFER_BYTES: usize = 64 * 1024;

pub async fn handle_messages(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, GatewayError> {
    let started_at = Instant::now();
    let request_id = next_request_id();

    authenticate_request(
        &headers,
        &state.secrets.local_token,
        Protocol::Messages,
        true,
    )?;

    // 先读完请求体再占用并发名额：慢速上传的请求体不会长期占住一个 permit。
    let raw_bytes = read_bounded_request_body(
        body,
        state.config.server.max_body_bytes,
        state.upstream.body_timeout,
        Protocol::Messages,
    )
    .await?;

    let mut payload: Value = serde_json::from_slice(&raw_bytes).map_err(|_| {
        GatewayError::new(
            Protocol::Messages,
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "request body must be valid JSON",
        )
    })?;

    let obj = payload.as_object_mut().ok_or_else(|| {
        GatewayError::new(
            Protocol::Messages,
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "request body must be a JSON object",
        )
    })?;

    let permit = state.concurrency.clone().try_acquire_owned().map_err(|_| {
        GatewayError::new(
            Protocol::Messages,
            StatusCode::SERVICE_UNAVAILABLE,
            "service_overloaded",
            "gateway concurrency limit reached",
        )
    })?;

    let model_str = obj
        .get("model")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            GatewayError::new(
                Protocol::Messages,
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "missing required 'model' string field",
            )
        })?
        .to_string();

    let alias = state
        .config
        .resolve_request_alias(&model_str)
        .ok_or_else(|| {
            GatewayError::new(
                Protocol::Messages,
                StatusCode::BAD_REQUEST,
                "invalid_model_alias",
                format!("unknown model alias '{model_str}'; expected one of: auto, fast, strong"),
            )
        })?;

    let is_stream = match obj.get("stream") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err(GatewayError::new(
                Protocol::Messages,
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "'stream' must be a boolean",
            ));
        }
    };

    let effective_max_output_tokens = match obj.get("max_tokens") {
        None | Some(Value::Null) => {
            let def = state.config.routing.default_max_output_tokens;
            obj.insert("max_tokens".to_string(), Value::from(def));
            def
        }
        Some(v) => v.as_u64().filter(|&n| n > 0).ok_or_else(|| {
            GatewayError::new(
                Protocol::Messages,
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "'max_tokens' must be a positive integer",
            )
        })?,
    };

    // 从这里开始只读取请求体：结束可变更借用，才能同时做令牌估算与跨协议改写。
    let obj = payload
        .as_object()
        .expect("request body was validated as a JSON object");
    let mut parsed = parse_messages_signals(obj)?;
    // Parse capability signals before sampling runtime controls, so a target
    // switch during parsing cannot hide an image/structured-output requirement.
    if state.config.route_group_for_model(&model_str).is_some()
        || crate::config::normalize_gateway_model_alias(&model_str).as_ref() == "auto"
    {
        if has_tool_result_image(obj) {
            parsed.capabilities.images = true;
        }
        parsed.capabilities.structured_output = has_structured_output_request(obj);
    }
    let (estimated_input_tokens, unestimable_for_budget) = estimate_json_tokens(&payload);

    let route_req = RouteRequest {
        protocol: Protocol::Messages,
        alias,
        required_capabilities: parsed.capabilities,
        estimated_input_tokens,
        effective_max_output_tokens,
        unestimable_for_budget,
        affinity_keys: parsed.affinity_keys,
        has_portable_history: parsed.has_portable_history,
        difficulty: parsed.difficulty,
    };

    let (mut plan, upstream_proto) = match select_runtime_route(
        &state,
        &route_req,
        &model_str,
        PreviewInbound::Messages,
    )
    .await
    {
        Ok(p) => p,
        Err(err) => {
            state.telemetry.record(RequestTelemetry {
                audit: (*err.audit).clone(),
                request_id,
                timestamp_ms: now_unix_ms(),
                protocol: Protocol::Messages,
                route_group: err.route_group.clone().or_else(|| {
                    state
                        .config
                        .route_group_for_model(&model_str)
                        .map(|group| group.id.clone())
                }),
                matched_rule: err.matched_rule.clone(),
                requested_model: model_str,
                alias,
                target_tier: None,
                actual_model: None,
                provider: None,
                reason_code: err.kind.code().to_string(),
                attempts: 0,
                ttft_ms: None,
                duration_ms: started_at.elapsed().as_millis() as u64,
                status: "rejected".to_string(),
                error_code: Some(err.kind.code().to_string()),
                usage: UsageStats::default(),
                estimated_cost_usd: None,
                actual_cost_usd: None,
                baseline_flagship_cost_usd: None,
                cost_status: CostStatus::UnknownUsage,
            });
            return Err(GatewayError::from_route_error(Protocol::Messages, err));
        }
    };

    let allowed_query = extract_allowed_messages_query(uri.query());
    // 只有当入站协议与上游协议相同时才能透传原始的 Anthropic 请求；跨协议时
    // 请求体会被改写成 Responses 形状。
    let translated_body = if upstream_proto == Protocol::Responses {
        Some(messages_to_responses_body(
            obj,
            effective_max_output_tokens,
        )?)
    } else {
        None
    };
    let upstream_headers = if upstream_proto == Protocol::Messages {
        &headers
    } else {
        // Anthropic 专属请求头（anthropic-version / beta）不能带给 Responses 上游。
        &HeaderMap::new()
    };
    let dispatch_res = dispatch_with_retry(
        &state,
        upstream_proto,
        &mut plan,
        match upstream_proto {
            Protocol::Responses => "/responses",
            Protocol::Messages => "/messages",
        },
        if upstream_proto == Protocol::Messages {
            allowed_query
        } else {
            None
        },
        upstream_headers,
        |cand| {
            let mut body_val = match &translated_body {
                Some(base) => Value::Object(base.clone()),
                None => payload.clone(),
            };
            if let Some(map) = body_val.as_object_mut() {
                map.insert("model".to_string(), Value::String(cand.model_id.clone()));
                if is_stream {
                    map.insert("stream".to_string(), Value::Bool(true));
                }
                crate::api::common::apply_reasoning_effort(
                    map,
                    upstream_proto,
                    cand.reasoning_effort,
                );
            }
            serde_json::to_vec(&body_val).map_err(|_| {
                GatewayError::new(
                    Protocol::Messages,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "serialization_error",
                    "failed to serialize upstream request",
                )
            })
        },
    )
    .await;

    let (upstream_resp, candidate, attempts) = match dispatch_res {
        Ok(res) => res,
        Err((gw_err, cand, attempts)) => {
            state.telemetry.record(RequestTelemetry {
                audit: plan.audit.clone(),
                request_id,
                timestamp_ms: now_unix_ms(),
                protocol: upstream_proto,
                route_group: state
                    .config
                    .route_group_for_model(&model_str)
                    .map(|group| group.id.clone()),
                matched_rule: plan.matched_rule.clone(),
                requested_model: model_str,
                alias,
                target_tier: Some(plan.target_tier),
                actual_model: cand.as_ref().map(|c| c.model_id.clone()),
                provider: cand.as_ref().map(|c| c.provider.clone()),
                reason_code: plan.reason_code,
                attempts,
                ttft_ms: None,
                duration_ms: started_at.elapsed().as_millis() as u64,
                status: "upstream_failed".to_string(),
                error_code: Some(gw_err.code.to_string()),
                usage: UsageStats::default(),
                estimated_cost_usd: cand.and_then(|c| c.estimated_cost_usd),
                actual_cost_usd: None,
                baseline_flagship_cost_usd: None,
                cost_status: CostStatus::UnknownUsage,
            });
            return Err(messages_error(upstream_proto, gw_err));
        }
    };

    let upstream_status = upstream_resp.status();
    let upstream_retry_after = upstream_resp
        .headers()
        .get(axum::http::header::RETRY_AFTER)
        .cloned();
    if !upstream_status.is_success() {
        let err_bytes = read_bounded_bytes(
            upstream_resp,
            MAX_ERROR_BODY_BYTES,
            state.upstream.request_timeout,
            upstream_proto,
        )
        .await
        .unwrap_or_default();
        let gw_err = sanitize_upstream_status_error(
            upstream_proto,
            upstream_status,
            &err_bytes,
            upstream_retry_after,
        );
        state.telemetry.record(RequestTelemetry {
            audit: plan.audit.clone(),
            request_id,
            timestamp_ms: now_unix_ms(),
            protocol: upstream_proto,
            route_group: state
                .config
                .route_group_for_model(&model_str)
                .map(|group| group.id.clone()),
            matched_rule: plan.matched_rule.clone(),
            requested_model: model_str,
            alias,
            target_tier: Some(plan.target_tier),
            actual_model: Some(candidate.model_id),
            provider: Some(candidate.provider),
            reason_code: plan.reason_code,
            attempts,
            ttft_ms: None,
            duration_ms: started_at.elapsed().as_millis() as u64,
            status: "upstream_error_status".to_string(),
            error_code: Some(gw_err.code.to_string()),
            usage: UsageStats::default(),
            estimated_cost_usd: candidate.estimated_cost_usd,
            actual_cost_usd: None,
            baseline_flagship_cost_usd: None,
            cost_status: CostStatus::UnknownUsage,
        });
        return Err(messages_error(upstream_proto, gw_err));
    }

    let target_for_affinity = AffinityTarget {
        protocol: upstream_proto,
        provider: candidate.provider.clone(),
        model_id: candidate.model_id.clone(),
        tier: candidate.tier,
    };

    if is_stream {
        // 跨协议流式：上游的 Responses SSE 由桥接翻译成 Anthropic SSE。
        if upstream_proto == Protocol::Responses {
            return Ok(spawn_messages_stream(
                crate::api::common::StreamRelayContext {
                    state,
                    permit,
                    resp: upstream_resp,
                    requested_model: model_str,
                    alias,
                    plan,
                    candidate,
                    attempts,
                    request_id,
                    started_at,
                    affinity_target: target_for_affinity,
                },
                estimated_input_tokens,
            ));
        }
        let extractor = MessagesSseExtractor {
            affinity: state.affinity.clone(),
            target: target_for_affinity.clone(),
            usage: UsageStats::default(),
            active_signature_buf: None,
        };
        let mut resp = spawn_sse_relay(
            crate::api::common::StreamRelayContext {
                state,
                permit,
                resp: upstream_resp,
                requested_model: model_str,
                alias,
                plan: plan.clone(),
                candidate,
                attempts,
                request_id: request_id.clone(),
                started_at,
                affinity_target: target_for_affinity,
            },
            Protocol::Messages,
            extractor,
        );
        attach_router_headers(&mut resp, &request_id, &plan.reason_code, plan.target_tier);
        return Ok(resp);
    }

    let resp_bytes = read_bounded_bytes(
        upstream_resp,
        MAX_JSON_RESPONSE_BYTES,
        state.upstream.request_timeout,
        upstream_proto,
    )
    .await?;
    drop(permit);

    let mut usage = UsageStats::default();
    // 跨协议时交给客户端的是翻译后的 Anthropic 回复。
    let mut translated: Option<Value> = None;
    if let Ok(resp_json) = serde_json::from_slice::<Value>(&resp_bytes) {
        // 上游失败可能以 HTTP 200 返回（`status:"failed"` 或空 output）；桥接若照常
        // 翻译，会变成一条 `end_turn` 的空成功消息。两个上游协议都先校验再翻译。
        if let Err(reason) = validate_upstream_json(&resp_json, upstream_proto) {
            state.telemetry.record(RequestTelemetry {
                audit: plan.audit.clone(),
                request_id: request_id.clone(),
                timestamp_ms: now_unix_ms(),
                protocol: upstream_proto,
                route_group: state
                    .config
                    .route_group_for_model(&model_str)
                    .map(|group| group.id.clone()),
                matched_rule: plan.matched_rule.clone(),
                requested_model: model_str,
                alias,
                target_tier: Some(plan.target_tier),
                actual_model: Some(candidate.model_id),
                provider: Some(candidate.provider),
                reason_code: plan.reason_code.clone(),
                attempts,
                ttft_ms: Some(started_at.elapsed().as_millis() as u64),
                duration_ms: started_at.elapsed().as_millis() as u64,
                status: "upstream_invalid_response".to_string(),
                error_code: Some("upstream_invalid_response".to_string()),
                usage: UsageStats::default(),
                estimated_cost_usd: candidate.estimated_cost_usd,
                actual_cost_usd: None,
                baseline_flagship_cost_usd: None,
                cost_status: CostStatus::UnknownUsage,
            });
            return Err(messages_error(
                upstream_proto,
                GatewayError::new(
                    Protocol::Messages,
                    StatusCode::BAD_GATEWAY,
                    "upstream_invalid_response",
                    reason,
                ),
            ));
        }
        if upstream_proto == Protocol::Responses {
            let (message, tool_ids) = match responses_json_to_messages(
                &resp_json,
                &format!("msg_{request_id}"),
                &model_str,
                &mut usage,
            ) {
                Ok(translated) => translated,
                Err(reason) => {
                    // 校验之外的桥接拒绝（例如缺 status 且没有内容块）同样不能成功回传。
                    state.telemetry.record(RequestTelemetry {
                        audit: plan.audit.clone(),
                        request_id: request_id.clone(),
                        timestamp_ms: now_unix_ms(),
                        protocol: upstream_proto,
                        route_group: state
                            .config
                            .route_group_for_model(&model_str)
                            .map(|group| group.id.clone()),
                        matched_rule: plan.matched_rule.clone(),
                        requested_model: model_str,
                        alias,
                        target_tier: Some(plan.target_tier),
                        actual_model: Some(candidate.model_id),
                        provider: Some(candidate.provider),
                        reason_code: plan.reason_code.clone(),
                        attempts,
                        ttft_ms: Some(started_at.elapsed().as_millis() as u64),
                        duration_ms: started_at.elapsed().as_millis() as u64,
                        status: "upstream_invalid_response".to_string(),
                        error_code: Some("upstream_invalid_response".to_string()),
                        usage: UsageStats::default(),
                        estimated_cost_usd: candidate.estimated_cost_usd,
                        actual_cost_usd: None,
                        baseline_flagship_cost_usd: None,
                        cost_status: CostStatus::UnknownUsage,
                    });
                    return Err(GatewayError::new(
                        Protocol::Messages,
                        StatusCode::BAD_GATEWAY,
                        "upstream_invalid_response",
                        reason,
                    ));
                }
            };
            for id in tool_ids {
                state
                    .affinity
                    .record(AffinityKey::ToolCallId(id), target_for_affinity.clone());
            }
            translated = Some(message);
        } else {
            record_messages_json_metadata(
                &state.affinity,
                &target_for_affinity,
                &resp_json,
                &mut usage,
            );
        }
    }

    let ttft_ms = Some(started_at.elapsed().as_millis() as u64);
    let (actual_cost_usd, cost_status) = build_cost_summary(&candidate, usage);
    let baseline_flagship_cost_usd =
        TelemetryHub::compute_flagship_baseline_cost(&state.config, upstream_proto, usage);

    state.telemetry.record(RequestTelemetry {
        audit: plan.audit.clone(),
        request_id: request_id.clone(),
        timestamp_ms: now_unix_ms(),
        protocol: upstream_proto,
        route_group: state
            .config
            .route_group_for_model(&model_str)
            .map(|group| group.id.clone()),
        matched_rule: plan.matched_rule.clone(),
        requested_model: model_str,
        alias,
        target_tier: Some(plan.target_tier),
        actual_model: Some(candidate.model_id),
        provider: Some(candidate.provider),
        reason_code: plan.reason_code.clone(),
        attempts,
        ttft_ms,
        duration_ms: started_at.elapsed().as_millis() as u64,
        status: "completed".to_string(),
        error_code: None,
        usage,
        estimated_cost_usd: candidate.estimated_cost_usd,
        actual_cost_usd,
        baseline_flagship_cost_usd,
        cost_status,
    });

    let body_bytes = match translated {
        Some(value) => serde_json::to_vec(&value).unwrap_or_default(),
        None => resp_bytes,
    };
    let mut resp = (
        StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )],
        body_bytes,
    )
        .into_response();
    attach_router_headers(&mut resp, &request_id, &plan.reason_code, plan.target_tier);
    Ok(resp)
}

/// Re-shapes an upstream error for Messages clients: same status and code, but
/// the Anthropic error envelope, whichever protocol the upstream spoke.
fn messages_error(upstream_proto: Protocol, err: GatewayError) -> GatewayError {
    if upstream_proto == Protocol::Messages {
        return err;
    }
    err.rewrap(Protocol::Messages)
}

/// Native pass-through for `/v1/messages/count_tokens` to a Messages upstream.
/// Never fabricates local token counts.
pub async fn handle_count_tokens(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, GatewayError> {
    authenticate_request(
        &headers,
        &state.secrets.local_token,
        Protocol::Messages,
        true,
    )?;
    let raw_bytes = read_bounded_request_body(
        body,
        state.config.server.max_body_bytes,
        state.upstream.body_timeout,
        Protocol::Messages,
    )
    .await?;

    let payload: Value = serde_json::from_slice(&raw_bytes).map_err(|_| {
        GatewayError::new(
            Protocol::Messages,
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "request body must be valid JSON",
        )
    })?;

    let obj = payload.as_object().ok_or_else(|| {
        GatewayError::new(
            Protocol::Messages,
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "request body must be a JSON object",
        )
    })?;

    // 请求体读完并校验后再占用并发名额（与 /v1/messages 一致）。
    let _permit = state.concurrency.clone().try_acquire_owned().map_err(|_| {
        GatewayError::new(
            Protocol::Messages,
            StatusCode::SERVICE_UNAVAILABLE,
            "service_overloaded",
            "gateway concurrency limit reached",
        )
    })?;

    let model_str = obj.get("model").and_then(|v| v.as_str()).ok_or_else(|| {
        GatewayError::new(
            Protocol::Messages,
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "missing required 'model' string field",
        )
    })?;
    let alias = state
        .config
        .resolve_request_alias(model_str)
        .ok_or_else(|| {
            GatewayError::new(
                Protocol::Messages,
                StatusCode::BAD_REQUEST,
                "invalid_model_alias",
                format!("unknown model alias '{model_str}'; expected one of: auto, fast, strong"),
            )
        })?;

    let normalized_model = crate::config::normalize_gateway_model_alias(model_str);
    let mut parsed = parse_messages_signals(obj)?;
    if state.config.route_group_for_model(model_str).is_some()
        || normalized_model.as_ref() == "auto"
    {
        if has_tool_result_image(obj) {
            parsed.capabilities.images = true;
        }
        parsed.capabilities.structured_output = has_structured_output_request(obj);
    }
    let (estimated_input_tokens, unestimable_for_budget) = estimate_json_tokens(&payload);
    let route_req = RouteRequest {
        protocol: Protocol::Messages,
        alias,
        required_capabilities: parsed.capabilities,
        estimated_input_tokens,
        effective_max_output_tokens: state.config.routing.default_max_output_tokens,
        unestimable_for_budget,
        affinity_keys: parsed.affinity_keys,
        has_portable_history: parsed.has_portable_history,
        difficulty: parsed.difficulty,
    };
    let mode_override = *state.mode_override.read().expect("mode lock poisoned");
    if !state.config.has_upstream_tier(&[Protocol::Messages], None) {
        return Err(GatewayError::new(
            Protocol::Messages,
            StatusCode::NOT_IMPLEMENTED,
            "count_tokens_unavailable",
            "no Messages upstream is configured; Responses has no token-counting endpoint",
        ));
    }
    // Counting stays deterministic (no classifier call), but follows the same
    // global target and native-Messages continuity protection as generation.
    let target = state
        .auto_route_target
        .read()
        .expect("auto target lock poisoned")
        .clone();
    let is_auto = normalized_model.as_ref() == "auto";
    let selected = if is_auto {
        target.as_str()
    } else {
        normalized_model.as_ref()
    };
    let pinned = if is_auto {
        crate::routing::selector::select_auto_continuation(
            &state.config,
            &state.affinity,
            &route_req,
            &[Protocol::Messages],
        )
        .map_err(|e| GatewayError::from_route_error(Protocol::Messages, e))?
    } else {
        None
    };
    let mut plan = if let Some((plan, _)) = pinned {
        plan
    } else {
        if is_auto
            && selected != "auto"
            && !state
                .config
                .route_group_for_model(selected)
                .is_some_and(|g| g.enabled)
        {
            return Err(GatewayError::new(
                Protocol::Messages,
                StatusCode::SERVICE_UNAVAILABLE,
                "no_qualified_candidate",
                "全局 auto 目标已删除或禁用，请重新选择路由目标",
            ));
        }
        select_route_plan_for_model(
            &state.config,
            &state.affinity,
            &route_req,
            mode_override,
            selected,
        )
        .map_err(|e| GatewayError::from_route_error(Protocol::Messages, e))?
    };

    let allowed_query = extract_allowed_messages_query(uri.query());
    let (upstream_resp, _, _) = dispatch_with_retry(
        &state,
        Protocol::Messages,
        &mut plan,
        "/messages/count_tokens",
        allowed_query,
        &headers,
        |cand| {
            let mut body_val = payload.clone();
            if let Some(map) = body_val.as_object_mut() {
                map.insert("model".to_string(), Value::String(cand.model_id.clone()));
                crate::api::common::apply_reasoning_effort(
                    map,
                    Protocol::Messages,
                    cand.reasoning_effort,
                );
            }
            serde_json::to_vec(&body_val).map_err(|_| {
                GatewayError::new(
                    Protocol::Messages,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "serialization_error",
                    "failed to serialize upstream request",
                )
            })
        },
    )
    .await
    .map_err(|(e, _, _)| e)?;

    let status = upstream_resp.status();
    let upstream_retry_after = upstream_resp
        .headers()
        .get(axum::http::header::RETRY_AFTER)
        .cloned();
    let resp_bytes = read_bounded_bytes(
        upstream_resp,
        MAX_JSON_RESPONSE_BYTES,
        state.upstream.request_timeout,
        Protocol::Messages,
    )
    .await?;

    if !status.is_success() {
        return Err(sanitize_upstream_status_error(
            Protocol::Messages,
            status,
            &resp_bytes,
            upstream_retry_after,
        ));
    }

    Ok((
        StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )],
        resp_bytes,
    )
        .into_response())
}

fn extract_allowed_messages_query(raw_query: Option<&str>) -> Option<&'static str> {
    let q = raw_query?;
    for pair in q.split('&') {
        if pair == "beta=true" {
            return Some("beta=true");
        }
    }
    None
}

struct ParsedMessagesSignals {
    capabilities: RequiredCapabilities,
    affinity_keys: Vec<AffinityKey>,
    has_portable_history: bool,
    difficulty: DifficultyInput,
}

fn has_structured_output_request(obj: &serde_json::Map<String, Value>) -> bool {
    obj.get("output_config")
        .and_then(|config| config.get("format"))
        .is_some_and(|format| !format.is_null())
        || obj
            .get("response_format")
            .is_some_and(|format| !format.is_null())
}

fn has_tool_result_image(obj: &serde_json::Map<String, Value>) -> bool {
    obj.get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .filter_map(|message| message.get("content").and_then(Value::as_array))
        .flatten()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"))
        .filter_map(|block| block.get("content").and_then(Value::as_array))
        .flatten()
        .any(|block| block.get("type").and_then(Value::as_str) == Some("image"))
}

fn parse_messages_signals(
    obj: &serde_json::Map<String, Value>,
) -> Result<ParsedMessagesSignals, GatewayError> {
    let mut capabilities = RequiredCapabilities {
        text: true,
        ..Default::default()
    };
    let mut affinity_keys = Vec::new();
    let mut tool_history = super::tool_history::ToolHistory::default();
    let mut difficulty = DifficultyInput::default();

    if let Some(sys) = obj.get("system") {
        difficulty.system_prompt_chars += extract_block_text_chars(sys);
    }

    if let Some(tools) = obj.get("tools").and_then(|v| v.as_array()) {
        for tool in tools {
            match tool.get("type").and_then(|v| v.as_str()) {
                None | Some("custom") => {
                    capabilities.function_tools = true;
                    difficulty.mounted_tool_count += 1;
                }
                Some(other) => {
                    return Err(GatewayError::new(
                        Protocol::Messages,
                        StatusCode::BAD_REQUEST,
                        "capability_filter",
                        format!(
                            "server/hosted tool type '{other}' is not supported by this gateway"
                        ),
                    ));
                }
            }
        }
    }

    if obj
        .get("output_config")
        .and_then(|c| c.get("format"))
        .is_some()
        || obj.get("response_format").is_some()
    {
        capabilities.structured_output = true;
    }

    let mut saw_prior_item = false;
    let mut has_signed_thinking = false;
    let mut trailing_tool_result = false;
    let mut current_latest_user: Option<String> = None;

    if let Some(messages) = obj.get("messages").and_then(|v| v.as_array()) {
        for msg in messages {
            let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
            let content = msg.get("content");
            match role {
                "assistant" => {
                    tool_history.assistant();
                    saw_prior_item = true;
                    difficulty.prior_assistant_turns += 1;
                    trailing_tool_result = false;
                    if let Some(Value::Array(blocks)) = content {
                        for b in blocks {
                            match b["type"].as_str() {
                                Some("thinking" | "redacted_thinking") => {
                                    capabilities.upstream_state = true;
                                    has_signed_thinking = true;
                                    affinity_keys.push(thinking_key(b));
                                }
                                Some("tool_use") => {
                                    capabilities.function_tools = true;
                                    tool_history.call(b["id"].as_str().unwrap_or(""));
                                }
                                _ => {}
                            }
                        }
                    }
                }
                "user" => {
                    let mut turn_text = String::new();
                    let mut turn_has_tool_result = false;
                    let mut turn_has_image = false;
                    match content {
                        Some(Value::String(s)) => turn_text.push_str(s),
                        Some(Value::Array(blocks)) => {
                            for b in blocks {
                                let b_type = b.get("type").and_then(|v| v.as_str()).unwrap_or("");
                                match b_type {
                                    "image" => {
                                        capabilities.images = true;
                                        turn_has_image = true;
                                    }
                                    "tool_result" => {
                                        turn_has_tool_result = true;
                                        capabilities.function_tools = true;
                                        saw_prior_item = true;
                                        tool_history
                                            .result(b["tool_use_id"].as_str().unwrap_or(""));
                                        let is_err = b
                                            .get("is_error")
                                            .and_then(|v| v.as_bool())
                                            .unwrap_or(false);
                                        let snippet = b
                                            .get("content")
                                            .map(|v| match v {
                                                Value::String(s) => s.chars().take(512).collect(),
                                                other => {
                                                    other.to_string().chars().take(512).collect()
                                                }
                                            })
                                            .unwrap_or_default();
                                        difficulty.tool_results.push(ToolResultSignal {
                                            is_error: is_err,
                                            text_snippet: snippet,
                                        });
                                    }
                                    "text" => {
                                        if let Some(t) = b.get("text").and_then(|v| v.as_str()) {
                                            if !turn_text.is_empty() {
                                                turn_text.push('\n');
                                            }
                                            turn_text.push_str(t);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }

                    if !turn_has_tool_result && (!turn_text.trim().is_empty() || turn_has_image) {
                        if tool_history.new_user() {
                            difficulty.tool_results.clear();
                        }
                        if let Some(prev_u) = current_latest_user.take() {
                            saw_prior_item = true;
                            difficulty.prior_user_texts.push(prev_u);
                        }
                        current_latest_user = Some(turn_text);
                        trailing_tool_result = false;
                    } else if turn_has_tool_result {
                        trailing_tool_result = true;
                    }
                }
                _ => {}
            }
        }
    }

    if let Some(latest) = current_latest_user {
        difficulty.latest_user_text = latest;
    }
    difficulty.has_unanswered_tool_results = trailing_tool_result;
    difficulty.has_new_user_turn =
        !trailing_tool_result && !difficulty.latest_user_text.trim().is_empty();

    affinity_keys.extend(tool_history.pending());
    Ok(ParsedMessagesSignals {
        capabilities,
        affinity_keys,
        has_portable_history: saw_prior_item && !has_signed_thinking,
        difficulty,
    })
}

fn extract_block_text_chars(val: &Value) -> usize {
    match val {
        Value::String(s) => s.chars().count(),
        Value::Array(arr) => arr
            .iter()
            .filter_map(|b| b.get("text").and_then(|v| v.as_str()))
            .map(|s| s.chars().count())
            .sum(),
        _ => 0,
    }
}

fn thinking_key(block: &Value) -> AffinityKey {
    if block["type"] == "redacted_thinking" {
        return AffinityKey::from_redacted_thinking(block["data"].as_str().unwrap_or(""));
    }
    AffinityKey::from_thinking_signature(block["signature"].as_str().unwrap_or(""))
}

fn record_messages_json_metadata(
    affinity: &AffinityStore,
    target: &AffinityTarget,
    val: &Value,
    usage: &mut UsageStats,
) {
    if let Some(content) = val.get("content").and_then(|v| v.as_array()) {
        for block in content {
            match block.get("type").and_then(|v| v.as_str()) {
                Some("tool_use") => {
                    if let Some(id) = block.get("id").and_then(|v| v.as_str()) {
                        if !id.is_empty() {
                            affinity
                                .record(AffinityKey::ToolCallId(id.to_string()), target.clone());
                        }
                    }
                }
                Some("redacted_thinking")
                    if block["data"].as_str().is_some_and(|d| !d.is_empty()) =>
                {
                    affinity.record(thinking_key(block), target.clone());
                }
                Some("thinking") => {
                    if let Some(sig) = block.get("signature").and_then(|v| v.as_str()) {
                        if !sig.is_empty() {
                            affinity
                                .record(AffinityKey::from_thinking_signature(sig), target.clone());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if let Some(u) = val.get("usage") {
        if let Some(i) = u.get("input_tokens").and_then(|v| v.as_u64()) {
            usage.input_tokens = Some(i);
        }
        if let Some(o) = u.get("output_tokens").and_then(|v| v.as_u64()) {
            usage.output_tokens = Some(o);
        }
    }
}

struct MessagesSseExtractor {
    affinity: Arc<AffinityStore>,
    target: AffinityTarget,
    usage: UsageStats,
    active_signature_buf: Option<String>,
}

impl SseMetadataExtractor for MessagesSseExtractor {
    fn on_frame(&mut self, frame: &SseFrame) {
        if frame.is_comment_only || frame.data.is_empty() {
            return;
        }
        let Ok(val) = serde_json::from_str::<Value>(&frame.data) else {
            return;
        };
        let ev_type = val
            .get("type")
            .and_then(|v| v.as_str())
            .or(frame.event.as_deref())
            .unwrap_or("");

        match ev_type {
            "message_start" => {
                if let Some(u) = val.get("message").and_then(|m| m.get("usage")) {
                    if let Some(i) = u.get("input_tokens").and_then(|v| v.as_u64()) {
                        self.usage.input_tokens = Some(i);
                    }
                    if let Some(o) = u.get("output_tokens").and_then(|v| v.as_u64()) {
                        self.usage.output_tokens = Some(o);
                    }
                }
            }
            "content_block_start" => {
                if let Some(cb) = val.get("content_block") {
                    match cb.get("type").and_then(|v| v.as_str()) {
                        Some("redacted_thinking")
                            if cb["data"].as_str().is_some_and(|d| !d.is_empty()) =>
                        {
                            self.affinity.record(thinking_key(cb), self.target.clone());
                        }
                        Some("thinking") => {
                            let initial = cb
                                .get("signature")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            self.active_signature_buf = Some(initial);
                        }
                        _ => {}
                    }
                }
            }
            "content_block_delta" => {
                if let Some(delta) = val.get("delta") {
                    if delta.get("type").and_then(|v| v.as_str()) == Some("signature_delta") {
                        if let Some(part) = delta.get("signature").and_then(|v| v.as_str()) {
                            if let Some(buf) = self.active_signature_buf.as_mut() {
                                if buf.len() + part.len() <= MAX_SIGNATURE_BUFFER_BYTES {
                                    buf.push_str(part);
                                }
                            }
                        }
                    }
                }
            }
            "content_block_stop" => {
                if let Some(sig) = self.active_signature_buf.take() {
                    if !sig.is_empty() {
                        self.affinity.record(
                            AffinityKey::from_thinking_signature(&sig),
                            self.target.clone(),
                        );
                    }
                }
            }
            "message_delta" => {
                if let Some(u) = val.get("usage") {
                    if let Some(i) = u.get("input_tokens").and_then(|v| v.as_u64()) {
                        self.usage.input_tokens = Some(i);
                    }
                    if let Some(o) = u.get("output_tokens").and_then(|v| v.as_u64()) {
                        self.usage.output_tokens = Some(o);
                    }
                }
            }
            _ => {}
        }
    }

    fn finish_usage(&self) -> UsageStats {
        self.usage
    }
}

#[cfg(test)]
mod route_group_signal_tests {
    use super::{has_structured_output_request, has_tool_result_image};
    use serde_json::json;

    #[test]
    fn nested_tool_result_images_are_a_hard_signal_for_route_groups() {
        let value = json!({
            "messages": [{
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "call-1",
                    "content": [
                        { "type": "text", "text": "see attached" },
                        { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AA==" } }
                    ]
                }]
            }]
        });
        assert!(has_tool_result_image(value.as_object().unwrap()));
    }

    #[test]
    fn null_format_fields_do_not_signal_group_structured_output() {
        let absent = json!({ "messages": [] });
        let null_fields = json!({
            "output_config": { "format": null },
            "response_format": null
        });
        let schema = json!({
            "output_config": { "format": { "type": "json_schema", "schema": {} } }
        });
        assert!(!has_structured_output_request(absent.as_object().unwrap()));
        assert!(!has_structured_output_request(
            null_fields.as_object().unwrap()
        ));
        assert!(has_structured_output_request(schema.as_object().unwrap()));
    }
}
