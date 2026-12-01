pub(crate) mod hybrid;

use crate::affinity::AffinityStore;
use crate::config::{
    Config, ModelAlias, Protocol, RouteGroup, RouteMember, RouteNoMatch, Tier, MAX_ROUTE_FALLBACKS,
};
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
    let prepared = hybrid::prepare_hybrid(config, affinity, req, group, protocols);
    // Synchronous selectors never perform IO. Preview exposes a ready gate
    // as pending instead of calling this deterministic fallback path.
    let reason = match hybrid::hybrid_gate(config, group, &prepared) {
        crate::routing::classifier::hybrid::ClassifierGate::Skipped(reason) => reason,
        crate::routing::classifier::hybrid::ClassifierGate::Ready(_) => "pending_remote_classifier",
    };
    hybrid::finish_hybrid(
        config,
        group,
        protocols,
        &prepared,
        crate::routing::classifier::hybrid::RemoteOutcome::skipped(reason),
    )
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
