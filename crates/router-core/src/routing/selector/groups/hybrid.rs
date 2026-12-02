//! Shared request-scoped hybrid preparation and final eligibility checks.
use super::*;
use crate::affinity::AffinityTarget;
use crate::routing::classifier::hybrid::{classifier_gate, ClassifierGate, RemoteOutcome};
use crate::routing::hybrid::{
    decide_hybrid_local, HybridBinding, HybridLocalOutcome, HybridMemberEligibility,
    HybridPreflight, HybridStage,
};
use crate::routing::{PreviewRouteResult, RoutingAudit};
use std::collections::HashSet;
use std::time::Instant;

type MemberCheck = (
    RouteMember,
    Result<(ResolvedCandidate, Protocol), RouteError>,
);

struct SelectionRequest<'a> {
    member: &'a RouteMember,
    fallbacks: &'a [RouteMember],
    rule: Option<&'a str>,
    reason: &'a str,
    reserved_cost: f64,
    already_fallback: bool,
}

pub(crate) struct PreparedHybrid {
    pub req: RouteRequest,
    pub local: HybridLocalOutcome,
    pub eligible: Vec<(RouteMember, ResolvedCandidate)>,
    checks: Vec<MemberCheck>,
    binding_error: Option<RouteError>,
    pinned: Option<AffinityTarget>,
    started: Instant,
}

// Only finite, code-defined enums are passed here.
fn label(value: impl std::fmt::Debug) -> String {
    let mut result = String::new();
    for (i, c) in format!("{value:?}").chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            result.push('_');
        }
        result.extend(c.to_lowercase());
    }
    result
}

pub(crate) fn prepare_hybrid(
    config: &Config,
    affinity: &AffinityStore,
    req: &RouteRequest,
    group: &RouteGroup,
    protocols: &[Protocol],
) -> PreparedHybrid {
    let started = Instant::now();
    let mut req = req.clone();
    req.alias = ModelAlias::Auto;
    let binding = resolve_affinity(config, affinity, &req, protocols);
    let (pinned, binding_error, binding) = match binding {
        Ok(Some(target)) => {
            let member = RouteMember {
                provider: target.provider.clone(),
                id: target.model_id.clone(),
            };
            (Some(target), None, HybridBinding::Bound(member))
        }
        Ok(None) => (None, None, HybridBinding::Unbound),
        Err(error) => (
            None,
            Some(error.clone()),
            HybridBinding::Rejected(error.kind),
        ),
    };
    let checks: Vec<_> = group
        .members
        .iter()
        .map(|member| {
            let result =
                strict_preflight(config, &req, group, member, "protection", protocols, 0.0);
            (member.clone(), result)
        })
        .collect();
    let eligible = checks
        .iter()
        .filter_map(|(member, result)| {
            result
                .as_ref()
                .ok()
                .map(|(candidate, _)| (member.clone(), candidate.clone()))
        })
        .collect();
    let preflight = HybridPreflight {
        binding,
        members: checks
            .iter()
            .map(|(member, result)| HybridMemberEligibility {
                member: member.clone(),
                rejection: result.as_ref().err().map(|error| error.kind.clone()),
            })
            .collect(),
        max_request_cost_usd: config.routing.max_request_cost_usd,
        difficulty_policy: config.routing.difficulty_policy,
    };
    // The only hard-rule/role pass for this request.
    let local = decide_hybrid_local(group, &req, &preflight);
    PreparedHybrid {
        req,
        local,
        eligible,
        checks,
        binding_error,
        pinned,
        started,
    }
}

pub(crate) fn hybrid_gate(
    config: &Config,
    group: &RouteGroup,
    prepared: &PreparedHybrid,
) -> ClassifierGate {
    match &prepared.local {
        HybridLocalOutcome::Undecided { meta, .. } if !meta.skip_remote_classifier => {
            classifier_gate(config, group, &prepared.req, &prepared.eligible)
        }
        _ => ClassifierGate::Skipped("classifier_not_needed"),
    }
}

pub(crate) fn finish_hybrid_semantic(
    config: &Config,
    group: &RouteGroup,
    protocols: &[Protocol],
    prepared: &PreparedHybrid,
    hit: &crate::routing::semantic::SemanticMatch,
) -> Result<(RoutePlan, Protocol), RouteError> {
    use crate::routing::semantic::SemanticMatchSource;
    let (layer, reason, rule, matched_role) = match &hit.source {
        SemanticMatchSource::Memory { .. } => (
            "semantic_memory",
            "semantic_memory_hit",
            "semantic_memory",
            None,
        ),
        SemanticMatchSource::RolePrototype { role_id } => (
            "semantic_role",
            "semantic_role_matched",
            role_id.as_str(),
            Some(role_id.clone()),
        ),
    };
    let mut audit = RoutingAudit {
        decision_layer: Some(layer.into()),
        decision_reason: Some(reason.into()),
        matched_role,
        classifier_invoked: Some(false),
        used_fallback: Some(false),
        ..Default::default()
    };
    let result = build_selection(
        config,
        group,
        protocols,
        &prepared.req,
        SelectionRequest {
            member: &hit.target,
            fallbacks: &group.default_fallbacks,
            rule: Some(rule),
            reason: layer,
            reserved_cost: 0.0,
            already_fallback: false,
        },
    );
    audit.routing_duration_us =
        Some(prepared.started.elapsed().as_micros().min(u64::MAX as u128) as u64);
    match result {
        Ok((mut plan, protocol)) => {
            if plan.reason_code.ends_with(":fallback") {
                audit.used_fallback = Some(true);
            }
            plan.audit = audit;
            Ok((plan, protocol))
        }
        Err(mut error) => {
            error.audit = Box::new(audit);
            Err(error)
        }
    }
}

pub(crate) fn finish_hybrid(
    config: &Config,
    group: &RouteGroup,
    protocols: &[Protocol],
    prepared: &PreparedHybrid,
    remote: RemoteOutcome,
) -> Result<(RoutePlan, Protocol), RouteError> {
    let meta = prepared.local.meta();
    let mut audit = RoutingAudit {
        decision_layer: Some(label(meta.stage)),
        matched_role: meta.role_id.clone(),
        classifier_invoked: Some(remote.invoked),
        used_fallback: Some(false),
        ..Default::default()
    };
    let rule = meta.rule_id.as_deref();
    let result = (|| match &prepared.local {
        HybridLocalOutcome::Rejected {
            reason,
            error_kind,
            primary_member,
            ..
        } => {
            audit.decision_reason = Some(label(*reason));
            let error = prepared
                .binding_error
                .clone()
                .or_else(|| {
                    primary_member.as_ref().and_then(|member| {
                        prepared
                            .checks
                            .iter()
                            .find(|(m, _)| m == member)
                            .and_then(|(_, check)| check.as_ref().err().cloned())
                    })
                })
                .unwrap_or_else(|| {
                    let mut error = RouteError::new(
                        error_kind.clone(),
                        "hybrid routing protection rejected the request",
                    );
                    if let Some(member) = primary_member {
                        error = error.with_selected_member(member);
                    }
                    error
                });
            Err(error.with_route_match(&group.id, rule))
        }
        HybridLocalOutcome::Selected {
            primary_member,
            member,
            fallback_members,
            ..
        } => {
            audit.decision_reason = Some(
                match meta.stage {
                    HybridStage::Protection => "binding_reused",
                    HybridStage::HardRule => "hard_rule_matched",
                    HybridStage::LocalRole => "local_role_selected",
                }
                .into(),
            );
            if let Some(target) = &prepared.pinned {
                return build_pinned_plan(config, &prepared.req, target)
                    .map(|plan| (plan, target.protocol));
            }
            audit.used_fallback = Some(primary_member != member);
            build_selection(
                config,
                group,
                protocols,
                &prepared.req,
                SelectionRequest {
                    member,
                    fallbacks: fallback_members,
                    rule,
                    reason: audit.decision_reason.as_deref().unwrap(),
                    reserved_cost: 0.0,
                    already_fallback: primary_member != member,
                },
            )
        }
        HybridLocalOutcome::Undecided { .. } => {
            if let Some(failure) = remote.failure {
                audit.decision_layer = Some("remote_classifier".into());
                audit.decision_reason = Some("classifier_failed".into());
                if group
                    .classifier
                    .as_ref()
                    .is_some_and(|c| c.on_error == crate::config::ClassifierFallback::Reject)
                {
                    return Err(RouteError::new(RouteErrorKind::ClassifierFailed, failure)
                        .with_route_match(&group.id, Some("llm_classifier")));
                }
            }
            if let Some(member) = &remote.member {
                audit.decision_layer = Some("remote_classifier".into());
                audit.decision_reason = Some("classifier_selected".into());
                return build_selection(
                    config,
                    group,
                    protocols,
                    &prepared.req,
                    SelectionRequest {
                        member,
                        fallbacks: &group.default_fallbacks,
                        rule: Some("llm_classifier"),
                        reason: "llm",
                        reserved_cost: remote.reserved_cost,
                        already_fallback: false,
                    },
                );
            }
            audit.decision_layer = Some("no_match".into());
            audit.decision_reason = Some(remote.reason.unwrap_or("unrecognized_default").into());
            if group.on_no_match == RouteNoMatch::Reject {
                return Err(RouteError::new(
                    RouteErrorKind::NoQualifiedCandidate,
                    "hybrid routing undecided and on_no_match is reject",
                )
                .with_route_match(&group.id, None));
            }
            build_selection(
                config,
                group,
                protocols,
                &prepared.req,
                SelectionRequest {
                    member: &group.default_member,
                    fallbacks: &group.default_fallbacks,
                    rule: Some("default"),
                    reason: "unrecognized_default",
                    reserved_cost: remote.reserved_cost,
                    already_fallback: false,
                },
            )
        }
    })();
    audit.routing_duration_us =
        Some(prepared.started.elapsed().as_micros().min(u64::MAX as u128) as u64);
    match result {
        Ok((mut plan, protocol)) => {
            if plan.reason_code.ends_with(":fallback") {
                audit.used_fallback = Some(true);
            }
            plan.audit = audit;
            Ok((plan, protocol))
        }
        Err(mut error) => {
            error.audit = Box::new(audit);
            Err(error)
        }
    }
}

fn strict_preflight(
    config: &Config,
    req: &RouteRequest,
    group: &RouteGroup,
    member: &RouteMember,
    rule: &str,
    protocols: &[Protocol],
    reserved_cost: f64,
) -> Result<(ResolvedCandidate, Protocol), RouteError> {
    let candidate = preflight_member(config, req, group, member, rule, protocols)?;
    if let Some(cap) = config.routing.max_request_cost_usd {
        let fail = |kind| {
            RouteError::new(
                kind,
                "hybrid request cost exceeds the remaining budget or cannot be estimated",
            )
            .with_route_match(&group.id, Some(rule))
            .with_selected_member(member)
        };
        let cost = crate::routing::classifier::hybrid::business_cost(&candidate.0, req)
            .ok_or_else(|| fail(RouteErrorKind::BudgetUnestimable))?;
        if cost + reserved_cost > cap {
            return Err(fail(RouteErrorKind::BudgetLimit));
        }
    }
    Ok(candidate)
}

fn build_selection(
    config: &Config,
    group: &RouteGroup,
    protocols: &[Protocol],
    req: &RouteRequest,
    selection: SelectionRequest<'_>,
) -> Result<(RoutePlan, Protocol), RouteError> {
    let rule_name = selection.rule.unwrap_or(selection.reason);
    let primary = strict_preflight(
        config,
        req,
        group,
        selection.member,
        rule_name,
        protocols,
        selection.reserved_cost,
    );
    let mut candidates = Vec::new();
    let mut seen = HashSet::from([selection.member]);
    if group.allow_member_fallback {
        for fallback in selection.fallbacks.iter().take(MAX_ROUTE_FALLBACKS) {
            if seen.insert(fallback) {
                if let Ok(candidate) = strict_preflight(
                    config,
                    req,
                    group,
                    fallback,
                    rule_name,
                    protocols,
                    selection.reserved_cost,
                ) {
                    candidates.push(candidate);
                }
            }
        }
    }
    let used_fallback = selection.already_fallback || primary.is_err();
    match primary {
        Ok(primary) => candidates.insert(0, primary),
        Err(error) if candidates.is_empty() => return Err(error),
        Err(_) => {}
    }
    let reason = format!(
        "group:{}:{}{}",
        group.id,
        selection.reason,
        if used_fallback { ":fallback" } else { "" }
    );
    let (mut plan, wire) = finalize_plan(config, req, candidates[0].0.tier, reason, candidates);
    plan.matched_rule = selection.rule.map(str::to_string);
    Ok((plan, wire))
}

pub(crate) fn preview_hybrid(
    config: &Config,
    group: &RouteGroup,
    protocols: &[Protocol],
    prepared: &PreparedHybrid,
) -> PreviewRouteResult {
    let evidence = prepared
        .local
        .meta()
        .evidence
        .iter()
        .map(|e| label(*e))
        .collect();
    let shadowed = prepared.local.meta().shadowed_rules.clone();
    let gate = hybrid_gate(config, group, prepared);
    let classifier_skip_reason = match &gate {
        ClassifierGate::Skipped(reason) => Some((*reason).to_string()),
        ClassifierGate::Ready(_) => None,
    };
    let mut preview = match gate {
        ClassifierGate::Ready(_) => PreviewRouteResult {
            ok: true,
            reason_code: "pending_remote_classifier".into(),
            decision_layer: Some("remote_classifier".into()),
            decision_reason: Some("pending_remote_classifier".into()),
            pending_remote_classifier: Some(true),
            classifier_invoked: Some(false),
            classifier_notice: Some("真实请求将询问分类器".into()),
            ..Default::default()
        },
        ClassifierGate::Skipped(reason) => {
            match finish_hybrid(
                config,
                group,
                protocols,
                prepared,
                RemoteOutcome::skipped(reason),
            ) {
                Ok((plan, _)) => PreviewRouteResult {
                    ok: true,
                    target_tier: Some(plan.target_tier),
                    selected_model: Some(plan.primary.model_id),
                    selected_provider: Some(plan.primary.provider),
                    reason_code: plan.reason_code,
                    estimated_cost_usd: plan.primary.estimated_cost_usd,
                    matched_rule: plan.matched_rule,
                    decision_layer: plan.audit.decision_layer,
                    matched_role: plan.audit.matched_role,
                    decision_reason: plan.audit.decision_reason,
                    classifier_invoked: plan.audit.classifier_invoked,
                    used_fallback: plan.audit.used_fallback,
                    routing_duration_us: plan.audit.routing_duration_us,
                    ..Default::default()
                },
                Err(error) => PreviewRouteResult {
                    reason_code: error.kind.code().into(),
                    error_message: Some(error.message),
                    selected_model: error.selected_member.as_ref().map(|m| m.id.clone()),
                    selected_provider: error.selected_member.as_ref().map(|m| m.provider.clone()),
                    matched_rule: error.matched_rule,
                    decision_layer: error.audit.decision_layer,
                    matched_role: error.audit.matched_role,
                    decision_reason: error.audit.decision_reason,
                    classifier_invoked: error.audit.classifier_invoked,
                    used_fallback: error.audit.used_fallback,
                    routing_duration_us: error.audit.routing_duration_us,
                    ..Default::default()
                },
            }
        }
    };
    if let HybridLocalOutcome::Undecided { reason, .. } = &prepared.local {
        preview.local_undecided_reason = Some(label(*reason));
    }
    preview.classifier_skip_reason = classifier_skip_reason;
    preview.route_group = Some(group.id.clone());
    preview.evidence_summary = Some(evidence);
    preview.shadowed_rules = Some(shadowed);
    preview.pending_remote_classifier.get_or_insert(false);
    preview
}
