pub mod classifier;
pub mod difficulty;
pub mod drafts;
pub mod hybrid;
pub(crate) mod lexicon;
pub mod selector;

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::affinity::AffinityKey;
use crate::config::{ModelAlias, Protocol, Tier};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeModeOverride {
    #[default]
    Auto,
    ForceFlash,
    ForceFlagship,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewInbound {
    Responses,
    Messages,
    Chat,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PreviewRouteInput {
    pub inbound: Option<PreviewInbound>,
    pub protocol: Option<Protocol>,
    pub requested_model: String,
    pub user_text: String,
    #[serde(default)]
    pub prior_user_texts: Vec<String>,
    #[serde(default)]
    pub simulate_tool_error: bool,
    #[serde(default)]
    pub require_images: bool,
    #[serde(default)]
    pub require_structured_output: bool,
    #[serde(default)]
    pub estimated_input_tokens: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PreviewRouteResult {
    pub ok: bool,
    pub resolved_alias: Option<ModelAlias>,
    pub target_tier: Option<Tier>,
    pub selected_model: Option<String>,
    pub selected_provider: Option<String>,
    pub reason_code: String,
    pub estimated_cost_usd: Option<f64>,
    pub error_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classifier_notice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_layer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classifier_invoked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_fallback: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_duration_us: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_remote_classifier: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_undecided_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classifier_skip_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_summary: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadowed_rules: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_rule: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RequiredCapabilities {
    pub text: bool,
    pub function_tools: bool,
    pub images: bool,
    pub structured_output: bool,
    pub upstream_state: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ToolResultSignal {
    pub is_error: bool,
    pub text_snippet: String,
}

#[derive(Debug, Clone, Default)]
pub struct DifficultyInput {
    pub latest_user_text: String,
    pub prior_user_texts: Vec<String>,
    pub prior_assistant_turns: usize,
    pub tool_results: Vec<ToolResultSignal>,
    pub has_unanswered_tool_results: bool,
    pub has_new_user_turn: bool,
    /// Fixed system/developer prompt length: must NEVER decide difficulty on its own.
    pub system_prompt_chars: usize,
    /// Mounted tool count: must NEVER decide difficulty on its own.
    pub mounted_tool_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DifficultyDecision {
    pub tier: Tier,
    pub reason_code: &'static str,
}

#[derive(Debug, Clone)]
pub struct RouteRequest {
    pub protocol: Protocol,
    pub alias: ModelAlias,
    pub required_capabilities: RequiredCapabilities,
    pub estimated_input_tokens: u64,
    pub effective_max_output_tokens: u64,
    pub unestimable_for_budget: bool,
    pub affinity_keys: Vec<AffinityKey>,
    pub has_portable_history: bool,
    pub difficulty: DifficultyInput,
}

/// Sanitized routing metadata. Values are finite labels or validated IDs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingAudit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_layer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classifier_invoked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_fallback: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_duration_us: Option<u64>,
}

macro_rules! audit_access {
    ($ty:ty) => {
        impl std::ops::Deref for $ty {
            type Target = crate::routing::RoutingAudit;
            fn deref(&self) -> &Self::Target {
                &self.audit
            }
        }
        impl std::ops::DerefMut for $ty {
            fn deref_mut(&mut self) -> &mut Self::Target {
                &mut self.audit
            }
        }
    };
}
pub(crate) use audit_access;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedCandidate {
    pub provider: String,
    pub model_id: String,
    pub tier: Tier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<crate::config::ReasoningEffort>,
    pub estimated_cost_usd: Option<f64>,
    pub input_price_per_million_usd: Option<f64>,
    pub output_price_per_million_usd: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutePlan {
    #[serde(flatten)]
    pub audit: RoutingAudit,
    pub primary: ResolvedCandidate,
    pub fallbacks: Vec<ResolvedCandidate>,
    pub target_tier: Tier,
    pub reason_code: String,
    /// Explicit match identity avoids confusing a deterministic rule named `llm`
    /// with a runtime classifier decision in telemetry.
    pub matched_rule: Option<String>,
    pub estimated_input_tokens: u64,
    pub effective_max_output_tokens: u64,
}

audit_access!(RoutePlan);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RouteErrorKind {
    UnsupportedCapability,
    ContextLimit,
    BudgetLimit,
    BudgetUnestimable,
    StateExpiredOrUnknown,
    StateConflict,
    AffinityAliasConflict,
    UnsupportedProtocol,
    NoQualifiedCandidate,
    ClassifierFailed,
}

impl RouteErrorKind {
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnsupportedCapability => "capability_filter",
            Self::ContextLimit => "context_limit",
            Self::BudgetLimit => "budget_limit",
            Self::BudgetUnestimable => "budget_unestimable",
            Self::StateExpiredOrUnknown => "state_expired_or_unknown",
            Self::StateConflict => "state_conflict",
            Self::AffinityAliasConflict => "affinity_alias_conflict",
            Self::UnsupportedProtocol => "unsupported_protocol",
            Self::NoQualifiedCandidate => "no_qualified_candidate",
            Self::ClassifierFailed => "classifier_failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteError {
    #[serde(flatten)]
    pub audit: Box<RoutingAudit>,
    pub kind: RouteErrorKind,
    pub message: String,
    /// Sanitized route-group identifiers for rejection telemetry and preview.
    pub route_group: Option<String>,
    pub matched_rule: Option<String>,
    /// Intended member before a selector rejection; never an actual dispatch.
    pub selected_member: Option<Box<crate::config::RouteMember>>,
}

audit_access!(RouteError);

impl RouteError {
    pub fn new(kind: RouteErrorKind, message: impl Into<String>) -> Self {
        Self {
            audit: Box::default(),
            kind,
            message: message.into(),
            route_group: None,
            matched_rule: None,
            selected_member: None,
        }
    }

    pub fn with_selected_member(mut self, member: &crate::config::RouteMember) -> Self {
        self.selected_member = Some(Box::new(member.clone()));
        self
    }

    pub fn with_route_match(mut self, group: &str, rule: Option<&str>) -> Self {
        self.route_group = Some(group.to_string());
        self.matched_rule = rule.map(str::to_string);
        self
    }
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.code(), self.message)
    }
}

impl std::error::Error for RouteError {}
