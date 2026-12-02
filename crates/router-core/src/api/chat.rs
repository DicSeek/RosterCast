//! Inbound `POST /v1/chat/completions`.
//!
//! Chat Completions is translated at the edge: the request is parsed for
//! routing signals, routed across both upstream protocols, rendered into the
//! selected upstream shape, and the reply is translated back. Everything between
//! (auth, concurrency, retries, telemetry) is the shared gateway path.

use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::Value;

use crate::affinity::AffinityTarget;
use crate::api::auth::authenticate_request;
use crate::api::chat_request::{
    normalize_messages, render_messages, render_responses_input, render_tools,
};
use crate::api::chat_response::{
    completion_json_with_usage, from_messages_json_with_usage, from_responses_json_with_usage,
    ChatMessage,
};
use crate::api::chat_translate::{chat_error, parse_chat_signals};
use crate::api::common::select_runtime_route;
use crate::api::common::{
    build_cost_summary, dispatch_with_retry, estimate_json_tokens, read_bounded_bytes,
    read_bounded_request_body, sanitize_upstream_status_error, validate_upstream_json,
    MAX_ERROR_BODY_BYTES, MAX_JSON_RESPONSE_BYTES,
};
use crate::api::errors::GatewayError;
use crate::api::AppState;
use crate::config::Protocol;
use crate::routing::PreviewInbound;
use crate::routing::RouteRequest;
use crate::telemetry::{
    next_request_id, now_unix_ms, CostStatus, RequestTelemetry, TelemetryHub, UsageStats,
};

#[derive(Debug, Clone)]
enum ChatToolChoice {
    None,
    Auto,
    Required,
    Function(String),
}

fn parse_tool_choice(
    obj: &serde_json::Map<String, Value>,
    has_tools: bool,
) -> Result<Option<ChatToolChoice>, GatewayError> {
    let Some(raw) = obj.get("tool_choice") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let choice = match raw {
        Value::String(s) => match s.as_str() {
            "none" => ChatToolChoice::None,
            "auto" => ChatToolChoice::Auto,
            "required" => ChatToolChoice::Required,
            _ => {
                return Err(chat_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "'tool_choice' must be one of: none, auto, required".into(),
                ));
            }
        },
        Value::Object(o) if o.get("type").and_then(Value::as_str) == Some("function") => {
            let name = o
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .ok_or_else(|| {
                    chat_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "function tool_choice requires a non-empty function name".into(),
                    )
                })?;
            ChatToolChoice::Function(name.to_string())
        }
        _ => {
            return Err(chat_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "'tool_choice' must be a string or a function choice object".into(),
            ));
        }
    };
    if !has_tools && !matches!(choice, ChatToolChoice::None | ChatToolChoice::Auto) {
        return Err(chat_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "required or named tool_choice needs at least one tool".into(),
        ));
    }
    Ok(Some(choice))
}

fn render_tool_choice(choice: &ChatToolChoice, wire: Protocol) -> Option<Value> {
    match (wire, choice) {
        (Protocol::Responses, ChatToolChoice::None) => Some(Value::String("none".into())),
        (Protocol::Responses, ChatToolChoice::Auto) => Some(Value::String("auto".into())),
        (Protocol::Responses, ChatToolChoice::Required) => Some(Value::String("required".into())),
        (Protocol::Responses, ChatToolChoice::Function(name)) => {
            Some(serde_json::json!({ "type": "function", "name": name }))
        }
        (Protocol::Messages, ChatToolChoice::Auto) => Some(serde_json::json!({ "type": "auto" })),
        (Protocol::Messages, ChatToolChoice::Required) => {
            Some(serde_json::json!({ "type": "any" }))
        }
        (Protocol::Messages, ChatToolChoice::Function(name)) => {
            Some(serde_json::json!({ "type": "tool", "name": name }))
        }
        // Messages has no "none" choice. The caller omits tools instead, which
        // is the only hard guarantee that no tool call can be emitted.
        (Protocol::Messages, ChatToolChoice::None) => None,
    }
}

fn render_response_format(
    obj: &serde_json::Map<String, Value>,
    wire: Protocol,
) -> Result<Option<Value>, GatewayError> {
    let Some(raw) = obj.get("response_format") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let Some(format) = raw.as_object() else {
        return Err(chat_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "'response_format' must be an object".into(),
        ));
    };
    let format_type = format.get("type").and_then(Value::as_str).ok_or_else(|| {
        chat_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "'response_format.type' is required".into(),
        )
    })?;
    if format_type == "text" {
        return Ok(None);
    }
    if !matches!(format_type, "json_object" | "json_schema") {
        return Err(chat_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "unsupported response_format.type".into(),
        ));
    }
    if wire == Protocol::Messages {
        return Err(chat_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unsupported_response_format",
            "the selected Messages upstream cannot enforce this response_format".into(),
        ));
    }

    let rendered = if format_type == "json_object" {
        serde_json::json!({ "type": "json_object" })
    } else {
        let schema = format
            .get("json_schema")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                chat_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "json_schema response_format requires a json_schema object".into(),
                )
            })?;
        let schema_value = schema
            .get("schema")
            .filter(|schema| schema.is_object())
            .ok_or_else(|| {
                chat_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "json_schema response_format requires an object schema".into(),
                )
            })?;
        let name = schema
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("response");
        let mut out = serde_json::Map::new();
        out.insert("type".into(), Value::String("json_schema".into()));
        out.insert("name".into(), Value::String(name.into()));
        out.insert("schema".into(), schema_value.clone());
        if let Some(strict) = schema.get("strict").and_then(Value::as_bool) {
            out.insert("strict".into(), Value::Bool(strict));
        }
        Value::Object(out)
    };
    Ok(Some(serde_json::json!({ "format": rendered })))
}

/// Renders the translated conversation into a complete upstream body (no model).
fn render_upstream_body(
    obj: &serde_json::Map<String, Value>,
    wire: Protocol,
    max_output_tokens: u64,
) -> Result<serde_json::Map<String, Value>, GatewayError> {
    let msgs = normalize_messages(obj)
        .map_err(|m| chat_error(StatusCode::BAD_REQUEST, "invalid_request", m))?;
    let tools = render_tools(obj, wire);
    let tool_choice = parse_tool_choice(obj, !tools.is_empty())?;
    let suppress_messages_tools =
        wire == Protocol::Messages && matches!(tool_choice, Some(ChatToolChoice::None));
    let response_format = render_response_format(obj, wire)?;
    let mut out = serde_json::Map::new();
    match wire {
        Protocol::Responses => {
            out.insert(
                "input".to_string(),
                Value::Array(render_responses_input(&msgs)),
            );
            out.insert(
                "max_output_tokens".to_string(),
                Value::from(max_output_tokens),
            );
            // The gateway owns routing: upstream must not keep state for us.
            out.insert("store".to_string(), Value::Bool(false));
            if let Some(text) = response_format {
                out.insert("text".to_string(), text);
            }
            if !tools.is_empty() {
                out.insert("tools".to_string(), Value::Array(tools));
            }
        }
        Protocol::Messages => {
            let (system, messages) = render_messages(&msgs);
            out.insert("messages".to_string(), Value::Array(messages));
            out.insert("max_tokens".to_string(), Value::from(max_output_tokens));
            if let Some(s) = system {
                out.insert("system".to_string(), Value::String(s));
            }
            if !tools.is_empty() && !suppress_messages_tools {
                out.insert("tools".to_string(), Value::Array(tools));
            }
        }
    }
    if let Some(choice) = tool_choice.and_then(|choice| render_tool_choice(&choice, wire)) {
        out.insert("tool_choice".to_string(), choice);
    }
    if let Some(effort) = obj
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .or_else(|| {
            obj.get("reasoning")
                .and_then(|r| r.get("effort"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match wire {
            Protocol::Responses => {
                out.insert(
                    "reasoning".to_string(),
                    serde_json::json!({ "effort": effort }),
                );
            }
            Protocol::Messages => {
                if effort != "none" {
                    let mapped = match effort {
                        "xhigh" => "max",
                        other => other,
                    };
                    out.insert(
                        "output_config".to_string(),
                        serde_json::json!({ "effort": mapped }),
                    );
                }
            }
        }
    }
    Ok(out)
}

pub async fn handle_chat_completions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, GatewayError> {
    let started_at = Instant::now();
    let request_id = next_request_id();

    // Errors on this endpoint use the OpenAI error envelope, which is what the
    // `Responses` protocol produces; chat clients expect exactly that shape.
    let proto = Protocol::Responses;
    authenticate_request(&headers, &state.secrets.local_token, proto, false)?;

    // 先读完请求体再占用并发名额：客户端若只发 headers 不传完 body，超时失败时
    // 不会拖住一个 permit。
    let raw_bytes = read_bounded_request_body(
        body,
        state.config.server.max_body_bytes,
        state.upstream.body_timeout,
        proto,
    )
    .await?;

    let payload: Value = serde_json::from_slice(&raw_bytes).map_err(|_| {
        chat_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "request body must be valid JSON".into(),
        )
    })?;
    // Read-only: nothing in this handler mutates the request body.
    let obj = payload.as_object().ok_or_else(|| {
        chat_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "request body must be a JSON object".into(),
        )
    })?;

    let permit = state.concurrency.clone().try_acquire_owned().map_err(|_| {
        chat_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "service_overloaded",
            "gateway concurrency limit reached".into(),
        )
    })?;

    let model_str = obj
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            chat_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "missing required 'model' string field".into(),
            )
        })?
        .to_string();

    let alias = state
        .config
        .resolve_request_alias(&model_str)
        .ok_or_else(|| {
            chat_error(
                StatusCode::BAD_REQUEST,
                "invalid_model_alias",
                format!("unknown model alias '{model_str}'; expected one of: auto, fast, strong"),
            )
        })?;

    let is_stream = match obj.get("stream") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err(chat_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "'stream' must be a boolean".into(),
            ));
        }
    };

    let effective_max_output_tokens = match obj
        .get("max_tokens")
        .or_else(|| obj.get("max_completion_tokens"))
    {
        None | Some(Value::Null) => state.config.routing.default_max_output_tokens,
        Some(v) => v.as_u64().filter(|&n| n > 0).ok_or_else(|| {
            chat_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "'max_tokens' must be a positive integer".into(),
            )
        })?,
    };

    let parsed = parse_chat_signals(obj)?;
    let (estimated_input_tokens, unestimable_for_budget) = estimate_json_tokens(&payload);

    let route_req = RouteRequest {
        protocol: proto,
        alias,
        required_capabilities: parsed.capabilities,
        affinity_keys: parsed.affinity_keys,
        estimated_input_tokens,
        effective_max_output_tokens,
        unestimable_for_budget,
        has_portable_history: parsed.has_portable_history,
        difficulty: parsed.difficulty,
    };

    let (mut plan, upstream_proto) = match select_runtime_route(
        &state,
        &request_id,
        &route_req,
        &model_str,
        PreviewInbound::Chat,
    )
    .await
    {
        Ok(p) => p,
        Err(err) => {
            if state.config.route_group_for_model(&model_str).is_none()
                && err.kind == crate::routing::RouteErrorKind::UnsupportedProtocol
                && route_req.required_capabilities.structured_output
            {
                render_response_format(obj, Protocol::Messages)?;
            }
            state.telemetry.record(RequestTelemetry {
                audit: (*err.audit).clone(),
                request_id,
                timestamp_ms: now_unix_ms(),
                protocol: proto,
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
            return Err(GatewayError::from_route_error(proto, err));
        }
    };

    let endpoint = match upstream_proto {
        Protocol::Responses => "/responses",
        Protocol::Messages => "/messages",
    };
    let base_body = render_upstream_body(obj, upstream_proto, effective_max_output_tokens)?;

    let empty_headers = HeaderMap::new();
    let dispatch_res = dispatch_with_retry(
        &state,
        upstream_proto,
        &mut plan,
        endpoint,
        None,
        &empty_headers,
        |cand| {
            let mut body = base_body.clone();
            body.insert("model".to_string(), Value::String(cand.model_id.clone()));
            if is_stream {
                body.insert("stream".to_string(), Value::Bool(true));
            }
            crate::api::common::apply_reasoning_effort(
                &mut body,
                upstream_proto,
                cand.reasoning_effort,
            );
            serde_json::to_vec(&Value::Object(body)).map_err(|_| {
                chat_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "serialization_error",
                    "failed to serialize upstream request".into(),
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
                reason_code: plan.reason_code.clone(),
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
            // Re-shape the upstream error for chat clients: the same status,
            // code and Retry-After, but the OpenAI envelope rather than the
            // Anthropic one.
            return Err(gw_err.rewrap(proto));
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
            reason_code: plan.reason_code.clone(),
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
        return Err(gw_err.rewrap(proto));
    }

    let target_for_affinity = AffinityTarget {
        protocol: upstream_proto,
        provider: candidate.provider.clone(),
        model_id: candidate.model_id.clone(),
        tier: candidate.tier,
    };

    if is_stream {
        return Ok(crate::api::chat_stream::spawn_chat_stream(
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
                estimated_input_tokens,
                unestimable_input: unestimable_for_budget,
            },
            upstream_proto,
        ));
    }

    // Non-streaming: read the whole upstream reply and translate it once.
    let resp_bytes = read_bounded_bytes(
        upstream_resp,
        MAX_JSON_RESPONSE_BYTES,
        state.upstream.request_timeout,
        upstream_proto,
    )
    .await?;
    drop(permit);

    let invalid_upstream_reply = |reason: String| {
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
            requested_model: model_str.clone(),
            alias,
            target_tier: Some(plan.target_tier),
            actual_model: Some(candidate.model_id.clone()),
            provider: Some(candidate.provider.clone()),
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
        chat_error(StatusCode::BAD_GATEWAY, "upstream_invalid_response", reason)
    };

    let upstream_json: Value = serde_json::from_slice(&resp_bytes).map_err(|err| {
        invalid_upstream_reply(format!("upstream returned malformed JSON: {err}"))
    })?;
    validate_upstream_json(&upstream_json, upstream_proto).map_err(invalid_upstream_reply)?;

    let mut msg = ChatMessage::default();
    let mut raw_usage = UsageStats::default();
    match upstream_proto {
        Protocol::Responses => {
            from_responses_json_with_usage(&upstream_json, &mut msg, &mut raw_usage)
        }
        Protocol::Messages => {
            from_messages_json_with_usage(&upstream_json, &mut msg, &mut raw_usage)
        }
    }

    // A tool call binds the conversation to the upstream that made it, so the
    // client's tool result returns to a model that recognises the call id.
    // Chat has no "reference my previous response" notion, so tool call ids are
    // the only affinity keys this endpoint ever produces.
    for (call_id, _, _) in &msg.tool_calls {
        if !call_id.is_empty() {
            state.affinity.record(
                crate::affinity::AffinityKey::ToolCallId(call_id.clone()),
                target_for_affinity.clone(),
            );
        }
    }

    // A zero count means the upstream reported nothing, not "used zero tokens".
    let usage_stats = UsageStats {
        input_tokens: raw_usage.input_tokens.filter(|&v| v > 0),
        output_tokens: raw_usage.output_tokens.filter(|&v| v > 0),
        cache_read_input_tokens: raw_usage.cache_read_input_tokens.filter(|&v| v > 0),
        cache_creation_input_tokens: raw_usage.cache_creation_input_tokens.filter(|&v| v > 0),
    };
    let (actual_cost_usd, cost_status) =
        build_cost_summary(&candidate, upstream_proto, usage_stats);
    let baseline_flagship_cost_usd =
        TelemetryHub::compute_flagship_baseline_cost(&state.config, upstream_proto, usage_stats);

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
        requested_model: model_str.clone(),
        alias,
        target_tier: Some(plan.target_tier),
        actual_model: Some(candidate.model_id.clone()),
        provider: Some(candidate.provider.clone()),
        reason_code: plan.reason_code.clone(),
        attempts,
        ttft_ms: Some(started_at.elapsed().as_millis() as u64),
        duration_ms: started_at.elapsed().as_millis() as u64,
        status: "completed".to_string(),
        error_code: None,
        usage: usage_stats,
        estimated_cost_usd: candidate.estimated_cost_usd,
        actual_cost_usd,
        baseline_flagship_cost_usd,
        cost_status,
    });

    let completion = completion_json_with_usage(
        &format!("chatcmpl-{request_id}"),
        &model_str,
        &msg,
        usage_stats,
    );
    let mut resp = (
        StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            axum::http::header::HeaderValue::from_static("application/json"),
        )],
        serde_json::to_vec(&completion).unwrap_or_default(),
    )
        .into_response();
    crate::api::common::attach_router_headers(
        &mut resp,
        &request_id,
        &plan.reason_code,
        plan.target_tier,
    );
    Ok(resp)
}
