use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tracing_subscriber::EnvFilter;

use crate::config::{Config, ModelAlias, Protocol, Tier};

pub mod ledger;
pub use ledger::{DailyLedgerEntry, LedgerBucket, SavingsLedger, SavingsLedgerSnapshot};

static REQUEST_SEQ: AtomicU64 = AtomicU64::new(1);

pub const DEFAULT_TELEMETRY_CAPACITY: usize = 500;

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn next_request_id() -> String {
    let seq = REQUEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let millis = now_unix_ms();
    format!("req-{millis:x}-{seq:04x}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostStatus {
    EstimatedOnly,
    Reconciled,
    UnknownUsage,
    NoPricing,
}

impl CostStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EstimatedOnly => "estimated_only",
            Self::Reconciled => "reconciled",
            Self::UnknownUsage => "unknown_usage",
            Self::NoPricing => "no_pricing",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageStats {
    /// Total input tokens processed (uncached + cache_read + cache_creation).
    /// For Anthropic Messages, raw uncached `input_tokens` is combined with cache read/write
    /// counts on ingress so OpenAI and Anthropic share a single consistent total-input definition.
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    /// Input tokens served from prompt cache (Anthropic `cache_read_input_tokens`,
    /// OpenAI `input_tokens_details.cached_tokens` / `prompt_tokens_details.cached_tokens`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_input_tokens: Option<u64>,
    /// Input tokens written into prompt cache (Anthropic `cache_creation_input_tokens`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation_input_tokens: Option<u64>,
}

impl UsageStats {
    pub fn is_complete(&self) -> bool {
        self.input_tokens.is_some() && self.output_tokens.is_some()
    }

    /// Returns uncached input tokens (`total_input - cache_read - cache_creation`), clamped at 0.
    pub fn uncached_input_tokens(&self) -> Option<u64> {
        let total = self.input_tokens?;
        let read = self.cache_read_input_tokens.unwrap_or(0).min(total);
        let after_read = total.saturating_sub(read);
        let write = self
            .cache_creation_input_tokens
            .unwrap_or(0)
            .min(after_read);
        Some(after_read.saturating_sub(write))
    }

    /// Fraction of total input tokens served from prompt cache in `[0.0, 1.0]`.
    pub fn cache_hit_ratio(&self) -> Option<f64> {
        let total = self.input_tokens.filter(|&v| v > 0)?;
        let read = self.cache_read_input_tokens.filter(|&v| v > 0)?;
        Some((read.min(total) as f64) / (total as f64))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelPricing {
    pub input_per_million_usd: f64,
    pub output_per_million_usd: f64,
    pub cache_read_per_million_usd: Option<f64>,
    pub cache_write_per_million_usd: Option<f64>,
}

/// Default prompt-cache read multiplier applied when `cache_read_price_per_million_usd` is unset.
/// Anthropic Messages bills cache reads at 0.10× base input; OpenAI Responses defaults to 0.25×
/// (GPT-4.1 is 0.25×, GPT-5 is 0.10×, GPT-4o is 0.50× — override per model for exact billing).
pub fn default_cache_read_multiplier(protocol: Protocol) -> f64 {
    match protocol {
        Protocol::Messages => 0.10,
        Protocol::Responses => 0.25,
    }
}

/// Default prompt-cache write multiplier applied when `cache_write_price_per_million_usd` is unset.
/// Anthropic Messages bills 5m ephemeral cache writes at 1.25× base input; OpenAI does not surcharge writes.
pub fn default_cache_write_multiplier(protocol: Protocol) -> f64 {
    match protocol {
        Protocol::Messages => 1.25,
        Protocol::Responses => 1.0,
    }
}

/// Computes cost in USD using consistent per-1M token pricing (uncached tokens only).
pub fn compute_cost_usd(
    input_tokens: u64,
    output_tokens: u64,
    input_price_per_million: f64,
    output_price_per_million: f64,
) -> f64 {
    let raw = ((input_tokens as f64) * input_price_per_million
        + (output_tokens as f64) * output_price_per_million)
        / 1_000_000.0;
    // Round to 8 decimal places consistently so estimates and reconciliations align.
    round_usd(raw)
}

/// Computes cache-aware request cost in USD from normalized `UsageStats` and model pricing.
///
/// Expects `usage.input_tokens` to represent total input tokens (uncached + cache_read + cache_creation).
pub fn compute_usage_cost_usd(
    usage: UsageStats,
    protocol: Protocol,
    pricing: ModelPricing,
) -> Option<f64> {
    let total_in = usage.input_tokens?;
    let out = usage.output_tokens?;
    let cache_read = usage.cache_read_input_tokens.unwrap_or(0).min(total_in);
    let after_read = total_in.saturating_sub(cache_read);
    let cache_write = usage
        .cache_creation_input_tokens
        .unwrap_or(0)
        .min(after_read);
    let uncached_in = after_read.saturating_sub(cache_write);

    let cache_read_price = pricing
        .cache_read_per_million_usd
        .unwrap_or_else(|| pricing.input_per_million_usd * default_cache_read_multiplier(protocol));
    let cache_write_price = pricing.cache_write_per_million_usd.unwrap_or_else(|| {
        pricing.input_per_million_usd * default_cache_write_multiplier(protocol)
    });

    let raw = ((uncached_in as f64) * pricing.input_per_million_usd
        + (cache_read as f64) * cache_read_price
        + (cache_write as f64) * cache_write_price
        + (out as f64) * pricing.output_per_million_usd)
        / 1_000_000.0;
    Some(round_usd(raw))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestTelemetry {
    #[serde(flatten)]
    pub audit: crate::routing::RoutingAudit,
    pub request_id: String,
    pub timestamp_ms: u64,
    pub protocol: Protocol,
    pub requested_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_rule: Option<String>,
    pub alias: ModelAlias,
    pub target_tier: Option<Tier>,
    pub actual_model: Option<String>,
    pub provider: Option<String>,
    pub reason_code: String,
    pub attempts: usize,
    pub ttft_ms: Option<u64>,
    pub duration_ms: u64,
    pub status: String,
    pub error_code: Option<String>,
    pub usage: UsageStats,
    pub estimated_cost_usd: Option<f64>,
    pub actual_cost_usd: Option<f64>,
    pub baseline_flagship_cost_usd: Option<f64>,
    pub cost_status: CostStatus,
}

crate::routing::audit_access!(RequestTelemetry);

impl RequestTelemetry {
    pub fn emit(&self) {
        let target_tier = self
            .target_tier
            .map(|t| t.to_string())
            .unwrap_or_else(|| "none".to_string());
        let actual_model = self.actual_model.as_deref().unwrap_or("none");
        let provider = self.provider.as_deref().unwrap_or("none");
        let error_code = self.error_code.as_deref().unwrap_or("none");

        if self.status == "completed" {
            tracing::info!(
                request_id = %self.request_id,
                protocol = %self.protocol,
                alias = %self.alias,
                target_tier = %target_tier,
                actual_model = %actual_model,
                provider = %provider,
                route_group = self.route_group.as_deref(),
                matched_rule = self.matched_rule.as_deref(),
                decision_layer = self.audit.decision_layer.as_deref(),
                matched_role = self.audit.matched_role.as_deref(),
                decision_reason = self.audit.decision_reason.as_deref(),
                classifier_invoked = self.audit.classifier_invoked,
                used_fallback = self.audit.used_fallback,
                routing_duration_us = self.audit.routing_duration_us,
                reason_code = %self.reason_code,
                attempts = self.attempts,
                ttft_ms = self.ttft_ms,
                duration_ms = self.duration_ms,
                status = %self.status,
                error_code = %error_code,
                input_tokens = self.usage.input_tokens,
                output_tokens = self.usage.output_tokens,
                cache_read_input_tokens = self.usage.cache_read_input_tokens,
                cache_creation_input_tokens = self.usage.cache_creation_input_tokens,
                estimated_cost_usd = self.estimated_cost_usd,
                actual_cost_usd = self.actual_cost_usd,
                cost_status = self.cost_status.as_str(),
                "gateway_request"
            );
        } else {
            tracing::warn!(
                request_id = %self.request_id,
                protocol = %self.protocol,
                alias = %self.alias,
                target_tier = %target_tier,
                actual_model = %actual_model,
                provider = %provider,
                route_group = self.route_group.as_deref(),
                matched_rule = self.matched_rule.as_deref(),
                decision_layer = self.audit.decision_layer.as_deref(),
                matched_role = self.audit.matched_role.as_deref(),
                decision_reason = self.audit.decision_reason.as_deref(),
                classifier_invoked = self.audit.classifier_invoked,
                used_fallback = self.audit.used_fallback,
                routing_duration_us = self.audit.routing_duration_us,
                reason_code = %self.reason_code,
                attempts = self.attempts,
                ttft_ms = self.ttft_ms,
                duration_ms = self.duration_ms,
                status = %self.status,
                error_code = %error_code,
                input_tokens = self.usage.input_tokens,
                output_tokens = self.usage.output_tokens,
                cache_read_input_tokens = self.usage.cache_read_input_tokens,
                cache_creation_input_tokens = self.usage.cache_creation_input_tokens,
                estimated_cost_usd = self.estimated_cost_usd,
                actual_cost_usd = self.actual_cost_usd,
                cost_status = self.cost_status.as_str(),
                "gateway_request"
            );
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MetricsSummary {
    pub total_requests: u64,
    pub completed_requests: u64,
    pub failed_requests: u64,
    pub rejected_requests: u64,
    pub cancelled_requests: u64,
    pub flash_requests: u64,
    pub flagship_requests: u64,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    #[serde(default)]
    pub total_cache_read_tokens: u64,
    #[serde(default)]
    pub total_cache_creation_tokens: u64,
    #[serde(default)]
    pub flash_tokens: u64,
    #[serde(default)]
    pub flagship_tokens: u64,
    pub unknown_usage_requests: u64,
    pub no_pricing_requests: u64,
    #[serde(default)]
    pub estimated_only_requests: u64,
    pub total_actual_cost_usd: f64,
    pub total_estimated_cost_usd: f64,
    pub comparable_requests: u64,
    pub comparable_actual_cost_usd: f64,
    pub baseline_flagship_cost_usd: f64,
    pub estimated_savings_usd: f64,
    pub estimated_savings_pct: Option<f64>,
    pub cost_has_unknowns: bool,
    #[serde(default)]
    pub flash_avg_ttft_ms: Option<u64>,
    #[serde(default)]
    pub flagship_avg_ttft_ms: Option<u64>,
    #[serde(default)]
    pub flash_ttft_samples: u64,
    #[serde(default)]
    pub flagship_ttft_samples: u64,
    #[serde(default)]
    pub ttft_saved_per_flash_ms: Option<i64>,
    #[serde(default)]
    pub ttft_speedup_ratio: Option<f64>,
    #[serde(default)]
    pub estimated_total_ttft_saved_ms: Option<u64>,
    #[serde(default)]
    pub flash_avg_duration_ms: Option<u64>,
    #[serde(default)]
    pub flagship_avg_duration_ms: Option<u64>,
}

struct HubInner {
    capacity: usize,
    recent: VecDeque<RequestTelemetry>,
    session: LedgerBucket,
}

/// Bounded, sanitized in-memory telemetry store + real-time broadcast hub.
/// Never stores raw prompts, code, tool arguments, or secrets.
pub struct TelemetryHub {
    inner: Mutex<HubInner>,
    tx: broadcast::Sender<RequestTelemetry>,
    health: Arc<crate::routing::health::ProviderHealthTracker>,
    semantic: Arc<crate::routing::semantic::SemanticRouter>,
    bandit: Arc<crate::routing::bandit::BanditRouter>,
    bandit_cfg: std::sync::RwLock<crate::routing::bandit::BanditRoutingConfig>,
    ledger: Arc<SavingsLedger>,
}

impl Default for TelemetryHub {
    fn default() -> Self {
        Self::new(DEFAULT_TELEMETRY_CAPACITY)
    }
}

impl TelemetryHub {
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(256);
        Self {
            inner: Mutex::new(HubInner {
                capacity: capacity.max(1),
                recent: VecDeque::with_capacity(capacity.max(1)),
                session: LedgerBucket::default(),
            }),
            tx,
            health: Arc::new(crate::routing::health::ProviderHealthTracker::new()),
            semantic: Arc::new(crate::routing::semantic::SemanticRouter::new()),
            bandit: Arc::new(crate::routing::bandit::BanditRouter::new()),
            bandit_cfg: std::sync::RwLock::new(
                crate::routing::bandit::BanditRoutingConfig::default(),
            ),
            ledger: Arc::new(SavingsLedger::new()),
        }
    }

    pub fn health(&self) -> &Arc<crate::routing::health::ProviderHealthTracker> {
        &self.health
    }

    pub fn semantic(&self) -> &Arc<crate::routing::semantic::SemanticRouter> {
        &self.semantic
    }

    pub fn bandit(&self) -> &Arc<crate::routing::bandit::BanditRouter> {
        &self.bandit
    }

    pub fn ledger(&self) -> &Arc<SavingsLedger> {
        &self.ledger
    }

    pub fn set_bandit_config(&self, cfg: crate::routing::bandit::BanditRoutingConfig) {
        *self.bandit_cfg.write().expect("bandit_cfg lock poisoned") = cfg;
    }

    pub fn record(&self, mut item: RequestTelemetry) {
        // The plan reason contains identifiers only, never rule text or prompts.
        if let Some(reason) = item.reason_code.strip_prefix("group:") {
            if let Some((group, rule)) = reason.split_once(':') {
                item.route_group.get_or_insert_with(|| group.to_string());
                if item.matched_rule.is_none() {
                    item.matched_rule =
                        Some(rule.strip_suffix(":fallback").unwrap_or(rule).to_string());
                }
            }
        }
        item.emit();
        self.health.record_telemetry(&item);
        {
            let cfg = self
                .bandit_cfg
                .read()
                .expect("bandit_cfg lock poisoned")
                .clone();
            self.bandit.record_telemetry(&item, &cfg);
        }
        self.ledger.record(&item);
        {
            let mut inner = self.inner.lock().expect("telemetry mutex poisoned");
            if inner.recent.len() >= inner.capacity {
                inner.recent.pop_front();
            }
            inner.recent.push_back(item.clone());
            inner.session.record(&item);
        }
        let _ = self.tx.send(item);
    }

    pub fn recent(&self) -> Vec<RequestTelemetry> {
        let inner = self.inner.lock().expect("telemetry mutex poisoned");
        inner.recent.iter().rev().cloned().collect()
    }

    /// Newest-first slice of at most `limit` entries. Avoids cloning the full
    /// 500-entry ring for every UI refresh (P1-9); `recent()` stays for
    /// diagnostics and tests that need everything.
    pub fn recent_limited(&self, limit: usize) -> Vec<RequestTelemetry> {
        let inner = self.inner.lock().expect("telemetry mutex poisoned");
        inner.recent.iter().rev().take(limit).cloned().collect()
    }

    pub fn summary(&self) -> MetricsSummary {
        let inner = self.inner.lock().expect("telemetry mutex poisoned");
        inner.session.to_metrics_summary()
    }

    pub fn clear_recent(&self) {
        let mut inner = self.inner.lock().expect("telemetry mutex poisoned");
        inner.recent.clear();
    }

    pub fn reset_all(&self) {
        let mut inner = self.inner.lock().expect("telemetry mutex poisoned");
        inner.recent.clear();
        inner.session = LedgerBucket::default();
        self.health.clear();
    }

    pub fn subscribe(&self) -> broadcast::Receiver<RequestTelemetry> {
        self.tx.subscribe()
    }

    /// Computes what a completed request would have cost on the first configured
    /// priced Flagship model for the same protocol. Returns `None` if usage or
    /// flagship pricing is missing (never treats unknown as $0).
    pub fn compute_flagship_baseline_cost(
        config: &Config,
        protocol: Protocol,
        usage: UsageStats,
    ) -> Option<f64> {
        if !usage.is_complete() {
            return None;
        }
        let flagship = config
            .effective_basic_tier_models(Tier::Flagship)
            .into_iter()
            .find(|m| {
                config
                    .provider_by_name(&m.provider)
                    .map(|p| p.protocol == protocol)
                    .unwrap_or(false)
                    && m.pricing().is_some()
            })?;
        let pricing = flagship.pricing()?;
        compute_usage_cost_usd(usage, protocol, pricing)
    }
}

fn round_usd(v: f64) -> f64 {
    (v * 100_000_000.0).round() / 100_000_000.0
}

pub fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("router_core=info,router_cli=info,router_desktop=info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_cost_rounds_consistently() {
        let cost = compute_cost_usd(1000, 500, 0.15, 0.60);
        // 1000 * 0.15 / 1e6 + 500 * 0.60 / 1e6 = 0.00015 + 0.00030 = 0.00045
        assert!((cost - 0.00045).abs() < 1e-12);
    }

    #[test]
    fn telemetry_hub_aggregates_and_respects_capacity() {
        let hub = TelemetryHub::new(2);
        for i in 0..3 {
            hub.record(RequestTelemetry {
                audit: Default::default(),
                request_id: format!("r-{i}"),
                timestamp_ms: 1000 + i as u64,
                protocol: Protocol::Responses,
                route_group: None,
                matched_rule: None,
                requested_model: "auto".into(),
                alias: ModelAlias::Auto,
                target_tier: Some(Tier::Flash),
                actual_model: Some("flash-1".into()),
                provider: Some("p1".into()),
                reason_code: "narrow_task".into(),
                attempts: 1,
                ttft_ms: Some(12),
                duration_ms: 25,
                status: "completed".into(),
                error_code: None,
                usage: UsageStats {
                    input_tokens: Some(1000),
                    output_tokens: Some(500),
                    ..Default::default()
                },
                estimated_cost_usd: Some(0.0005),
                actual_cost_usd: Some(0.00045),
                baseline_flagship_cost_usd: Some(0.00545),
                cost_status: CostStatus::Reconciled,
            });
        }
        assert_eq!(hub.recent().len(), 2);
        assert_eq!(hub.recent()[0].request_id, "r-2");
        // recent_limited 只克隆请求的新条目，顺序与 recent() 一致（P1-9）。
        let limited = hub.recent_limited(1);
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].request_id, "r-2");
        assert_eq!(hub.recent_limited(0).len(), 0);
        assert_eq!(hub.recent_limited(50).len(), 2);
        let summary = hub.summary();
        assert_eq!(summary.total_requests, 3);
        assert_eq!(summary.flash_requests, 3);
        assert_eq!(summary.flash_tokens, 4500);
        assert_eq!(summary.flash_avg_ttft_ms, Some(12));
        assert_eq!(summary.flagship_avg_ttft_ms, None);
        assert!((summary.estimated_savings_usd - 0.015).abs() < 1e-9);
        assert!(!summary.cost_has_unknowns);
    }

    #[test]
    fn telemetry_hub_tracks_tier_ttft_speedup_and_feeds_ledger() {
        let hub = TelemetryHub::new(16);
        let ts = 20_789 * 86_400_000 + 3_600_000;
        hub.record(RequestTelemetry {
            audit: Default::default(),
            request_id: "fl-1".into(),
            timestamp_ms: ts,
            protocol: Protocol::Responses,
            route_group: None,
            matched_rule: None,
            requested_model: "auto".into(),
            alias: ModelAlias::Auto,
            target_tier: Some(Tier::Flash),
            actual_model: Some("flash-1".into()),
            provider: Some("p1".into()),
            reason_code: "narrow_task".into(),
            attempts: 1,
            ttft_ms: Some(300),
            duration_ms: 900,
            status: "completed".into(),
            error_code: None,
            usage: UsageStats {
                input_tokens: Some(400),
                output_tokens: Some(200),
                ..Default::default()
            },
            estimated_cost_usd: Some(0.0005),
            actual_cost_usd: Some(0.0004),
            baseline_flagship_cost_usd: Some(0.0044),
            cost_status: CostStatus::Reconciled,
        });
        hub.record(RequestTelemetry {
            audit: Default::default(),
            request_id: "fg-1".into(),
            timestamp_ms: ts + 1000,
            protocol: Protocol::Responses,
            route_group: None,
            matched_rule: None,
            requested_model: "auto".into(),
            alias: ModelAlias::Auto,
            target_tier: Some(Tier::Flagship),
            actual_model: Some("flagship-1".into()),
            provider: Some("p1".into()),
            reason_code: "complex_task".into(),
            attempts: 1,
            ttft_ms: Some(1500),
            duration_ms: 4200,
            status: "completed".into(),
            error_code: None,
            usage: UsageStats {
                input_tokens: Some(1000),
                output_tokens: Some(500),
                ..Default::default()
            },
            estimated_cost_usd: Some(0.01),
            actual_cost_usd: Some(0.01),
            baseline_flagship_cost_usd: Some(0.01),
            cost_status: CostStatus::Reconciled,
        });
        // Failed request must not pollute TTFT averages
        hub.record(RequestTelemetry {
            audit: Default::default(),
            request_id: "err-1".into(),
            timestamp_ms: ts + 2000,
            protocol: Protocol::Responses,
            route_group: None,
            matched_rule: None,
            requested_model: "auto".into(),
            alias: ModelAlias::Auto,
            target_tier: Some(Tier::Flagship),
            actual_model: Some("flagship-1".into()),
            provider: Some("p1".into()),
            reason_code: "complex_task".into(),
            attempts: 1,
            ttft_ms: Some(10),
            duration_ms: 10,
            status: "upstream_error".into(),
            error_code: Some("upstream_5xx".into()),
            usage: UsageStats::default(),
            estimated_cost_usd: None,
            actual_cost_usd: None,
            baseline_flagship_cost_usd: None,
            cost_status: CostStatus::UnknownUsage,
        });

        let summary = hub.summary();
        assert_eq!(summary.flash_avg_ttft_ms, Some(300));
        assert_eq!(summary.flagship_avg_ttft_ms, Some(1500));
        assert_eq!(summary.ttft_saved_per_flash_ms, Some(1200));
        assert_eq!(summary.ttft_speedup_ratio, Some(5.0));
        assert_eq!(summary.estimated_total_ttft_saved_ms, Some(1200));
        assert_eq!(summary.flash_tokens, 600);
        assert_eq!(summary.flagship_tokens, 1500);

        let snap = hub.ledger().snapshot_at(7, 0, ts + 5000);
        assert_eq!(snap.totals.total_requests, 3);
        assert_eq!(snap.totals.ttft_speedup_ratio, Some(5.0));
    }
}
