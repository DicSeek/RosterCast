use std::collections::HashSet;

use crate::affinity::{AffinityLookup, AffinityStore, AffinityTarget};
use crate::config::{Config, ModelAlias, ModelConfig, Protocol, Tier};
use crate::routing::difficulty::assess_difficulty_with_policy;
use crate::routing::{
    DifficultyInput, PreviewInbound, PreviewRouteInput, PreviewRouteResult, RequiredCapabilities,
    ResolvedCandidate, RouteError, RouteErrorKind, RoutePlan, RouteRequest, RuntimeModeOverride,
    ToolResultSignal,
};
use crate::telemetry::compute_cost_usd;

pub(crate) mod groups;

/// Dispatch a known route group before the legacy tier selector. The original
/// model name stays separate from the closed legacy ModelAlias enum.
pub fn select_route_plan_for_model(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    mode_override: RuntimeModeOverride,
    requested_model: &str,
) -> Result<RoutePlan, RouteError> {
    select_route_plan_for_model_with_health(
        config,
        affinity,
        req,
        mode_override,
        requested_model,
        None,
    )
}

pub fn select_route_plan_for_model_with_health(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    mode_override: RuntimeModeOverride,
    requested_model: &str,
    health: Option<&crate::routing::health::ProviderHealthTracker>,
) -> Result<RoutePlan, RouteError> {
    select_route_plan_for_model_with_runtime(
        config,
        affinity,
        req,
        mode_override,
        requested_model,
        health,
        None,
    )
}

#[derive(Clone, Copy, Default)]
pub struct RuntimeRoutingContext<'a> {
    pub health: Option<&'a crate::routing::health::ProviderHealthTracker>,
    pub bandit: Option<&'a crate::routing::bandit::BanditRouter>,
    pub request_id: Option<&'a str>,
}

pub fn select_route_plan_for_model_with_runtime(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    mode_override: RuntimeModeOverride,
    requested_model: &str,
    health: Option<&crate::routing::health::ProviderHealthTracker>,
    bandit: Option<&crate::routing::bandit::BanditRouter>,
) -> Result<RoutePlan, RouteError> {
    select_for_model_protocols(
        config,
        affinity,
        req,
        mode_override,
        requested_model,
        &[req.protocol],
        RuntimeRoutingContext {
            health,
            bandit,
            request_id: None,
        },
    )
    .map(|(plan, _)| plan)
}

pub fn select_for_inbound_with_context(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    mode_override: RuntimeModeOverride,
    requested_model: &str,
    inbound: PreviewInbound,
    ctx: RuntimeRoutingContext<'_>,
) -> Result<(RoutePlan, Protocol), RouteError> {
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
    select_for_model_protocols(
        config,
        affinity,
        req,
        mode_override,
        requested_model,
        protocols,
        ctx,
    )
}

#[allow(clippy::too_many_arguments)]
fn select_for_model_protocols(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    mode_override: RuntimeModeOverride,
    requested_model: &str,
    protocols: &[Protocol],
    ctx: RuntimeRoutingContext<'_>,
) -> Result<(RoutePlan, Protocol), RouteError> {
    if let Some(group) = config.route_group_for_model(requested_model) {
        groups::select_group_for_protocols(config, affinity, req, group, protocols)
    } else {
        select_for_protocols(config, affinity, req, mode_override, protocols, ctx)
    }
}

pub fn select_route_plan(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
) -> Result<RoutePlan, RouteError> {
    select_route_plan_with_mode(config, affinity, req, RuntimeModeOverride::Auto)
}

pub fn select_route_plan_with_mode(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    mode_override: RuntimeModeOverride,
) -> Result<RoutePlan, RouteError> {
    select_route_plan_for_model(config, affinity, req, mode_override, req.alias.as_str())
}

fn select_for_protocols(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    mode_override: RuntimeModeOverride,
    protocols: &[Protocol],
    ctx: RuntimeRoutingContext<'_>,
) -> Result<(RoutePlan, Protocol), RouteError> {
    if !config.is_basic_routing_enabled() {
        return Err(RouteError::new(
            RouteErrorKind::NoQualifiedCandidate,
            "基础智能路由未配置候选模型，auto / fast / strong 已停用；请配置基础智能路由或改用自定义路由组 ID（route/<id>）。",
        ));
    }
    if req.unestimable_for_budget && config.routing.max_request_cost_usd.is_some() {
        return Err(RouteError::new(
            RouteErrorKind::BudgetUnestimable,
            "cannot reliably estimate request input cost while max_request_cost_usd is active",
        ));
    }

    // 1. Check state affinity bindings first.
    //    RuntimeModeOverride NEVER overrides an active upstream state or tool-call affinity pin.
    if let Some(pinned) = resolve_affinity(config, affinity, req, protocols)? {
        return build_pinned_plan(config, req, &pinned).map(|plan| (plan, pinned.protocol));
    }
    if req.protocol == Protocol::Responses
        && protocols == [Protocol::Responses]
        && !config.models.iter().any(|m| {
            config
                .provider_by_name(&m.provider)
                .is_some_and(|p| p.protocol == Protocol::Responses)
        })
    {
        return Err(RouteError::new(RouteErrorKind::UnsupportedProtocol, "no Responses upstream is configured; the Responses-to-Messages bridge is not implemented"));
    }

    // 2. Determine target tier and base reason code.
    let (desired_tier, allow_escalate, base_reason) = match req.alias {
        ModelAlias::Fast => (Tier::Flash, false, "manual_fast".to_string()),
        ModelAlias::Strong => (Tier::Flagship, false, "manual_strong".to_string()),
        ModelAlias::Auto => match mode_override {
            RuntimeModeOverride::ForceFlash => (Tier::Flash, false, "override_flash".to_string()),
            RuntimeModeOverride::ForceFlagship => {
                (Tier::Flagship, false, "override_flagship".to_string())
            }
            RuntimeModeOverride::Auto => {
                let decision = assess_difficulty_with_policy(
                    &req.difficulty,
                    config.routing.difficulty_policy,
                );
                let escalate = decision.tier == Tier::Flash;
                (decision.tier, escalate, decision.reason_code.to_string())
            }
        },
    };

    let mut tracker = FilterFailureTracker::default();

    // 3. Filter candidates in desired tier, then apply health/circuit-breaker ranking.
    let mut primary_tier_candidates =
        filter_tier_candidates(config, req, protocols, desired_tier, &mut tracker);

    if !primary_tier_candidates.is_empty() {
        if let Some(health) = ctx.health {
            health.rank_candidates(
                &mut primary_tier_candidates,
                config.routing.provider_selection_policy,
            );
        }
        if let Some(bandit) = ctx.bandit {
            bandit.apply_to_candidates_for_request(
                ctx.request_id,
                &mut primary_tier_candidates,
                req,
                &config.routing.bandit,
                ctx.health,
            );
        }
        return Ok(finalize_plan(
            config,
            req,
            desired_tier,
            base_reason,
            primary_tier_candidates,
        ));
    }

    // 4. Only narrow/simple `auto` requests (when not overridden) may escalate to Flagship when no Flash fits.
    //    Complex/uncertain requests NEVER downgrade to Flash.
    if allow_escalate {
        let mut escalate_tracker = FilterFailureTracker::default();
        let mut escalated_candidates = filter_tier_candidates(
            config,
            req,
            protocols,
            Tier::Flagship,
            &mut escalate_tracker,
        );
        if !escalated_candidates.is_empty() {
            if let Some(health) = ctx.health {
                health.rank_candidates(
                    &mut escalated_candidates,
                    config.routing.provider_selection_policy,
                );
            }
            if let Some(bandit) = ctx.bandit {
                bandit.apply_to_candidates_for_request(
                    ctx.request_id,
                    &mut escalated_candidates,
                    req,
                    &config.routing.bandit,
                    ctx.health,
                );
            }
            let reason = if tracker.had_capability_reject {
                "capability_escalation".to_string()
            } else if tracker.had_context_reject {
                "context_escalation".to_string()
            } else if tracker.had_budget_reject {
                "budget_escalation".to_string()
            } else {
                format!("{base_reason}_escalated")
            };
            return Ok(finalize_plan(
                config,
                req,
                Tier::Flagship,
                reason,
                escalated_candidates,
            ));
        }
        if escalate_tracker.has_any_reject() {
            return Err(escalate_tracker.into_error(Tier::Flagship, req.alias, req));
        }
    }

    Err(tracker.into_error(desired_tier, req.alias, req))
}

pub fn preview_route_decision(
    config: &Config,
    affinity: &AffinityStore,
    mode_override: RuntimeModeOverride,
    input: &PreviewRouteInput,
) -> PreviewRouteResult {
    let inbound = input.inbound.unwrap_or_else(|| {
        match input.protocol.unwrap_or(if config.server.responses {
            Protocol::Responses
        } else {
            Protocol::Messages
        }) {
            Protocol::Responses => PreviewInbound::Responses,
            Protocol::Messages => PreviewInbound::Messages,
        }
    });
    let protocol = match inbound {
        PreviewInbound::Responses | PreviewInbound::Chat => Protocol::Responses,
        PreviewInbound::Messages => Protocol::Messages,
    };

    let requested = if input.requested_model.trim().is_empty() {
        "auto"
    } else {
        input.requested_model.trim()
    };

    let group = config.route_group_for_model(requested);
    let classifier_notice = group
        .filter(|group| group.classifier.as_ref().is_some_and(|c| c.enabled))
        .map(|_| "当前为离线确定性预演，未调用运行时 LLM 分类器".to_string());
    let Some(alias) = config.resolve_request_alias(requested) else {
        return PreviewRouteResult {
            ok: false,
            resolved_alias: None,
            target_tier: None,
            selected_model: None,
            selected_provider: None,
            reason_code: "invalid_model_alias".to_string(),
            estimated_cost_usd: None,
            error_message: Some(format!(
                "unknown model alias '{requested}'; expected auto, fast, strong, a configured route group, or configured mapping"
            )),
            route_group: None,
            matched_rule: None,
            classifier_notice,
            ..Default::default()
        };
    };

    // 与 `estimate_json_tokens` 保持一致：按 UTF-8 字节估算，中文约 1 token/字。
    let estimated_input_tokens = input.estimated_input_tokens.unwrap_or_else(|| {
        let bytes = input.user_text.len() as u64
            + input
                .prior_user_texts
                .iter()
                .map(|s| s.len() as u64)
                .sum::<u64>();
        bytes.div_ceil(3).max(64)
    });

    let mut tool_results = Vec::new();
    if input.simulate_tool_error {
        tool_results.push(ToolResultSignal {
            is_error: true,
            text_snippet: "exit code 1: simulated tool failure".to_string(),
        });
    }

    let req = RouteRequest {
        protocol,
        alias,
        required_capabilities: RequiredCapabilities {
            text: true,
            function_tools: input.simulate_tool_error,
            images: input.require_images,
            structured_output: input.require_structured_output,
            upstream_state: false,
        },
        estimated_input_tokens,
        effective_max_output_tokens: config.routing.default_max_output_tokens,
        unestimable_for_budget: false,
        affinity_keys: Vec::new(),
        has_portable_history: !input.prior_user_texts.is_empty(),
        difficulty: DifficultyInput {
            latest_user_text: input.user_text.clone(),
            prior_user_texts: input.prior_user_texts.clone(),
            prior_assistant_turns: input.prior_user_texts.len(),
            tool_results,
            has_unanswered_tool_results: false,
            has_new_user_turn: !input.user_text.trim().is_empty(),
            system_prompt_chars: 0,
            mounted_tool_count: 0,
        },
    };

    if let Some(group) = group {
        let protocols: &[_] = match inbound {
            PreviewInbound::Responses => &[Protocol::Responses],
            PreviewInbound::Chat if req.required_capabilities.structured_output => {
                &[Protocol::Responses]
            }
            PreviewInbound::Chat => &[Protocol::Responses, Protocol::Messages],
            PreviewInbound::Messages => &[Protocol::Messages, Protocol::Responses],
        };
        let prepared = groups::hybrid::prepare_hybrid(config, affinity, &req, group, protocols);
        return groups::hybrid::preview_hybrid(config, group, protocols, &prepared);
    }
    let route = match inbound {
        PreviewInbound::Chat => {
            select_chat_route_for_model(config, affinity, &req, mode_override, requested)
                .map(|(plan, _)| plan)
        }
        PreviewInbound::Messages => {
            select_messages_route_for_model(config, affinity, &req, mode_override, requested)
                .map(|(plan, _)| plan)
        }
        PreviewInbound::Responses => {
            select_route_plan_for_model(config, affinity, &req, mode_override, requested)
        }
    };
    let resolved_alias = group.is_none().then_some(alias);
    let route_group = group.map(|group| group.id.clone());
    match route {
        Ok(plan) => {
            let matched_rule = group.and_then(|group| {
                plan.reason_code
                    .strip_prefix(&format!("group:{}:", group.id))
                    .map(|reason| {
                        reason
                            .strip_suffix(":fallback")
                            .unwrap_or(reason)
                            .to_string()
                    })
            });
            PreviewRouteResult {
                ok: true,
                resolved_alias,
                target_tier: Some(plan.target_tier),
                selected_model: Some(plan.primary.model_id),
                selected_provider: Some(plan.primary.provider),
                reason_code: plan.reason_code,
                estimated_cost_usd: plan.primary.estimated_cost_usd,
                error_message: None,
                route_group,
                matched_rule,
                classifier_notice,
                ..Default::default()
            }
        }
        Err(err) => {
            let target_tier = err.selected_member.as_ref().and_then(|member| {
                config
                    .models
                    .iter()
                    .find(|model| model.provider == member.provider && model.id == member.id)
                    .map(|model| model.tier.unwrap_or(Tier::Flagship))
            });
            PreviewRouteResult {
                ok: false,
                resolved_alias,
                target_tier,
                selected_model: err.selected_member.as_ref().map(|member| member.id.clone()),
                selected_provider: err.selected_member.map(|member| member.provider),
                reason_code: err.kind.code().to_string(),
                estimated_cost_usd: None,
                error_message: Some(err.message),
                route_group: err.route_group.or(route_group),
                matched_rule: err.matched_rule,
                classifier_notice,
                ..Default::default()
            }
        }
    }
}

pub(crate) fn resolve_affinity(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    protocols: &[Protocol],
) -> Result<Option<AffinityTarget>, RouteError> {
    if req.affinity_keys.is_empty() {
        return Ok(None);
    }

    let mut resolved_target: Option<AffinityTarget> = None;

    for key in &req.affinity_keys {
        match affinity.lookup(key) {
            AffinityLookup::Found(target) => {
                // Proprietary state is not translatable, even when the other
                // wire has a candidate or the client supplied portable text.
                if !protocols.contains(&target.protocol)
                    || (key.is_opaque_upstream_state() && target.protocol != req.protocol)
                {
                    return Err(RouteError::new(
                        RouteErrorKind::StateConflict,
                        "upstream state token belongs to a different protocol",
                    ));
                }
                if let Some(prev) = &resolved_target {
                    if *prev != target {
                        return Err(RouteError::new(
                            RouteErrorKind::StateConflict,
                            "request references state tokens from different upstream models",
                        ));
                    }
                } else {
                    resolved_target = Some(target);
                }
            }
            AffinityLookup::Expired | AffinityLookup::Missing => {
                if key.is_opaque_upstream_state() {
                    return Err(RouteError::new(
                        RouteErrorKind::StateExpiredOrUnknown,
                        "upstream continuation state is missing or expired; resend portable history or start a new session",
                    ));
                }
                return Err(RouteError::new(
                    RouteErrorKind::StateExpiredOrUnknown,
                    "unfinished tool call affinity is missing or expired; finish the original tool round or start a new session",
                ));
            }
        }
    }

    if let Some(target) = &resolved_target {
        match req.alias {
            ModelAlias::Fast if target.tier != Tier::Flash => {
                return Err(RouteError::new(
                    RouteErrorKind::AffinityAliasConflict,
                    "manual alias 'fast' conflicts with upstream state owned by a flagship model",
                ));
            }
            ModelAlias::Strong if target.tier != Tier::Flagship => {
                return Err(RouteError::new(
                    RouteErrorKind::AffinityAliasConflict,
                    "manual alias 'strong' conflicts with upstream state owned by a flash model",
                ));
            }
            _ => {}
        }

        // Verify the pinned model still exists in config.
        let exists = config
            .models
            .iter()
            .any(|m| m.provider == target.provider && m.id == target.model_id)
            && config
                .provider_by_name(&target.provider)
                .is_some_and(|p| p.protocol == target.protocol);
        if !exists {
            return Err(RouteError::new(
                RouteErrorKind::StateExpiredOrUnknown,
                "the model bound to this upstream state is no longer configured",
            ));
        }
    }

    Ok(resolved_target)
}

/// Global auto controls must never move an existing continuation into a new
/// group (including one that does not contain the pinned model).
pub(crate) fn select_auto_continuation(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    protocols: &[Protocol],
) -> Result<Option<(RoutePlan, Protocol)>, RouteError> {
    if req.unestimable_for_budget && config.routing.max_request_cost_usd.is_some() {
        return Err(RouteError::new(
            RouteErrorKind::BudgetUnestimable,
            "cannot reliably estimate continuation cost while max_request_cost_usd is active",
        ));
    }
    resolve_affinity(config, affinity, req, protocols)?
        .map(|target| build_pinned_plan(config, req, &target).map(|plan| (plan, target.protocol)))
        .transpose()
}

pub(crate) fn build_pinned_plan(
    config: &Config,
    req: &RouteRequest,
    pinned: &AffinityTarget,
) -> Result<RoutePlan, RouteError> {
    let model = config
        .models
        .iter()
        .find(|m| m.provider == pinned.provider && m.id == pinned.model_id)
        .ok_or_else(|| {
            RouteError::new(
                RouteErrorKind::StateExpiredOrUnknown,
                "the model bound to this upstream state is no longer configured",
            )
        })?;

    let mut tracker = FilterFailureTracker::default();
    let candidate = evaluate_candidate(config, req, model, pinned.tier, &mut tracker)
        .ok_or_else(|| tracker.into_error(pinned.tier, req.alias, req))?;

    Ok(RoutePlan {
        audit: Default::default(),
        primary: candidate,
        fallbacks: Vec::new(), // Never fail over pinned state to a different model.
        target_tier: pinned.tier,
        reason_code: "state_affinity".to_string(),
        matched_rule: None,
        estimated_input_tokens: req.estimated_input_tokens,
        effective_max_output_tokens: req.effective_max_output_tokens,
    })
}

fn filter_tier_candidates(
    config: &Config,
    req: &RouteRequest,
    protocols: &[Protocol],
    tier: Tier,
    tracker: &mut FilterFailureTracker,
) -> Vec<(ResolvedCandidate, Protocol)> {
    let mut out = Vec::new();
    let models = config.effective_basic_tier_models(tier);
    // Legacy configurations retain their protocol preference. Explicit slots
    // honor the user's priority across all supported upstream protocols.
    if config.routing.basic_routing.is_none() {
        for &protocol in protocols {
            for model in &models {
                if config
                    .provider_by_name(&model.provider)
                    .is_some_and(|p| p.protocol == protocol)
                {
                    if let Some(candidate) = evaluate_candidate(config, req, model, tier, tracker) {
                        out.push((candidate, protocol));
                    }
                }
            }
        }
    } else {
        for model in models {
            let Some(provider) = config
                .provider_by_name(&model.provider)
                .filter(|p| protocols.contains(&p.protocol))
            else {
                continue;
            };
            if let Some(candidate) = evaluate_candidate(config, req, model, tier, tracker) {
                out.push((candidate, provider.protocol));
            }
        }
    }
    out
}

fn evaluate_candidate(
    config: &Config,
    req: &RouteRequest,
    model: &ModelConfig,
    tier: Tier,
    tracker: &mut FilterFailureTracker,
) -> Option<ResolvedCandidate> {
    if !capabilities_match(&model.capabilities, &req.required_capabilities) {
        tracker.had_capability_reject = true;
        return None;
    }

    let total_tokens = req
        .estimated_input_tokens
        .saturating_add(req.effective_max_output_tokens);
    if req.effective_max_output_tokens > model.max_output_tokens
        || total_tokens > model.context_window
    {
        tracker.had_context_reject = true;
        tracker.best_context_window = Some(
            tracker
                .best_context_window
                .map_or(model.context_window, |prev| prev.max(model.context_window)),
        );
        tracker.best_max_output_tokens = Some(
            tracker
                .best_max_output_tokens
                .map_or(model.max_output_tokens, |prev| {
                    prev.max(model.max_output_tokens)
                }),
        );
        return None;
    }

    let pricing = model.complete_pricing();
    let estimated_cost_usd = pricing.map(|(in_p, out_p)| {
        compute_cost_usd(
            req.estimated_input_tokens,
            req.effective_max_output_tokens,
            in_p,
            out_p,
        )
    });

    if let Some(cap) = config.routing.max_request_cost_usd {
        match estimated_cost_usd {
            Some(est) if est <= cap => {}
            Some(_) => {
                tracker.had_budget_reject = true;
                return None;
            }
            None => {
                // Missing price must NEVER be treated as zero when budget cap is enabled.
                tracker.had_budget_reject = true;
                return None;
            }
        }
    }

    Some(ResolvedCandidate {
        provider: model.provider.clone(),
        model_id: model.id.clone(),
        tier,
        reasoning_effort: model.reasoning_effort,
        estimated_cost_usd,
        input_price_per_million_usd: pricing.map(|(i, _)| i),
        output_price_per_million_usd: pricing.map(|(_, o)| o),
        cache_read_price_per_million_usd: model.cache_read_price_per_million_usd,
        cache_write_price_per_million_usd: model.cache_write_price_per_million_usd,
    })
}

fn capabilities_match(avail: &crate::config::Capabilities, req: &RequiredCapabilities) -> bool {
    (!req.text || avail.text)
        && (!req.function_tools || avail.function_tools)
        && (!req.images || avail.images)
        && (!req.structured_output || avail.structured_output)
        && (!req.upstream_state || avail.upstream_state)
}

fn finalize_plan(
    config: &Config,
    req: &RouteRequest,
    target_tier: Tier,
    reason_code: String,
    mut candidates: Vec<(ResolvedCandidate, Protocol)>,
) -> (RoutePlan, Protocol) {
    let (primary, protocol) = candidates.remove(0);
    let allowed_cross: HashSet<&str> = config
        .routing
        .cross_provider_fallback_destinations
        .iter()
        .map(|s| s.as_str())
        .collect();

    let fallbacks = candidates
        .into_iter()
        // Pre-dispatch failover reuses the selected wire and request body.
        .filter_map(|(candidate, wire)| (wire == protocol).then_some(candidate))
        .filter(|c| c.provider == primary.provider || allowed_cross.contains(c.provider.as_str()))
        .take(config.routing.max_connect_retries)
        .collect();

    (
        RoutePlan {
            audit: Default::default(),
            primary,
            fallbacks,
            target_tier,
            reason_code,
            matched_rule: None,
            estimated_input_tokens: req.estimated_input_tokens,
            effective_max_output_tokens: req.effective_max_output_tokens,
        },
        protocol,
    )
}

#[derive(Default)]
struct FilterFailureTracker {
    had_capability_reject: bool,
    had_context_reject: bool,
    had_budget_reject: bool,
    best_context_window: Option<u64>,
    best_max_output_tokens: Option<u64>,
}

impl FilterFailureTracker {
    fn has_any_reject(&self) -> bool {
        self.had_capability_reject || self.had_context_reject || self.had_budget_reject
    }

    fn into_error(self, tier: Tier, alias: ModelAlias, req: &RouteRequest) -> RouteError {
        if self.had_budget_reject && !self.had_capability_reject && !self.had_context_reject {
            return RouteError::new(
                RouteErrorKind::BudgetLimit,
                format!("no {tier} candidate satisfies max_request_cost_usd for alias '{alias}'"),
            );
        }
        if self.had_capability_reject && !self.had_context_reject && !self.had_budget_reject {
            return RouteError::new(
                RouteErrorKind::UnsupportedCapability,
                format!(
                    "no {tier} candidate supports all requested capabilities for alias '{alias}'"
                ),
            );
        }
        if self.had_context_reject && !self.had_capability_reject && !self.had_budget_reject {
            let total_tokens = req
                .estimated_input_tokens
                .saturating_add(req.effective_max_output_tokens);
            let limits_suffix = match (self.best_context_window, self.best_max_output_tokens) {
                (Some(best_ctx), Some(best_out)) => format!(
                    " (estimated_input={}, max_output={}, total={}; max configured limits: context_window={}, max_output_tokens={})",
                    req.estimated_input_tokens,
                    req.effective_max_output_tokens,
                    total_tokens,
                    best_ctx,
                    best_out
                ),
                _ => String::new(),
            };
            return RouteError::new(
                RouteErrorKind::ContextLimit,
                format!(
                    "no {tier} candidate fits the requested context/output token limits for alias '{alias}'{limits_suffix}"
                ),
            );
        }
        RouteError::new(
            RouteErrorKind::NoQualifiedCandidate,
            format!("no qualified {tier} candidate available for alias '{alias}'"),
        )
    }
}

/// Picks the upstream wire protocol for an inbound Chat Completions request./// Within a tier, Chat prefers Responses and Messages prefers its native wire.
/// Models on the same wire retain TOML declaration order.
pub fn select_chat_route(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    mode_override: RuntimeModeOverride,
) -> Result<(RoutePlan, Protocol), RouteError> {
    select_chat_route_for_model(config, affinity, req, mode_override, req.alias.as_str())
}

pub fn select_chat_route_for_model(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    mode_override: RuntimeModeOverride,
    requested_model: &str,
) -> Result<(RoutePlan, Protocol), RouteError> {
    select_chat_route_for_model_with_health(
        config,
        affinity,
        req,
        mode_override,
        requested_model,
        None,
    )
}

pub fn select_chat_route_for_model_with_health(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    mode_override: RuntimeModeOverride,
    requested_model: &str,
    health: Option<&crate::routing::health::ProviderHealthTracker>,
) -> Result<(RoutePlan, Protocol), RouteError> {
    select_chat_route_for_model_with_runtime(
        config,
        affinity,
        req,
        mode_override,
        requested_model,
        health,
        None,
    )
}

pub fn select_chat_route_for_model_with_runtime(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    mode_override: RuntimeModeOverride,
    requested_model: &str,
    health: Option<&crate::routing::health::ProviderHealthTracker>,
    bandit: Option<&crate::routing::bandit::BanditRouter>,
) -> Result<(RoutePlan, Protocol), RouteError> {
    let protocols: &[_] = if req.required_capabilities.structured_output {
        &[Protocol::Responses] // Chat JSON format is not rendered onto Messages.
    } else {
        &[Protocol::Responses, Protocol::Messages]
    };
    select_for_model_protocols(
        config,
        affinity,
        req,
        mode_override,
        requested_model,
        protocols,
        RuntimeRoutingContext {
            health,
            bandit,
            request_id: None,
        },
    )
}

pub fn select_messages_route(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    mode_override: RuntimeModeOverride,
) -> Result<(RoutePlan, Protocol), RouteError> {
    select_messages_route_for_model(config, affinity, req, mode_override, req.alias.as_str())
}

pub fn select_messages_route_for_model(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    mode_override: RuntimeModeOverride,
    requested_model: &str,
) -> Result<(RoutePlan, Protocol), RouteError> {
    select_messages_route_for_model_with_health(
        config,
        affinity,
        req,
        mode_override,
        requested_model,
        None,
    )
}

pub fn select_messages_route_for_model_with_health(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    mode_override: RuntimeModeOverride,
    requested_model: &str,
    health: Option<&crate::routing::health::ProviderHealthTracker>,
) -> Result<(RoutePlan, Protocol), RouteError> {
    select_messages_route_for_model_with_runtime(
        config,
        affinity,
        req,
        mode_override,
        requested_model,
        health,
        None,
    )
}

pub fn select_messages_route_for_model_with_runtime(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    mode_override: RuntimeModeOverride,
    requested_model: &str,
    health: Option<&crate::routing::health::ProviderHealthTracker>,
    bandit: Option<&crate::routing::bandit::BanditRouter>,
) -> Result<(RoutePlan, Protocol), RouteError> {
    let protocols: &[_] = if req.required_capabilities.upstream_state {
        &[Protocol::Messages]
    } else {
        &[Protocol::Messages, Protocol::Responses]
    };
    select_for_model_protocols(
        config,
        affinity,
        req,
        mode_override,
        requested_model,
        protocols,
        RuntimeRoutingContext {
            health,
            bandit,
            request_id: None,
        },
    )
}

#[cfg(test)]
mod preview_tests {
    use super::*;

    #[test]
    fn chat_preview_uses_chat_selector_and_rejects_structured_messages_member() {
        use crate::config::{RouteGroup, RouteMember, RouteNoMatch};
        let mut config =
            Config::from_toml_str(include_str!("../../../../config.example.toml")).unwrap();
        let native = config
            .models
            .iter_mut()
            .find(|model| model.provider == "anthropic-messages-upstream")
            .unwrap();
        native.capabilities.structured_output = true;
        let native = RouteMember {
            provider: native.provider.clone(),
            id: native.id.clone(),
        };
        let other = &config.models[0];
        let other = RouteMember {
            provider: other.provider.clone(),
            id: other.id.clone(),
        };
        config.route_groups = vec![RouteGroup {
            hard_rules: Vec::new(),
            roles: Vec::new(),
            id: "preview".into(),
            name: "Preview".into(),
            description: String::new(),
            enabled: true,
            members: vec![native.clone(), other.clone()],
            default_member: native.clone(),
            default_fallbacks: Vec::new(),
            allow_member_fallback: false,
            on_no_match: RouteNoMatch::Default,
            classifier: None,
        }];
        config.validate_structure().unwrap();
        let affinity = AffinityStore::new(std::time::Duration::from_secs(60), 64);
        // Explicit inbound wins over the legacy protocol field.
        let mut input: PreviewRouteInput = serde_json::from_value(serde_json::json!({
            "inbound":"chat", "protocol":"responses", "requested_model":"route/preview", "user_text":"hello"
        })).unwrap();
        let preview = preview_route_decision(&config, &affinity, RuntimeModeOverride::Auto, &input);
        assert!(preview.ok, "{preview:?}");
        assert_eq!(preview.selected_model.as_deref(), Some(native.id.as_str()));
        input.require_structured_output = true;
        let rejected =
            preview_route_decision(&config, &affinity, RuntimeModeOverride::Auto, &input);
        assert!(!rejected.ok);
        assert_eq!(rejected.reason_code, "unsupported_protocol");
        assert_eq!(rejected.route_group.as_deref(), Some("preview"));
        assert_eq!(
            rejected.selected_provider.as_deref(),
            Some(native.provider.as_str())
        );
        assert_eq!(rejected.selected_model.as_deref(), Some(native.id.as_str()));
        config.route_groups[0].default_member = other.clone();
        let responses =
            preview_route_decision(&config, &affinity, RuntimeModeOverride::Auto, &input);
        assert!(responses.ok, "{responses:?}");
        assert_eq!(responses.selected_model.as_deref(), Some(other.id.as_str()));
        input.inbound = None;
        input.require_structured_output = false;
        config.route_groups[0].default_member = native;
        let legacy = preview_route_decision(&config, &affinity, RuntimeModeOverride::Auto, &input);
        assert!(!legacy.ok);
        assert_eq!(legacy.reason_code, "unsupported_protocol");
        input.inbound = Some(PreviewInbound::Messages);
        assert!(preview_route_decision(&config, &affinity, RuntimeModeOverride::Auto, &input).ok);
    }
}
