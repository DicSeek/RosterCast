//! Inert local-only regression checks for route-group role examples.
//! No IO, config persistence, gateway reload, affinity writes or learning takes place here.
use serde::{Deserialize, Serialize};

use super::{
    selector::preview_route_decision, PreviewRouteInput, PreviewRouteResult, RuntimeModeOverride,
};
use crate::affinity::AffinityStore;
use crate::config::{Config, RouteGroup, RouteMember};

fn config_for_group(config: &Config, group: &RouteGroup) -> Config {
    let mut isolated = config.clone();
    isolated.route_groups.retain(|g| g.id != group.id);
    isolated.route_groups.push(group.clone());
    isolated
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExampleExpectation {
    Positive,
    Negative,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RouteExampleCheck {
    pub role_id: String,
    pub expectation: ExampleExpectation,
    pub example_index: usize,
    pub expected_member: RouteMember,
    /// None = unresolved/blocked, not a regression success.
    pub passed: Option<bool>,
    pub preview: PreviewRouteResult,
}

/// Supplied roles/examples are user-confirmed regression input, never training.
/// Empty input evidence cannot pass merely because default_member happens to fit.
pub fn check_route_group_examples(
    config: &Config,
    affinity: &AffinityStore,
    group: &RouteGroup,
) -> Vec<RouteExampleCheck> {
    let isolated = config_for_group(config, group);
    let mut results = Vec::new();
    for role in &group.roles {
        for (expectation, examples) in [
            (ExampleExpectation::Positive, &role.positive_examples),
            (ExampleExpectation::Negative, &role.negative_examples),
        ] {
            for (example_index, text) in examples.iter().enumerate() {
                let preview = preview_route_decision(
                    &isolated,
                    affinity,
                    RuntimeModeOverride::Auto,
                    &PreviewRouteInput {
                        requested_model: group.external_model(),
                        user_text: text.clone(),
                        ..Default::default()
                    },
                );
                let recognized = preview.ok
                    && matches!(
                        preview.decision_layer.as_deref(),
                        Some("local_role" | "hard_rule")
                    );
                let same_member = preview.selected_provider.as_ref() == Some(&role.target.provider)
                    && preview.selected_model.as_ref() == Some(&role.target.id);
                let passed = if recognized {
                    Some(if expectation == ExampleExpectation::Positive {
                        same_member
                    } else {
                        !same_member
                    })
                } else if expectation == ExampleExpectation::Negative
                    && preview.local_undecided_reason.is_some()
                {
                    // No local misclassification; says nothing about the remote/default outcome.
                    Some(true)
                } else {
                    None
                };
                results.push(RouteExampleCheck {
                    role_id: role.id.clone(),
                    expectation,
                    example_index,
                    expected_member: role.target.clone(),
                    passed,
                    preview,
                });
            }
        }
    }
    results
}
