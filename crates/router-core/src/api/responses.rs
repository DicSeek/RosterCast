use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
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
use crate::api::AppState;
use crate::config::Protocol;
use crate::routing::PreviewInbound;
use crate::routing::{DifficultyInput, RequiredCapabilities, RouteRequest, ToolResultSignal};
use crate::telemetry::{
    next_request_id, now_unix_ms, CostStatus, RequestTelemetry, TelemetryHub, UsageStats,
};
use crate::upstream::sse::SseFrame;

pub async fn handle_responses(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, GatewayError> {
    let started_at = Instant::now();
    let request_id = next_request_id();

    authenticate_request(
        &headers,
        &state.secrets.local_token,
        Protocol::Responses,
        false,
    )?;

    // 先读完请求体再占用并发名额：慢速上传的请求体不会长期占住一个 permit。
    let raw_bytes = read_bounded_request_body(
        body,
        state.config.server.max_body_bytes,
        state.upstream.body_timeout,
        Protocol::Responses,
    )
    .await?;

    let mut payload: Value = serde_json::from_slice(&raw_bytes).map_err(|_| {
        GatewayError::new(
            Protocol::Responses,
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "request body must be valid JSON",
        )
    })?;

    let obj = payload.as_object_mut().ok_or_else(|| {
        GatewayError::new(
            Protocol::Responses,
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "request body must be a JSON object",
        )
    })?;

    let permit = state.concurrency.clone().try_acquire_owned().map_err(|_| {
        GatewayError::new(
            Protocol::Responses,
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
                Protocol::Responses,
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
                Protocol::Responses,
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
                Protocol::Responses,
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "'stream' must be a boolean",
            ));
        }
    };

    let effective_max_output_tokens = match obj.get("max_output_tokens") {
        None | Some(Value::Null) => {
            let def = state.config.routing.default_max_output_tokens;
            obj.insert("max_output_tokens".to_string(), Value::from(def));
            def
        }
        Some(v) => v.as_u64().filter(|&n| n > 0).ok_or_else(|| {
            GatewayError::new(
                Protocol::Responses,
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "'max_output_tokens' must be a positive integer",
            )
        })?,
    };

    strip_hosted_tools(obj);
    let parsed = parse_responses_signals(obj)?;
    let (estimated_input_tokens, unestimable_for_budget) = estimate_json_tokens(&payload);

    let route_req = RouteRequest {
        protocol: Protocol::Responses,
        alias,
        required_capabilities: parsed.capabilities,
        estimated_input_tokens,
        effective_max_output_tokens,
        unestimable_for_budget,
        affinity_keys: parsed.affinity_keys,
        has_portable_history: parsed.has_portable_history,
        difficulty: parsed.difficulty,
    };

    let mut plan =
        match select_runtime_route(&state, &route_req, &model_str, PreviewInbound::Responses).await
        {
            Ok((plan, _)) => plan,
            Err(err) => {
                state.telemetry.record(RequestTelemetry {
                    audit: (*err.audit).clone(),
                    request_id,
                    timestamp_ms: now_unix_ms(),
                    protocol: Protocol::Responses,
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
                return Err(GatewayError::from_route_error(Protocol::Responses, err));
            }
        };

    let empty_headers = HeaderMap::new();
    let dispatch_res = dispatch_with_retry(
        &state,
        Protocol::Responses,
        &mut plan,
        "/responses",
        None,
        &empty_headers,
        |cand| {
            let mut body_val = payload.clone();
            if let Some(map) = body_val.as_object_mut() {
                map.insert("model".to_string(), Value::String(cand.model_id.clone()));
                crate::api::common::apply_reasoning_effort(
                    map,
                    Protocol::Responses,
                    cand.reasoning_effort,
                );
            }
            serde_json::to_vec(&body_val).map_err(|_| {
                GatewayError::new(
                    Protocol::Responses,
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
                protocol: Protocol::Responses,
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
            return Err(gw_err);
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
            Protocol::Responses,
        )
        .await
        .unwrap_or_default();
        let gw_err = sanitize_upstream_status_error(
            Protocol::Responses,
            upstream_status,
            &err_bytes,
            upstream_retry_after,
        );
        state.telemetry.record(RequestTelemetry {
            audit: plan.audit.clone(),
            request_id,
            timestamp_ms: now_unix_ms(),
            protocol: Protocol::Responses,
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
        return Err(gw_err);
    }

    let target_for_affinity = AffinityTarget {
        protocol: Protocol::Responses,
        provider: candidate.provider.clone(),
        model_id: candidate.model_id.clone(),
        tier: candidate.tier,
    };

    if is_stream {
        let extractor = ResponsesSseExtractor {
            affinity: state.affinity.clone(),
            target: target_for_affinity.clone(),
            usage: UsageStats::default(),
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
            Protocol::Responses,
            extractor,
        );
        attach_router_headers(&mut resp, &request_id, &plan.reason_code, plan.target_tier);
        return Ok(resp);
    }

    // Non-streaming JSON response
    let resp_bytes = read_bounded_bytes(
        upstream_resp,
        MAX_JSON_RESPONSE_BYTES,
        state.upstream.request_timeout,
        Protocol::Responses,
    )
    .await?;
    drop(permit);

    let mut usage = UsageStats::default();
    if let Ok(resp_json) = serde_json::from_slice::<Value>(&resp_bytes) {
        // 上游可能以 HTTP 200 返回 `{"status":"failed", ...}` 错误载荷；原样透传会让
        // 客户端把它当成空成功回复，所以先按协议校验再落遥测。
        if let Err(reason) = validate_upstream_json(&resp_json, Protocol::Responses) {
            state.telemetry.record(RequestTelemetry {
                audit: plan.audit.clone(),
                request_id: request_id.clone(),
                timestamp_ms: now_unix_ms(),
                protocol: Protocol::Responses,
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
                Protocol::Responses,
                StatusCode::BAD_GATEWAY,
                "upstream_invalid_response",
                reason,
            ));
        }
        record_responses_json_metadata(
            &state.affinity,
            &target_for_affinity,
            &resp_json,
            &mut usage,
            true,
        );
    }

    let ttft_ms = Some(started_at.elapsed().as_millis() as u64);
    let (actual_cost_usd, cost_status) = build_cost_summary(&candidate, usage);
    let baseline_flagship_cost_usd =
        TelemetryHub::compute_flagship_baseline_cost(&state.config, Protocol::Responses, usage);

    state.telemetry.record(RequestTelemetry {
        audit: plan.audit.clone(),
        request_id: request_id.clone(),
        timestamp_ms: now_unix_ms(),
        protocol: Protocol::Responses,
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

    let mut resp = (
        StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )],
        resp_bytes,
    )
        .into_response();
    attach_router_headers(&mut resp, &request_id, &plan.reason_code, plan.target_tier);
    Ok(resp)
}

/// Hosted tools cannot be executed by this gateway. Keep client-executed tools
/// intact, and do not forward a forced choice that names a removed hosted tool.
fn strip_hosted_tools(obj: &mut serde_json::Map<String, Value>) {
    const HOSTED: [&str; 4] = [
        "web_search",
        "image_generation",
        "file_search",
        "code_interpreter",
    ];
    let mut removed = Vec::new();
    if let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut) {
        tools.retain(|tool| {
            let kind = tool.get("type").and_then(Value::as_str).unwrap_or("");
            if HOSTED.contains(&kind) {
                removed.push(kind.to_string());
                false
            } else {
                true
            }
        });
        if tools.is_empty() && !removed.is_empty() {
            obj.remove("tools");
        }
    }
    if !removed.is_empty() {
        tracing::debug!(tool_types = ?removed, "stripped hosted Responses tools");
        if obj
            .get("tool_choice")
            .and_then(|choice| {
                choice
                    .get("type")
                    .and_then(Value::as_str)
                    .or_else(|| choice.as_str())
            })
            .is_some_and(|kind| removed.iter().any(|removed| removed == kind))
        {
            obj.remove("tool_choice");
        }
    }
}

struct ParsedResponsesSignals {
    capabilities: RequiredCapabilities,
    affinity_keys: Vec<AffinityKey>,
    has_portable_history: bool,
    difficulty: DifficultyInput,
}

fn parse_responses_signals(
    obj: &serde_json::Map<String, Value>,
) -> Result<ParsedResponsesSignals, GatewayError> {
    let mut capabilities = RequiredCapabilities {
        text: true,
        ..Default::default()
    };
    let mut affinity_keys = Vec::new();
    let mut tool_history = super::tool_history::ToolHistory::default();
    if obj.get("conversation").is_some_and(|v| !v.is_null()) {
        return Err(GatewayError::new(
            Protocol::Responses,
            StatusCode::CONFLICT,
            "unsupported_upstream_state",
            "stored conversations are not supported; send full portable history",
        ));
    }
    let mut difficulty = DifficultyInput::default();

    if let Some(instr) = obj.get("instructions").and_then(|v| v.as_str()) {
        difficulty.system_prompt_chars += instr.chars().count();
    }

    if let Some(tools_val) = obj.get("tools") {
        if let Some(tools) = tools_val.as_array() {
            for tool in tools {
                let t_type = tool.get("type").and_then(|v| v.as_str()).unwrap_or("");
                match t_type {
                    "function" | "custom" | "namespace" | "tool_search" => {
                        capabilities.function_tools = true;
                        difficulty.mounted_tool_count += 1;
                    }
                    _ => {
                        return Err(GatewayError::new(
                            Protocol::Responses,
                            StatusCode::BAD_REQUEST,
                            "capability_filter",
                            format!("hosted tool type '{t_type}' is not supported by this gateway"),
                        ));
                    }
                }
            }
        }
    }

    if let Some(format_type) = obj
        .get("text")
        .and_then(|t| t.get("format"))
        .and_then(|f| f.get("type"))
        .and_then(|v| v.as_str())
    {
        if matches!(format_type, "json_schema" | "json_object") {
            capabilities.structured_output = true;
        }
    }

    let mut has_opaque_state = false;
    if let Some(prev_id) = obj.get("previous_response_id").and_then(|v| v.as_str()) {
        if !prev_id.trim().is_empty() {
            capabilities.upstream_state = true;
            has_opaque_state = true;
            affinity_keys.push(AffinityKey::ResponseId(prev_id.to_string()));
        }
    }

    let mut saw_prior_item = false;
    let mut trailing_tool_result = false;
    let mut current_latest_user: Option<String> = None;

    if let Some(input_val) = obj.get("input") {
        match input_val {
            Value::String(s) => {
                if !s.trim().is_empty() {
                    current_latest_user = Some(s.clone());
                }
            }
            Value::Array(items) => {
                for item in items {
                    if let Some(enc) = item.get("encrypted_content").and_then(|v| v.as_str()) {
                        if !enc.is_empty() {
                            capabilities.upstream_state = true;
                            has_opaque_state = true;
                            affinity_keys.push(AffinityKey::from_encrypted_reasoning(enc));
                        }
                    }

                    let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    if item_type == "item_reference" {
                        return Err(GatewayError::new(
                            Protocol::Responses,
                            StatusCode::CONFLICT,
                            "unsupported_upstream_state",
                            "stored item references are not supported; send full portable history",
                        ));
                    }
                    if item_type == "function_call" {
                        capabilities.function_tools = true;
                        tool_history.call(item["call_id"].as_str().unwrap_or(""));
                        saw_prior_item = true;
                        difficulty.prior_assistant_turns += 1;
                        trailing_tool_result = false;
                        continue;
                    }
                    if item_type == "function_call_output" {
                        capabilities.function_tools = true;
                        saw_prior_item = true;
                        trailing_tool_result = true;
                        tool_history.result(item["call_id"].as_str().unwrap_or(""));
                        let (is_err, snippet) = extract_function_output_signal(item);
                        difficulty.tool_results.push(ToolResultSignal {
                            is_error: is_err,
                            text_snippet: snippet,
                        });
                        continue;
                    }

                    let role = item.get("role").and_then(|v| v.as_str()).unwrap_or("");
                    match role {
                        "system" | "developer" => {
                            difficulty.system_prompt_chars +=
                                extract_text_chars(item.get("content"));
                        }
                        "assistant" => {
                            tool_history.assistant();
                            saw_prior_item = true;
                            difficulty.prior_assistant_turns += 1;
                            trailing_tool_result = false;
                        }
                        "user" => {
                            let (txt, has_img) = extract_user_content(item.get("content"));
                            if has_img {
                                capabilities.images = true;
                            }
                            if let Some(prev_u) = current_latest_user.take() {
                                saw_prior_item = true;
                                difficulty.prior_user_texts.push(prev_u);
                            }
                            if !txt.trim().is_empty() || has_img {
                                if tool_history.new_user() {
                                    difficulty.tool_results.clear();
                                }
                                current_latest_user = Some(txt);
                                // Only a user turn with actual text answers pending tool
                                // results; an empty user item must not clear the signal.
                                trailing_tool_result = false;
                            }
                        }
                        _ => {
                            // Check any nested images
                            let (_, has_img) = extract_user_content(item.get("content"));
                            if has_img {
                                capabilities.images = true;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if let Some(latest) = current_latest_user {
        difficulty.latest_user_text = latest;
    }
    difficulty.has_unanswered_tool_results = trailing_tool_result;
    difficulty.has_new_user_turn =
        !trailing_tool_result && !difficulty.latest_user_text.trim().is_empty();

    affinity_keys.extend(tool_history.pending());
    Ok(ParsedResponsesSignals {
        capabilities,
        affinity_keys,
        has_portable_history: saw_prior_item && !has_opaque_state,
        difficulty,
    })
}

fn extract_function_output_signal(item: &Value) -> (bool, String) {
    let mut is_err = item
        .get("is_error")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let snippet = match item.get("output") {
        Some(Value::String(s)) => {
            let truncated: String = s.chars().take(512).collect();
            if let Ok(parsed) = serde_json::from_str::<Value>(s) {
                if parsed.get("is_error").and_then(|v| v.as_bool()) == Some(true)
                    || parsed.get("ok").and_then(|v| v.as_bool()) == Some(false)
                    || parsed.get("error").is_some()
                {
                    is_err = true;
                }
            }
            truncated
        }
        Some(other) => {
            if other.get("is_error").and_then(|v| v.as_bool()) == Some(true)
                || other.get("error").is_some()
            {
                is_err = true;
            }
            other.to_string().chars().take(512).collect()
        }
        None => String::new(),
    };
    (is_err, snippet)
}

fn extract_text_chars(content: Option<&Value>) -> usize {
    match content {
        Some(Value::String(s)) => s.chars().count(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|p| p.get("text").and_then(|v| v.as_str()))
            .map(|s| s.chars().count())
            .sum(),
        _ => 0,
    }
}

fn extract_user_content(content: Option<&Value>) -> (String, bool) {
    let mut out = String::new();
    let mut has_image = false;
    match content {
        Some(Value::String(s)) => out.push_str(s),
        Some(Value::Array(arr)) => {
            for part in arr {
                let p_type = part.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if matches!(p_type, "input_image" | "image_url" | "image") {
                    has_image = true;
                }
                if let Some(text) = part.get("text").and_then(|v| v.as_str()) {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(text);
                }
            }
        }
        _ => {}
    }
    (out, has_image)
}

fn record_responses_json_metadata(
    affinity: &AffinityStore,
    target: &AffinityTarget,
    val: &Value,
    usage: &mut UsageStats,
    record_tools: bool,
) {
    let root = val.get("response").unwrap_or(val);
    if let Some(id) = root.get("id").and_then(|v| v.as_str()) {
        if !id.is_empty() {
            affinity.record(AffinityKey::ResponseId(id.to_string()), target.clone());
        }
    }
    if let Some(output) = root.get("output").and_then(|v| v.as_array()) {
        for item in output {
            record_responses_output_item(affinity, target, item, record_tools);
        }
    }
    if let Some(u) = root.get("usage") {
        if let Some(i) = u.get("input_tokens").and_then(|v| v.as_u64()) {
            usage.input_tokens = Some(i);
        }
        if let Some(o) = u.get("output_tokens").and_then(|v| v.as_u64()) {
            usage.output_tokens = Some(o);
        }
    }
}

fn record_responses_output_item(
    affinity: &AffinityStore,
    target: &AffinityTarget,
    item: &Value,
    record_tools: bool,
) {
    if record_tools && item.get("type").and_then(|v| v.as_str()) == Some("function_call") {
        if let Some(cid) = item.get("call_id").and_then(|v| v.as_str()) {
            if !cid.is_empty() {
                affinity.record(AffinityKey::ToolCallId(cid.to_string()), target.clone());
            }
        }
    }
    if let Some(enc) = item.get("encrypted_content").and_then(|v| v.as_str()) {
        if !enc.is_empty() {
            affinity.record(AffinityKey::from_encrypted_reasoning(enc), target.clone());
        }
    }
}

struct ResponsesSseExtractor {
    affinity: Arc<AffinityStore>,
    target: AffinityTarget,
    usage: UsageStats,
}

impl SseMetadataExtractor for ResponsesSseExtractor {
    fn on_frame(&mut self, frame: &SseFrame) {
        if frame.is_comment_only || frame.data.is_empty() || frame.data == "[DONE]" {
            return;
        }
        let Ok(val) = serde_json::from_str::<Value>(&frame.data) else {
            return;
        };
        if let Some(item) = val.get("item") {
            record_responses_output_item(&self.affinity, &self.target, item, false);
        }
        record_responses_json_metadata(&self.affinity, &self.target, &val, &mut self.usage, false);
    }

    fn finish_usage(&self) -> UsageStats {
        self.usage
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn codex_client_tools_signal_function_capability_without_rewriting() {
        for kind in ["function", "custom", "namespace", "tool_search"] {
            let body = json!({"input": "你好", "tools": [{"type": kind, "name": "test"}]});
            let before = body.clone();
            let parsed = parse_responses_signals(body.as_object().unwrap()).unwrap();
            assert!(parsed.capabilities.function_tools, "{kind}");
            assert_eq!(parsed.difficulty.mounted_tool_count, 1);
            assert_eq!(body, before);
        }
        for kind in ["unknown_tool", ""] {
            let body = json!({"tools": [{"type": kind}]});
            let err = parse_responses_signals(body.as_object().unwrap())
                .err()
                .unwrap();
            assert_eq!(err.status, StatusCode::BAD_REQUEST);
            assert_eq!(err.code, "capability_filter");
        }
        for body in [
            json!({"conversation": "stored"}),
            json!({"input": [{"type": "item_reference"}]}),
        ] {
            let err = parse_responses_signals(body.as_object().unwrap())
                .err()
                .unwrap();
            assert_eq!(err.status, StatusCode::CONFLICT);
        }
    }

    #[tokio::test]
    async fn codex_tools_are_forwarded_or_stripped_before_upstream_dispatch() {
        use axum::routing::post;
        use axum::{Json, Router};
        use std::sync::Mutex;
        let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
        let recorded = calls.clone();
        let upstream = Router::new().route("/v1/responses", post(move |Json(body): Json<Value>| {
            let recorded = recorded.clone();
            async move {
                recorded.lock().unwrap().push(body);
                Json(json!({"id": "resp-test", "object": "response", "status": "completed", "output": [],
                    "usage": {"input_tokens": 1, "output_tokens": 1}}))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_addr = listener.local_addr().unwrap();
        let upstream_task =
            tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let mut cfg =
            crate::config::Config::from_toml_str(include_str!("../../../../config.example.toml"))
                .unwrap();
        cfg.providers.retain(|p| p.protocol == Protocol::Responses);
        for p in &mut cfg.providers {
            p.base_url = format!("http://{up_addr}/v1");
            p.allow_insecure_loopback = true;
        }
        cfg.models
            .retain(|m| cfg.providers.iter().any(|p| p.name == m.provider));
        let secrets = crate::config::ResolvedSecrets {
            local_token: crate::config::SecretString::new("tools-test-token"),
            provider_keys: cfg
                .providers
                .iter()
                .map(|p| {
                    (
                        p.name.clone(),
                        crate::config::SecretString::new("test-upstream"),
                    )
                })
                .collect(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (addr, shutdown, handle) = crate::spawn_gateway(cfg, secrets, listener).unwrap();
        let client = reqwest::Client::new();
        let portable = json!([
            {"type": "function", "name": "read_file", "parameters": {"type": "object"}},
            {"type": "custom", "name": "apply_patch", "format": {"type": "text"}},
            {"type": "namespace", "name": "multi_agent", "tools": [{"type": "function", "name": "spawn_agent"}]},
            {"type": "tool_search", "execution": "client"}
        ]);
        for hosted in [
            "web_search",
            "image_generation",
            "file_search",
            "code_interpreter",
        ] {
            for mixed in [true, false] {
                let mut tools = if mixed {
                    portable.as_array().unwrap().clone()
                } else {
                    Vec::new()
                };
                tools.push(json!({"type": hosted}));
                let choice = if mixed {
                    json!({"type": hosted})
                } else {
                    json!(hosted)
                };
                let response = client.post(format!("http://{addr}/v1/responses"))
                    .bearer_auth("tools-test-token")
                    .json(&json!({"model": "auto", "input": "你好", "tools": tools, "tool_choice": choice}))
                    .send().await.unwrap();
                assert_eq!(response.status(), 200, "{}", response.text().await.unwrap());
                let calls = calls.lock().unwrap();
                let sent = calls.last().unwrap();
                if mixed {
                    assert_eq!(sent["tools"], portable);
                } else {
                    assert!(sent.get("tools").is_none());
                }
                assert!(sent.get("tool_choice").is_none());
            }
        }
        for choice in [
            json!("auto"),
            json!("required"),
            json!({"type": "function", "name": "read_file"}),
        ] {
            let response = client.post(format!("http://{addr}/v1/responses"))
                .bearer_auth("tools-test-token")
                .json(&json!({"model": "auto", "input": "你好", "tools": [portable[0], {"type": "web_search"}], "tool_choice": choice}))
                .send().await.unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(calls.lock().unwrap().last().unwrap()["tool_choice"], choice);
        }
        let before = calls.lock().unwrap().len();
        let response = client
            .post(format!("http://{addr}/v1/responses"))
            .bearer_auth("tools-test-token")
            .json(&json!({"model": "auto", "input": "你好", "tools": [{"type": "unknown_tool"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 400);
        assert_eq!(calls.lock().unwrap().len(), before);
        shutdown.send(true).unwrap();
        handle.await.unwrap().unwrap();
        upstream_task.abort();
    }
}
