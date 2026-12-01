use std::collections::HashSet;
pub(crate) mod hybrid;

use crate::affinity::AffinityStore;
use crate::config::{
    Config, DifficultyPolicy, ModelAlias, Protocol, RouteCondition, RouteDifficulty, RouteGroup,
    RouteMatchMode, RouteMember, RouteNoMatch, RouteRule, Tier, MAX_ROUTE_FALLBACKS,
};
use crate::routing::classifier::ClassifierDecision;
use crate::routing::{ResolvedCandidate, RouteError, RouteErrorKind, RoutePlan, RouteRequest};

use super::{
    build_pinned_plan, evaluate_candidate, finalize_plan, resolve_affinity, FilterFailureTracker,
};

pub(super) fn select_group_for_protocols(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    group: &RouteGroup,
    protocols: &[Protocol],
) -> Result<(RoutePlan, Protocol), RouteError> {
    if group.strategy == crate::config::RouteGroupStrategy::HybridV1 {
        let prepared = hybrid::prepare_hybrid(config, affinity, req, group, protocols);
        // Synchronous selectors never perform IO. Preview exposes a ready gate
        // as pending instead of calling this deterministic fallback path.
        let reason = match hybrid::hybrid_gate(config, group, &prepared) {
            crate::routing::classifier::hybrid::ClassifierGate::Skipped(reason) => reason,
            crate::routing::classifier::hybrid::ClassifierGate::Ready(_) => {
                "pending_remote_classifier"
            }
        };
        return hybrid::finish_hybrid(
            config,
            group,
            protocols,
            &prepared,
            crate::routing::classifier::hybrid::RemoteOutcome::skipped(reason),
        );
    }
    select_group_with_classification(
        config,
        affinity,
        req,
        group,
        protocols,
        &ClassifierDecision::Deterministic,
    )
}

pub(crate) fn has_matching_rule(
    group: &RouteGroup,
    req: &RouteRequest,
    difficulty_policy: DifficultyPolicy,
) -> bool {
    group
        .rules
        .iter()
        .any(|rule| rule_matches(rule, req, difficulty_policy))
}

pub(crate) fn select_group_with_classification(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    group: &RouteGroup,
    protocols: &[Protocol],
    classification: &ClassifierDecision,
) -> Result<(RoutePlan, Protocol), RouteError> {
    // A group is not a tier alias; preserve native state/protocol/expiry checks.
    let mut req = req.clone();
    req.alias = ModelAlias::Auto;
    let pinned = resolve_affinity(config, affinity, &req, protocols)
        .map_err(|error| error.with_route_match(&group.id, None))?;
    if let Some(target) = &pinned {
        if !group.contains_member(&target.provider, &target.model_id) {
            return Err(RouteError::new(
                RouteErrorKind::StateConflict,
                format!("route group '{}' does not contain the model bound to this upstream state; start a new session or use its original route", group.id),
            )
            .with_route_match(&group.id, None));
        }
    }
    if !group.enabled {
        return Err(RouteError::new(
            RouteErrorKind::NoQualifiedCandidate,
            format!("route group '{}' is disabled", group.id),
        )
        .with_route_match(&group.id, None));
    }
    if req.unestimable_for_budget && config.routing.max_request_cost_usd.is_some() {
        return Err(RouteError::new(
            RouteErrorKind::BudgetUnestimable,
            format!("route group '{}': cannot reliably estimate request input cost while max_request_cost_usd is active", group.id),
        )
        .with_route_match(&group.id, None));
    }
    if let Some(target) = pinned {
        let plan = build_pinned_plan(config, &req, &target)
            .map_err(|error| error.with_route_match(&group.id, None))?;
        // Affinity bypasses every rule and fallback, even when explicitly enabled.
        return Ok((plan, target.protocol));
    }

    let matched = group
        .rules
        .iter()
        .find(|rule| rule_matches(rule, &req, config.routing.difficulty_policy));
    // LLM decisions use only the explicit group-wide default fallback list,
    // excluding the chosen primary. Never infer a tier or take unlisted members.
    let (member, fallbacks, matched_rule) = match (classification, matched) {
        (ClassifierDecision::Member(member), _) => {
            (member, &group.default_fallbacks, "llm_classifier")
        }
        (_, Some(rule)) => (&rule.target, &rule.fallback_members, rule.id.as_str()),
        // Classifier failure falls back to the existing deterministic policy,
        // never to an unconditional default that bypasses on_no_match=reject.
        (_, None) if group.on_no_match == RouteNoMatch::Default => {
            (&group.default_member, &group.default_fallbacks, "default")
        }
        _ => {
            return Err(RouteError::new(
                RouteErrorKind::NoQualifiedCandidate,
                format!(
                    "route group '{}': no rule matched and on_no_match is reject",
                    group.id
                ),
            )
            .with_route_match(&group.id, None))
        }
    };
    let primary = preflight_member(config, &req, group, member, matched_rule, protocols);
    let reason = format!(
        "group:{}:{}",
        group.id,
        if matches!(classification, ClassifierDecision::Member(_)) {
            "llm"
        } else {
            matched_rule
        }
    );
    let tag_match = |(mut plan, wire): (RoutePlan, Protocol)| {
        plan.matched_rule = Some(matched_rule.to_string());
        (plan, wire)
    };
    if !group.allow_member_fallback {
        let (primary, wire) = primary?;
        return Ok(tag_match(finalize_plan(
            config,
            &req,
            primary.tier,
            reason,
            vec![(primary, wire)],
        )));
    }

    // Only explicitly listed, distinct group members can enter the chain. Keep
    // the primary's detailed error if none qualifies; never use tier candidates.
    let mut seen = HashSet::from([member]);
    let mut candidates = Vec::new();
    for fallback in fallbacks.iter().take(MAX_ROUTE_FALLBACKS) {
        if seen.insert(fallback) {
            if let Ok(candidate) =
                preflight_member(config, &req, group, fallback, matched_rule, protocols)
            {
                candidates.push(candidate);
            }
        }
    }
    let reason = match primary {
        Ok(primary) => {
            candidates.insert(0, primary);
            reason
        }
        Err(error) => {
            if candidates.is_empty() {
                return Err(error);
            }
            format!("{reason}:fallback")
        }
    };
    // Reuse the existing same-wire, authorized cross-provider, retry-cap filter.
    Ok(tag_match(finalize_plan(
        config,
        &req,
        candidates[0].0.tier,
        reason,
        candidates,
    )))
}

fn preflight_member(
    config: &Config,
    req: &RouteRequest,
    group: &RouteGroup,
    member: &RouteMember,
    matched_rule: &str,
    protocols: &[Protocol],
) -> Result<(ResolvedCandidate, Protocol), RouteError> {
    // Saved configs are validated; defend programmatically constructed groups too.
    let fail = |kind, message| {
        RouteError::new(kind, message)
            .with_route_match(&group.id, Some(matched_rule))
            .with_selected_member(member)
    };
    if !group.contains_member(&member.provider, &member.id) {
        return Err(fail(
            RouteErrorKind::NoQualifiedCandidate,
            format!(
                "route group '{}': selected target is not a member",
                group.id
            ),
        ));
    }
    let model = config
        .models
        .iter()
        .find(|model| model.provider == member.provider && model.id == member.id)
        .ok_or_else(|| {
            fail(
                RouteErrorKind::NoQualifiedCandidate,
                format!(
                    "route group '{}': selected member is no longer configured",
                    group.id
                ),
            )
        })?;
    let provider = config.provider_by_name(&model.provider).ok_or_else(|| {
        fail(
            RouteErrorKind::NoQualifiedCandidate,
            format!(
                "route group '{}': selected member provider is no longer configured",
                group.id
            ),
        )
    })?;
    if !protocols.contains(&provider.protocol) {
        return Err(fail(RouteErrorKind::UnsupportedProtocol, format!(
            "route group '{}' member '{}/{}' uses {} and cannot serve this inbound endpoint or its required signals",
            group.id, member.provider, member.id, provider.protocol
        )));
    }
    let mut tracker = FilterFailureTracker::default();
    let tier = model.tier.unwrap_or(Tier::Flagship);
    let candidate =
        evaluate_candidate(config, req, model, tier, &mut tracker).ok_or_else(|| {
            let mut error = tracker.into_error(tier, req.alias, req);
            error.message = format!(
                "route group '{}' member '{}/{}': {}",
                group.id, member.provider, member.id, error.message
            );
            error
                .with_route_match(&group.id, Some(matched_rule))
                .with_selected_member(member)
        })?;
    Ok((candidate, provider.protocol))
}

fn rule_matches(rule: &RouteRule, req: &RouteRequest, difficulty_policy: DifficultyPolicy) -> bool {
    if rule.conditions.is_empty() {
        return false;
    }
    match rule.match_mode {
        RouteMatchMode::Any => rule
            .conditions
            .iter()
            .any(|condition| condition_matches(condition, req, difficulty_policy)),
        RouteMatchMode::All => rule
            .conditions
            .iter()
            .all(|condition| condition_matches(condition, req, difficulty_policy)),
    }
}

fn condition_matches(
    condition: &RouteCondition,
    req: &RouteRequest,
    difficulty_policy: DifficultyPolicy,
) -> bool {
    match condition {
        RouteCondition::Keywords { keywords } => {
            let latest = req.difficulty.latest_user_text.to_lowercase();
            keywords.iter().any(|keyword| {
                !keyword.trim().is_empty() && latest.contains(&keyword.to_lowercase())
            })
        }
        // This new condition is rejected in legacy rules by config validation.
        RouteCondition::ActionObject { .. } => false,
        RouteCondition::HasImages => req.required_capabilities.images,
        RouteCondition::InputLength { min, max } => {
            let length = req.difficulty.latest_user_text.chars().count() as u64;
            min.is_none_or(|min| length >= min) && max.is_none_or(|max| length <= max)
        }
        RouteCondition::ToolError => {
            let signals_only = crate::routing::DifficultyInput {
                tool_results: req.difficulty.tool_results.clone(),
                ..Default::default()
            };
            super::assess_difficulty_with_policy(&signals_only, difficulty_policy).reason_code
                == "tool_replan"
        }
        RouteCondition::StructuredOutput => req.required_capabilities.structured_output,
        RouteCondition::Difficulty { difficulty } => {
            let decision = super::assess_difficulty_with_policy(&req.difficulty, difficulty_policy);
            match difficulty {
                RouteDifficulty::Simple => decision.tier == Tier::Flash,
                RouteDifficulty::Complex => decision.tier == Tier::Flagship,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::{DifficultyInput, RequiredCapabilities};
    use std::time::Duration;

    #[test]
    fn classifier_failure_cannot_bypass_no_match_rejection() {
        let config = Config::from_toml_str(include_str!("../../../examples/mock.toml")).unwrap();
        let members: Vec<_> = config.models[..2]
            .iter()
            .map(|model| RouteMember {
                provider: model.provider.clone(),
                id: model.id.clone(),
            })
            .collect();
        let group = RouteGroup {
            strategy: Default::default(),
            hard_rules: Vec::new(),
            roles: Vec::new(),
            legacy_snapshot: None,
            id: "work".into(),
            name: "Work".into(),
            description: String::new(),
            enabled: true,
            default_member: members[0].clone(),
            members,
            rules: Vec::new(),
            default_fallbacks: Vec::new(),
            allow_member_fallback: false,
            on_no_match: RouteNoMatch::Reject,
            member_responsibilities: Vec::new(),
            classifier: None,
        };
        let req = RouteRequest {
            protocol: Protocol::Responses,
            alias: ModelAlias::Auto,
            required_capabilities: RequiredCapabilities {
                text: true,
                ..Default::default()
            },
            estimated_input_tokens: 64,
            effective_max_output_tokens: 128,
            unestimable_for_budget: false,
            affinity_keys: Vec::new(),
            has_portable_history: false,
            difficulty: DifficultyInput::default(),
        };
        let affinity = AffinityStore::new(Duration::from_secs(60), 16);
        let error = select_group_with_classification(
            &config,
            &affinity,
            &req,
            &group,
            &[Protocol::Responses],
            &ClassifierDecision::Fallback,
        )
        .unwrap_err();
        assert_eq!(error.kind, RouteErrorKind::NoQualifiedCandidate);
        assert!(error.message.contains("on_no_match is reject"));
        assert_eq!(error.route_group.as_deref(), Some("work"));
    }
}
