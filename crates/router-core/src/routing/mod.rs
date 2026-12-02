pub mod bandit;
pub mod classifier;
pub mod difficulty;
pub mod drafts;
pub mod hybrid;
pub(crate) mod lexicon;
pub mod selector;
pub mod semantic;

pub mod health {
    use std::collections::{HashMap, VecDeque};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use serde::{Deserialize, Serialize};

    use crate::config::Protocol;
    use crate::routing::ResolvedCandidate;
    use crate::telemetry::RequestTelemetry;

    const MAX_WINDOW_SAMPLES: usize = 20;
    const DEFAULT_WINDOW_TTL: Duration = Duration::from_secs(600);
    const DEFAULT_BASE_COOLDOWN: Duration = Duration::from_secs(30);
    const MAX_COOLDOWN_MULTIPLIER: u32 = 4;
    const EWMA_ALPHA: f64 = 0.3;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum ProviderSelectionPolicy {
        /// Preserve TOML declaration order among healthy candidates; still demote
        /// circuit-broken (cooling down) candidates behind healthy alternatives.
        #[default]
        ConfigOrder,
        /// Rank healthy candidates by combined health, EWMA TTFT, and effective cost.
        Balanced,
        /// Prefer lowest observed EWMA TTFT among healthy candidates.
        Fastest,
        /// Prefer lowest observed effective cost (or configured input price when cold).
        Cheapest,
    }

    #[derive(Debug, Clone, Copy)]
    pub struct HealthOutcome {
        pub success: bool,
        pub rate_limited: bool,
        pub connect_failure: bool,
        pub ttft_ms: Option<u64>,
        pub actual_cost_usd: Option<f64>,
    }

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct ModelHealthSnapshot {
        pub provider: String,
        pub model_id: String,
        pub window_samples: usize,
        pub success_rate: f64,
        pub consecutive_failures: u32,
        pub rate_limit_count: usize,
        pub circuit_open: bool,
        pub ewma_ttft_ms: Option<f64>,
        pub ewma_cost_usd: Option<f64>,
    }

    #[derive(Debug, Clone, Copy)]
    struct WindowSample {
        recorded_at: Instant,
        success: bool,
        rate_limited: bool,
    }

    #[derive(Debug, Default)]
    struct ModelHealthState {
        samples: VecDeque<WindowSample>,
        consecutive_failures: u32,
        trip_count: u32,
        cooldown_until: Option<Instant>,
        ewma_ttft_ms: Option<f64>,
        ewma_cost_usd: Option<f64>,
    }

    impl ModelHealthState {
        fn prune(&mut self, now: Instant, ttl: Duration) {
            while let Some(front) = self.samples.front() {
                if now.saturating_duration_since(front.recorded_at) > ttl {
                    self.samples.pop_front();
                } else {
                    break;
                }
            }
        }

        fn is_circuit_open(&self, now: Instant) -> bool {
            self.cooldown_until.is_some_and(|until| until > now)
        }

        fn success_rate(&self) -> f64 {
            if self.samples.is_empty() {
                return 1.0;
            }
            let ok = self.samples.iter().filter(|s| s.success).count();
            ok as f64 / self.samples.len() as f64
        }

        fn rate_limit_count(&self) -> usize {
            self.samples.iter().filter(|s| s.rate_limited).count()
        }
    }

    pub struct ProviderHealthTracker {
        window_ttl: Duration,
        base_cooldown: Duration,
        models: Mutex<HashMap<(String, String), ModelHealthState>>,
    }

    impl Default for ProviderHealthTracker {
        fn default() -> Self {
            Self::new()
        }
    }

    impl ProviderHealthTracker {
        pub fn new() -> Self {
            Self::with_config(DEFAULT_WINDOW_TTL, DEFAULT_BASE_COOLDOWN)
        }

        pub fn with_config(window_ttl: Duration, base_cooldown: Duration) -> Self {
            Self {
                window_ttl,
                base_cooldown,
                models: Mutex::new(HashMap::new()),
            }
        }

        pub fn clear(&self) {
            self.models.lock().expect("health mutex poisoned").clear();
        }

        pub fn record_connect_failure(&self, provider: &str, model_id: &str) {
            self.record_outcome(
                provider,
                model_id,
                HealthOutcome {
                    success: false,
                    rate_limited: false,
                    connect_failure: true,
                    ttft_ms: None,
                    actual_cost_usd: None,
                },
            );
        }

        pub fn record_telemetry(&self, item: &RequestTelemetry) {
            // Never penalize upstream providers for client-side rejections or user aborts.
            if item.status == "rejected" || item.status == "cancelled" {
                return;
            }
            let (Some(provider), Some(model_id)) =
                (item.provider.as_deref(), item.actual_model.as_deref())
            else {
                return;
            };
            let success = item.status == "completed";
            let err = item.error_code.as_deref().unwrap_or("");
            let rate_limited = !success && (err.contains("rate_limit") || err.contains("429"));
            let connect_failure =
                !success && (err.contains("connect") || err.contains("unavailable"));
            self.record_outcome(
                provider,
                model_id,
                HealthOutcome {
                    success,
                    rate_limited,
                    connect_failure,
                    ttft_ms: if success {
                        item.ttft_ms.or(Some(item.duration_ms))
                    } else {
                        None
                    },
                    actual_cost_usd: if success { item.actual_cost_usd } else { None },
                },
            );
        }

        pub fn record_outcome(&self, provider: &str, model_id: &str, outcome: HealthOutcome) {
            self.record_outcome_at(provider, model_id, outcome, Instant::now());
        }

        pub fn record_outcome_at(
            &self,
            provider: &str,
            model_id: &str,
            outcome: HealthOutcome,
            now: Instant,
        ) {
            let mut guard = self.models.lock().expect("health mutex poisoned");
            let entry = guard
                .entry((provider.to_string(), model_id.to_string()))
                .or_default();
            entry.prune(now, self.window_ttl);
            if entry.samples.len() >= MAX_WINDOW_SAMPLES {
                entry.samples.pop_front();
            }
            entry.samples.push_back(WindowSample {
                recorded_at: now,
                success: outcome.success,
                rate_limited: outcome.rate_limited,
            });

            if outcome.success {
                entry.consecutive_failures = 0;
                entry.trip_count = 0;
                entry.cooldown_until = None;
                if let Some(ttft) = outcome.ttft_ms {
                    let v = ttft as f64;
                    entry.ewma_ttft_ms = Some(match entry.ewma_ttft_ms {
                        Some(prev) => EWMA_ALPHA * v + (1.0 - EWMA_ALPHA) * prev,
                        None => v,
                    });
                }
                if let Some(cost) = outcome
                    .actual_cost_usd
                    .filter(|c| c.is_finite() && *c >= 0.0)
                {
                    entry.ewma_cost_usd = Some(match entry.ewma_cost_usd {
                        Some(prev) => EWMA_ALPHA * cost + (1.0 - EWMA_ALPHA) * prev,
                        None => cost,
                    });
                }
            } else {
                entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
                let fast_trip = outcome.rate_limited || outcome.connect_failure;
                let threshold = if fast_trip { 2 } else { 3 };
                if entry.consecutive_failures >= threshold {
                    entry.trip_count = entry.trip_count.saturating_add(1);
                    let mult = 1u32
                        .checked_shl(entry.trip_count.saturating_sub(1).min(2))
                        .unwrap_or(MAX_COOLDOWN_MULTIPLIER)
                        .min(MAX_COOLDOWN_MULTIPLIER);
                    entry.cooldown_until = Some(now + self.base_cooldown.saturating_mul(mult));
                }
            }
        }

        pub fn snapshot(&self, provider: &str, model_id: &str) -> ModelHealthSnapshot {
            self.snapshot_at(provider, model_id, Instant::now())
        }

        pub fn snapshot_at(
            &self,
            provider: &str,
            model_id: &str,
            now: Instant,
        ) -> ModelHealthSnapshot {
            let mut guard = self.models.lock().expect("health mutex poisoned");
            if let Some(entry) = guard.get_mut(&(provider.to_string(), model_id.to_string())) {
                entry.prune(now, self.window_ttl);
                ModelHealthSnapshot {
                    provider: provider.to_string(),
                    model_id: model_id.to_string(),
                    window_samples: entry.samples.len(),
                    success_rate: entry.success_rate(),
                    consecutive_failures: entry.consecutive_failures,
                    rate_limit_count: entry.rate_limit_count(),
                    circuit_open: entry.is_circuit_open(now),
                    ewma_ttft_ms: entry.ewma_ttft_ms,
                    ewma_cost_usd: entry.ewma_cost_usd,
                }
            } else {
                ModelHealthSnapshot {
                    provider: provider.to_string(),
                    model_id: model_id.to_string(),
                    window_samples: 0,
                    success_rate: 1.0,
                    consecutive_failures: 0,
                    rate_limit_count: 0,
                    circuit_open: false,
                    ewma_ttft_ms: None,
                    ewma_cost_usd: None,
                }
            }
        }

        pub fn rank_candidates(
            &self,
            candidates: &mut [(ResolvedCandidate, Protocol)],
            policy: ProviderSelectionPolicy,
        ) {
            self.rank_candidates_at(candidates, policy, Instant::now());
        }

        pub fn rank_candidates_at(
            &self,
            candidates: &mut [(ResolvedCandidate, Protocol)],
            policy: ProviderSelectionPolicy,
            now: Instant,
        ) {
            if candidates.len() <= 1 {
                return;
            }
            let mut guard = self.models.lock().expect("health mutex poisoned");
            let mut keys: Vec<(u8, f64, usize)> = Vec::with_capacity(candidates.len());
            for (idx, (cand, _)) in candidates.iter().enumerate() {
                let (open, success_rate, ewma_ttft, ewma_cost) = if let Some(entry) =
                    guard.get_mut(&(cand.provider.clone(), cand.model_id.clone()))
                {
                    entry.prune(now, self.window_ttl);
                    (
                        entry.is_circuit_open(now),
                        entry.success_rate(),
                        entry.ewma_ttft_ms,
                        entry.ewma_cost_usd,
                    )
                } else {
                    (false, 1.0, None, None)
                };
                let open_rank = u8::from(open);
                let score = match policy {
                    ProviderSelectionPolicy::ConfigOrder => idx as f64,
                    ProviderSelectionPolicy::Balanced => {
                        let error_penalty = (1.0 - success_rate) * 100.0;
                        let latency_penalty =
                            ewma_ttft.map(|ms| (ms / 1000.0).min(30.0)).unwrap_or(2.0);
                        let cost_penalty = ewma_cost
                            .map(|usd| (usd * 50.0).min(20.0))
                            .or_else(|| {
                                cand.input_price_per_million_usd
                                    .map(|p| (p * 0.5).min(20.0))
                            })
                            .unwrap_or(1.0);
                        error_penalty + latency_penalty + cost_penalty
                    }
                    ProviderSelectionPolicy::Fastest => {
                        let error_penalty = (1.0 - success_rate) * 50_000.0;
                        error_penalty + ewma_ttft.unwrap_or(2_500.0)
                    }
                    ProviderSelectionPolicy::Cheapest => {
                        let error_penalty = (1.0 - success_rate) * 1_000.0;
                        let cost = ewma_cost
                            .map(|usd| usd * 1_000.0)
                            .or(cand.input_price_per_million_usd)
                            .unwrap_or(5.0);
                        error_penalty + cost
                    }
                };
                keys.push((open_rank, score, idx));
            }
            drop(guard);

            let mut indexed: Vec<((u8, f64, usize), usize)> =
                keys.into_iter().enumerate().map(|(i, k)| (k, i)).collect();
            indexed.sort_by(|(a, _), (b, _)| {
                a.0.cmp(&b.0)
                    .then_with(|| a.1.total_cmp(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
            });

            let mut order: Vec<usize> = indexed.into_iter().map(|(_, i)| i).collect();
            for i in 0..order.len() {
                while order[i] != i {
                    let target = order[i];
                    candidates.swap(i, target);
                    order.swap(i, target);
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::config::Tier;

        fn cand(
            provider: &str,
            id: &str,
            input_price: Option<f64>,
        ) -> (ResolvedCandidate, Protocol) {
            (
                ResolvedCandidate {
                    provider: provider.to_string(),
                    model_id: id.to_string(),
                    tier: Tier::Flash,
                    reasoning_effort: None,
                    estimated_cost_usd: None,
                    input_price_per_million_usd: input_price,
                    output_price_per_million_usd: input_price.map(|p| p * 3.0),
                    cache_read_price_per_million_usd: None,
                    cache_write_price_per_million_usd: None,
                },
                Protocol::Responses,
            )
        }

        #[test]
        fn circuit_breaker_demotes_failing_provider_and_recovers_after_cooldown() {
            let tracker = ProviderHealthTracker::with_config(
                Duration::from_secs(600),
                Duration::from_secs(30),
            );
            let t0 = Instant::now();
            for i in 0..2 {
                tracker.record_outcome_at(
                    "a",
                    "m1",
                    HealthOutcome {
                        success: false,
                        rate_limited: true,
                        connect_failure: false,
                        ttft_ms: None,
                        actual_cost_usd: None,
                    },
                    t0 + Duration::from_secs(i),
                );
            }
            assert!(
                tracker
                    .snapshot_at("a", "m1", t0 + Duration::from_secs(5))
                    .circuit_open
            );

            let mut list = vec![cand("a", "m1", Some(0.1)), cand("b", "m2", Some(0.2))];
            tracker.rank_candidates_at(
                &mut list,
                ProviderSelectionPolicy::ConfigOrder,
                t0 + Duration::from_secs(5),
            );
            assert_eq!(list[0].0.provider, "b");
            assert_eq!(list[1].0.provider, "a");

            let mut list_after = vec![cand("a", "m1", Some(0.1)), cand("b", "m2", Some(0.2))];
            tracker.rank_candidates_at(
                &mut list_after,
                ProviderSelectionPolicy::ConfigOrder,
                t0 + Duration::from_secs(35),
            );
            assert_eq!(list_after[0].0.provider, "a");

            tracker.record_outcome_at(
                "a",
                "m1",
                HealthOutcome {
                    success: true,
                    rate_limited: false,
                    connect_failure: false,
                    ttft_ms: Some(300),
                    actual_cost_usd: Some(0.001),
                },
                t0 + Duration::from_secs(36),
            );
            let snap = tracker.snapshot_at("a", "m1", t0 + Duration::from_secs(36));
            assert!(!snap.circuit_open);
            assert_eq!(snap.consecutive_failures, 0);
        }

        #[test]
        fn fastest_and_cheapest_policies_rank_by_observed_metrics() {
            let tracker = ProviderHealthTracker::new();
            let t0 = Instant::now();
            tracker.record_outcome_at(
                "slow_cheap",
                "m1",
                HealthOutcome {
                    success: true,
                    rate_limited: false,
                    connect_failure: false,
                    ttft_ms: Some(4000),
                    actual_cost_usd: Some(0.0005),
                },
                t0,
            );
            tracker.record_outcome_at(
                "fast_pricy",
                "m2",
                HealthOutcome {
                    success: true,
                    rate_limited: false,
                    connect_failure: false,
                    ttft_ms: Some(450),
                    actual_cost_usd: Some(0.04),
                },
                t0,
            );

            let mut by_speed = vec![
                cand("slow_cheap", "m1", Some(0.1)),
                cand("fast_pricy", "m2", Some(2.0)),
            ];
            tracker.rank_candidates_at(&mut by_speed, ProviderSelectionPolicy::Fastest, t0);
            assert_eq!(by_speed[0].0.provider, "fast_pricy");

            let mut by_cost = vec![
                cand("fast_pricy", "m2", Some(2.0)),
                cand("slow_cheap", "m1", Some(0.1)),
            ];
            tracker.rank_candidates_at(&mut by_cost, ProviderSelectionPolicy::Cheapest, t0);
            assert_eq!(by_cost[0].0.provider, "slow_cheap");
        }
    }
}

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_price_per_million_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_price_per_million_usd: Option<f64>,
}

impl ResolvedCandidate {
    pub fn pricing(&self) -> Option<crate::telemetry::ModelPricing> {
        let input_per_million_usd = self.input_price_per_million_usd?;
        let output_per_million_usd = self.output_price_per_million_usd?;
        Some(crate::telemetry::ModelPricing {
            input_per_million_usd,
            output_per_million_usd,
            cache_read_per_million_usd: self.cache_read_price_per_million_usd,
            cache_write_per_million_usd: self.cache_write_price_per_million_usd,
        })
    }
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
