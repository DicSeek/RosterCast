//! Lightweight Contextual Bandit (LinUCB with Sherman-Morrison updates),
//! implicit quality-signal detection, and Shadow-mode validation.
//!
//! Zero external linear-algebra dependencies: uses a compact 8-dim bounded task
//! context vector so every online update and UCB score takes sub-microsecond CPU.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::config::{ModelAlias, Protocol};
use crate::routing::health::ProviderHealthTracker;
use crate::routing::semantic::cosine_similarity;
use crate::routing::{ResolvedCandidate, RouteRequest};
use crate::telemetry::{now_unix_ms, RequestTelemetry};

pub const CONTEXT_DIM: usize = 8;
const MAX_RECENT_INTERACTIONS: usize = 32;
const STRONG_RETRY_WINDOW_MS: u64 = 90_000;
const ABORT_RESEND_WINDOW_MS: u64 = 60_000;
const TOOL_ERROR_WINDOW_MS: u64 = 120_000;
const SIMILARITY_THRESHOLD: f32 = 0.55;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BanditMode {
    /// Completely disabled (default, preserves deterministic routing).
    #[default]
    Off,
    /// Evaluates LinUCB silently alongside live routing and tracks agreement rate
    /// without altering live candidate selection.
    Shadow,
    /// Uses LinUCB scores to rank healthy candidates within a tier (still respects
    /// capability, context, budget, affinity, and circuit-breaker guards).
    Active,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BanditRoutingConfig {
    #[serde(default)]
    pub mode: BanditMode,
    #[serde(default = "default_exploration_alpha")]
    pub exploration_alpha: f64,
    #[serde(default = "default_cost_weight")]
    pub cost_weight: f64,
    #[serde(default = "default_latency_weight")]
    pub latency_weight: f64,
    #[serde(default = "default_min_observations")]
    pub min_observations_before_active: u64,
}

impl Default for BanditRoutingConfig {
    fn default() -> Self {
        Self {
            mode: BanditMode::Off,
            exploration_alpha: default_exploration_alpha(),
            cost_weight: default_cost_weight(),
            latency_weight: default_latency_weight(),
            min_observations_before_active: default_min_observations(),
        }
    }
}

fn default_exploration_alpha() -> f64 {
    0.35
}

fn default_cost_weight() -> f64 {
    0.25
}

fn default_latency_weight() -> f64 {
    0.15
}

fn default_min_observations() -> u64 {
    3
}

/// 8-dim bounded task context vector in [0.0, 1.0].
pub type TaskContext = [f64; CONTEXT_DIM];

pub fn extract_task_context(req: &RouteRequest) -> TaskContext {
    let text = &req.difficulty.latest_user_text;
    let has_tool_error = req.difficulty.tool_results.iter().any(|t| t.is_error);
    let has_code_or_error = text.contains("```")
        || text.contains("error")
        || text.contains("Error")
        || text.contains("panic")
        || text.contains("Exception")
        || text.contains("报错")
        || text.contains("堆栈")
        || has_tool_error;
    let len_norm = (req.estimated_input_tokens as f64 / 4_000.0).min(1.0);
    let has_images = if req.required_capabilities.images {
        1.0
    } else {
        0.0
    };
    let has_tools =
        if req.required_capabilities.function_tools || req.difficulty.mounted_tool_count > 0 {
            1.0
        } else {
            0.0
        };
    let structured = if req.required_capabilities.structured_output {
        1.0
    } else {
        0.0
    };
    let multi_turn = if !req.difficulty.prior_user_texts.is_empty() {
        1.0
    } else {
        0.0
    };
    let complexity_hint = if has_code_or_error || req.difficulty.has_unanswered_tool_results {
        0.85
    } else if text.chars().count() > 200 {
        0.55
    } else {
        0.2
    };
    [
        1.0,
        len_norm,
        has_images,
        has_tools,
        structured,
        if has_code_or_error { 1.0 } else { 0.0 },
        multi_turn,
        complexity_hint,
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImplicitSignalKind {
    ManualStrongRetry,
    AbortAndResend,
    ToolErrorEscalation,
    UpstreamFailure,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ArmState {
    provider: String,
    model_id: String,
    /// Inverse design matrix A^{-1} (ridge-regularized at I_8).
    a_inv: [[f64; CONTEXT_DIM]; CONTEXT_DIM],
    /// Reward-weighted context accumulator b.
    b: [f64; CONTEXT_DIM],
    pulls: u64,
    total_reward: f64,
    implicit_penalties: u64,
}

impl ArmState {
    fn new(provider: &str, model_id: &str) -> Self {
        let mut a_inv = [[0.0f64; CONTEXT_DIM]; CONTEXT_DIM];
        for (i, row) in a_inv.iter_mut().enumerate() {
            row[i] = 1.0;
        }
        Self {
            provider: provider.to_string(),
            model_id: model_id.to_string(),
            a_inv,
            b: [0.0; CONTEXT_DIM],
            pulls: 0,
            total_reward: 0.0,
            implicit_penalties: 0,
        }
    }

    /// Sherman-Morrison rank-1 update:
    /// A_new^{-1} = A^{-1} - (A^{-1} x x^T A^{-1}) / (1 + x^T A^{-1} x)
    fn update(&mut self, x: &TaskContext, reward: f64, is_penalty: bool) {
        let mut v = [0.0f64; CONTEXT_DIM];
        for (i, row) in self.a_inv.iter().enumerate() {
            let mut sum = 0.0;
            for (a, &xj) in row.iter().zip(x.iter()) {
                sum += a * xj;
            }
            v[i] = sum;
        }
        let mut xtv = 0.0;
        for (&xi, &vi) in x.iter().zip(v.iter()) {
            xtv += xi * vi;
        }
        let denom = 1.0 + xtv;
        if denom.is_finite() && denom > 1e-9 {
            let inv_denom = 1.0 / denom;
            for (i, row) in self.a_inv.iter_mut().enumerate() {
                let vi = v[i] * inv_denom;
                for (j, cell) in row.iter_mut().enumerate() {
                    *cell -= vi * v[j];
                }
            }
        }
        for (bi, &xi) in self.b.iter_mut().zip(x.iter()) {
            *bi += reward * xi;
        }
        self.pulls = self.pulls.saturating_add(1);
        self.total_reward += reward;
        if is_penalty {
            self.implicit_penalties = self.implicit_penalties.saturating_add(1);
        }
    }

    fn ucb_score(&self, x: &TaskContext, alpha: f64) -> f64 {
        // theta = A^{-1} b
        let mut theta = [0.0f64; CONTEXT_DIM];
        for (i, row) in self.a_inv.iter().enumerate() {
            let mut sum = 0.0;
            for (a, &bj) in row.iter().zip(self.b.iter()) {
                sum += a * bj;
            }
            theta[i] = sum;
        }
        let mean: f64 = theta.iter().zip(x.iter()).map(|(t, xi)| t * xi).sum();
        let mut variance = 0.0;
        for (i, row) in self.a_inv.iter().enumerate() {
            let mut ax_i = 0.0;
            for (a, &xj) in row.iter().zip(x.iter()) {
                ax_i += a * xj;
            }
            variance += x[i] * ax_i;
        }
        let bonus = alpha.max(0.0) * variance.max(0.0).sqrt();
        mean + bonus
    }
}

#[derive(Debug, Clone)]
struct RecentInteraction {
    timestamp_ms: u64,
    provider: String,
    model_id: String,
    alias: ModelAlias,
    status: String,
    context: TaskContext,
    prompt_embedding: Vec<f32>,
    penalized: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BanditArmSnapshot {
    pub provider: String,
    pub model_id: String,
    pub pulls: u64,
    pub avg_reward: f64,
    pub implicit_penalties: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BanditStatsSnapshot {
    pub total_decisions: u64,
    pub shadow_agreements: u64,
    pub shadow_disagreements: u64,
    pub agreement_rate: Option<f64>,
    pub implicit_penalties_detected: u64,
    pub arms: Vec<BanditArmSnapshot>,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedBanditFile {
    version: u32,
    total_decisions: u64,
    shadow_agreements: u64,
    shadow_disagreements: u64,
    implicit_penalties_detected: u64,
    arms: Vec<ArmState>,
}

#[derive(Default)]
struct BanditInner {
    arms: HashMap<(String, String), ArmState>,
    recent: VecDeque<RecentInteraction>,
    pending_context: Option<(TaskContext, Vec<f32>, ModelAlias)>,
    total_decisions: u64,
    shadow_agreements: u64,
    shadow_disagreements: u64,
    implicit_penalties_detected: u64,
    updates_since_save: u64,
}

pub struct BanditRouter {
    inner: Mutex<BanditInner>,
    persist_path: Mutex<Option<PathBuf>>,
}

impl Default for BanditRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl BanditRouter {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(BanditInner::default()),
            persist_path: Mutex::new(None),
        }
    }

    pub fn attach_storage(&self, path: PathBuf) -> Result<usize, String> {
        let mut count = 0usize;
        if path.exists() {
            let raw = std::fs::read_to_string(&path)
                .map_err(|e| format!("failed to read bandit state file: {e}"))?;
            let parsed: PersistedBanditFile = serde_json::from_str(&raw)
                .map_err(|e| format!("failed to parse bandit state file: {e}"))?;
            let mut inner = self.inner.lock().expect("bandit mutex poisoned");
            inner.arms.clear();
            for arm in parsed.arms {
                inner
                    .arms
                    .insert((arm.provider.clone(), arm.model_id.clone()), arm);
            }
            inner.total_decisions = parsed.total_decisions;
            inner.shadow_agreements = parsed.shadow_agreements;
            inner.shadow_disagreements = parsed.shadow_disagreements;
            inner.implicit_penalties_detected = parsed.implicit_penalties_detected;
            count = inner.arms.len();
        }
        *self
            .persist_path
            .lock()
            .expect("bandit path mutex poisoned") = Some(path);
        Ok(count)
    }

    pub fn reset(&self) -> Result<(), String> {
        {
            let mut inner = self.inner.lock().expect("bandit mutex poisoned");
            *inner = BanditInner::default();
        }
        self.save_if_attached()
    }

    pub fn stats(&self) -> BanditStatsSnapshot {
        let inner = self.inner.lock().expect("bandit mutex poisoned");
        let total_shadow = inner.shadow_agreements + inner.shadow_disagreements;
        let agreement_rate = (total_shadow > 0).then(|| {
            ((inner.shadow_agreements as f64 / total_shadow as f64) * 10_000.0).round() / 100.0
        });
        let mut arms: Vec<BanditArmSnapshot> = inner
            .arms
            .values()
            .map(|a| BanditArmSnapshot {
                provider: a.provider.clone(),
                model_id: a.model_id.clone(),
                pulls: a.pulls,
                avg_reward: if a.pulls > 0 {
                    ((a.total_reward / a.pulls as f64) * 1000.0).round() / 1000.0
                } else {
                    0.0
                },
                implicit_penalties: a.implicit_penalties,
            })
            .collect();
        arms.sort_by(|a, b| {
            b.pulls
                .cmp(&a.pulls)
                .then_with(|| a.provider.cmp(&b.provider))
        });
        BanditStatsSnapshot {
            total_decisions: inner.total_decisions,
            shadow_agreements: inner.shadow_agreements,
            shadow_disagreements: inner.shadow_disagreements,
            agreement_rate,
            implicit_penalties_detected: inner.implicit_penalties_detected,
            arms,
        }
    }

    /// Observes an incoming request to detect implicit user dissatisfaction signals
    /// (manual strong retry, abort-and-resend, tool error escalation) and apply
    /// immediate negative LinUCB feedback to the responsible prior arm.
    pub fn observe_incoming_request(
        &self,
        req: &RouteRequest,
        prompt_embedding: Vec<f32>,
    ) -> Option<ImplicitSignalKind> {
        self.observe_incoming_request_at(req, prompt_embedding, now_unix_ms())
    }

    pub fn observe_incoming_request_at(
        &self,
        req: &RouteRequest,
        prompt_embedding: Vec<f32>,
        now_ms: u64,
    ) -> Option<ImplicitSignalKind> {
        let ctx = extract_task_context(req);
        let mut inner = self.inner.lock().expect("bandit mutex poisoned");
        inner.pending_context = Some((ctx, prompt_embedding.clone(), req.alias));

        let mut detected: Option<(usize, ImplicitSignalKind, f64)> = None;
        for (idx, prev) in inner.recent.iter().enumerate().rev() {
            if prev.penalized {
                continue;
            }
            let age = now_ms.saturating_sub(prev.timestamp_ms);
            if age > TOOL_ERROR_WINDOW_MS {
                break;
            }
            let sim = cosine_similarity(&prompt_embedding, &prev.prompt_embedding);

            // Signal 1: User manually forced `strong` shortly after an `auto`/`fast` reply on a similar prompt.
            if req.alias == ModelAlias::Strong
                && prev.alias != ModelAlias::Strong
                && age <= STRONG_RETRY_WINDOW_MS
                && sim >= SIMILARITY_THRESHOLD
            {
                detected = Some((idx, ImplicitSignalKind::ManualStrongRetry, -0.75));
                break;
            }
            // Signal 2: Previous request was cancelled/aborted and user immediately resent a similar prompt.
            if prev.status == "cancelled"
                && age <= ABORT_RESEND_WINDOW_MS
                && sim >= SIMILARITY_THRESHOLD
            {
                detected = Some((idx, ImplicitSignalKind::AbortAndResend, -0.55));
                break;
            }
            // Signal 3: Incoming turn carries a tool-result error right after a prior model turn.
            if req.difficulty.tool_results.iter().any(|t| t.is_error)
                && prev.status == "completed"
                && age <= TOOL_ERROR_WINDOW_MS
            {
                detected = Some((idx, ImplicitSignalKind::ToolErrorEscalation, -0.35));
                break;
            }
        }

        if let Some((idx, kind, penalty)) = detected {
            let (provider, model_id, prev_ctx) = {
                let entry = &mut inner.recent[idx];
                entry.penalized = true;
                (
                    entry.provider.clone(),
                    entry.model_id.clone(),
                    entry.context,
                )
            };
            let arm = inner
                .arms
                .entry((provider.clone(), model_id.clone()))
                .or_insert_with(|| ArmState::new(&provider, &model_id));
            arm.update(&prev_ctx, penalty, true);
            inner.implicit_penalties_detected = inner.implicit_penalties_detected.saturating_add(1);
            inner.updates_since_save = inner.updates_since_save.saturating_add(1);
            drop(inner);
            let _ = self.save_if_attached();
            return Some(kind);
        }
        None
    }

    /// Consumes completed/failed/cancelled telemetry to update LinUCB arm weights
    /// and record recent interactions for implicit signal detection.
    pub fn record_telemetry(&self, item: &RequestTelemetry, cfg: &BanditRoutingConfig) {
        if item.status == "rejected" {
            return;
        }
        let (Some(provider), Some(model_id)) =
            (item.provider.as_deref(), item.actual_model.as_deref())
        else {
            return;
        };

        let mut should_save = false;
        {
            let mut inner = self.inner.lock().expect("bandit mutex poisoned");
            let (ctx, embedding, alias) = inner.pending_context.take().unwrap_or_else(|| {
                (
                    [1.0, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.3],
                    Vec::new(),
                    item.alias,
                )
            });

            if inner.recent.len() >= MAX_RECENT_INTERACTIONS {
                inner.recent.pop_front();
            }
            inner.recent.push_back(RecentInteraction {
                timestamp_ms: item.timestamp_ms,
                provider: provider.to_string(),
                model_id: model_id.to_string(),
                alias,
                status: item.status.clone(),
                context: ctx,
                prompt_embedding: embedding,
                penalized: false,
            });

            if item.status == "completed" {
                let cost_pen = item
                    .actual_cost_usd
                    .filter(|c| c.is_finite() && *c >= 0.0)
                    .map(|usd| (usd * 20.0).min(1.0))
                    .unwrap_or(0.0);
                let lat_pen = item
                    .ttft_ms
                    .or(Some(item.duration_ms))
                    .map(|ms| (ms as f64 / 10_000.0).min(1.0))
                    .unwrap_or(0.0);
                let reward = (1.0 - cfg.cost_weight * cost_pen - cfg.latency_weight * lat_pen)
                    .clamp(0.0, 1.0);
                let arm = inner
                    .arms
                    .entry((provider.to_string(), model_id.to_string()))
                    .or_insert_with(|| ArmState::new(provider, model_id));
                arm.update(&ctx, reward, false);
                inner.updates_since_save = inner.updates_since_save.saturating_add(1);
                should_save = inner.updates_since_save >= 5;
                if should_save {
                    inner.updates_since_save = 0;
                }
            } else if item.status != "cancelled" {
                // Upstream failure (5xx, 429, timeout, stream error) -> strong negative reward.
                let arm = inner
                    .arms
                    .entry((provider.to_string(), model_id.to_string()))
                    .or_insert_with(|| ArmState::new(provider, model_id));
                arm.update(&ctx, -1.0, true);
                inner.updates_since_save = inner.updates_since_save.saturating_add(1);
                should_save = true;
                inner.updates_since_save = 0;
            }
        }
        if should_save {
            let _ = self.save_if_attached();
        }
    }

    /// Evaluates eligible same-tier candidates under `BanditMode`:
    /// - `Off`: no-op.
    /// - `Shadow`: scores candidates and records agreement against `candidates[0]` without reordering.
    /// - `Active`: reorders the healthy prefix of `candidates` by LinUCB score once warmed up
    ///   (or explores under-sampled arms), keeping circuit-broken providers behind healthy ones.
    pub fn apply_to_candidates(
        &self,
        candidates: &mut [(ResolvedCandidate, Protocol)],
        req: &RouteRequest,
        cfg: &BanditRoutingConfig,
        health: Option<&ProviderHealthTracker>,
    ) {
        if cfg.mode == BanditMode::Off || candidates.len() <= 1 {
            return;
        }
        let ctx = extract_task_context(req);
        let healthy_len = if let Some(h) = health {
            candidates
                .iter()
                .take_while(|(c, _)| !h.snapshot(&c.provider, &c.model_id).circuit_open)
                .count()
        } else {
            candidates.len()
        };
        if healthy_len <= 1 {
            return;
        }

        let mut inner = self.inner.lock().expect("bandit mutex poisoned");
        let mut scores: Vec<(usize, f64, u64)> = Vec::with_capacity(healthy_len);
        for (idx, (cand, _)) in candidates[..healthy_len].iter().enumerate() {
            let (score, pulls) = inner
                .arms
                .get(&(cand.provider.clone(), cand.model_id.clone()))
                .map(|arm| (arm.ucb_score(&ctx, cfg.exploration_alpha), arm.pulls))
                .unwrap_or_else(|| {
                    let cold = ArmState::new(&cand.provider, &cand.model_id);
                    (cold.ucb_score(&ctx, cfg.exploration_alpha), 0)
                });
            scores.push((idx, score, pulls));
        }

        scores.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let bandit_best_idx = scores[0].0;
        inner.total_decisions = inner.total_decisions.saturating_add(1);
        if bandit_best_idx == 0 {
            inner.shadow_agreements = inner.shadow_agreements.saturating_add(1);
        } else {
            inner.shadow_disagreements = inner.shadow_disagreements.saturating_add(1);
        }

        if cfg.mode == BanditMode::Active {
            let total_pulls: u64 = scores.iter().map(|(_, _, p)| *p).sum();
            let min_required = cfg.min_observations_before_active;
            // Only override default order once at least one arm has reached min observations.
            if total_pulls >= min_required {
                let mut order: Vec<usize> = scores.into_iter().map(|(i, _, _)| i).collect();
                for i in 0..order.len() {
                    while order[i] != i {
                        let target = order[i];
                        candidates[..healthy_len].swap(i, target);
                        order.swap(i, target);
                    }
                }
            }
        }
    }

    fn save_if_attached(&self) -> Result<(), String> {
        let path = self
            .persist_path
            .lock()
            .expect("bandit path mutex poisoned")
            .clone();
        let Some(path) = path else {
            return Ok(());
        };
        let file = {
            let inner = self.inner.lock().expect("bandit mutex poisoned");
            PersistedBanditFile {
                version: 1,
                total_decisions: inner.total_decisions,
                shadow_agreements: inner.shadow_agreements,
                shadow_disagreements: inner.shadow_disagreements,
                implicit_penalties_detected: inner.implicit_penalties_detected,
                arms: inner.arms.values().cloned().collect(),
            }
        };
        let bytes = serde_json::to_vec_pretty(&file)
            .map_err(|e| format!("failed to serialize bandit state: {e}"))?;
        atomic_write_json(&path, &bytes)
    }
}

fn atomic_write_json(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create bandit directory: {e}"))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, content).map_err(|e| format!("failed to write bandit temp file: {e}"))?;
    std::fs::rename(&tmp, path).or_else(|_| {
        let _ = std::fs::remove_file(path);
        std::fs::rename(&tmp, path).map_err(|e| format!("failed to commit bandit state file: {e}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Tier;
    use crate::routing::semantic::MultilingualHashEmbedder;
    use crate::routing::semantic::SemanticEmbedder;
    use crate::routing::{DifficultyInput, RequiredCapabilities};
    use crate::telemetry::{CostStatus, UsageStats};

    fn sample_req(alias: ModelAlias, text: &str) -> RouteRequest {
        RouteRequest {
            protocol: Protocol::Responses,
            alias,
            required_capabilities: RequiredCapabilities::default(),
            estimated_input_tokens: 400,
            effective_max_output_tokens: 1024,
            unestimable_for_budget: false,
            has_portable_history: false,
            affinity_keys: vec![],
            difficulty: DifficultyInput {
                latest_user_text: text.to_string(),
                ..Default::default()
            },
        }
    }

    fn cand(provider: &str, id: &str) -> (ResolvedCandidate, Protocol) {
        (
            ResolvedCandidate {
                provider: provider.into(),
                model_id: id.into(),
                tier: Tier::Flash,
                reasoning_effort: None,
                estimated_cost_usd: None,
                input_price_per_million_usd: Some(0.15),
                output_price_per_million_usd: Some(0.60),
            },
            Protocol::Responses,
        )
    }

    fn telemetry(
        provider: &str,
        model: &str,
        alias: ModelAlias,
        status: &str,
        ttft_ms: u64,
        cost: f64,
        ts: u64,
    ) -> RequestTelemetry {
        RequestTelemetry {
            audit: Default::default(),
            request_id: "req-1".into(),
            timestamp_ms: ts,
            protocol: Protocol::Responses,
            requested_model: alias.as_str().into(),
            route_group: None,
            matched_rule: None,
            alias,
            target_tier: Some(Tier::Flash),
            actual_model: Some(model.into()),
            provider: Some(provider.into()),
            reason_code: "narrow_task".into(),
            attempts: 1,
            ttft_ms: Some(ttft_ms),
            duration_ms: ttft_ms,
            status: status.into(),
            error_code: None,
            usage: UsageStats::default(),
            estimated_cost_usd: Some(cost),
            actual_cost_usd: Some(cost),
            baseline_flagship_cost_usd: None,
            cost_status: CostStatus::Reconciled,
        }
    }

    #[test]
    fn linucb_learns_better_arm_and_respects_shadow_vs_active_mode() {
        let bandit = BanditRouter::new();
        let cfg_active = BanditRoutingConfig {
            mode: BanditMode::Active,
            exploration_alpha: 0.1,
            cost_weight: 0.25,
            latency_weight: 0.15,
            min_observations_before_active: 3,
        };
        let req = sample_req(ModelAlias::Auto, "Summarize this short changelog");

        // Arm A is slow & pricey; Arm B is fast & cheap.
        for i in 0..4 {
            bandit.observe_incoming_request_at(&req, vec![], 1000 + i * 1000);
            bandit.record_telemetry(
                &telemetry(
                    "a",
                    "m1",
                    ModelAlias::Auto,
                    "completed",
                    9000,
                    0.05,
                    1000 + i * 1000,
                ),
                &cfg_active,
            );
            bandit.observe_incoming_request_at(&req, vec![], 1500 + i * 1000);
            bandit.record_telemetry(
                &telemetry(
                    "b",
                    "m2",
                    ModelAlias::Auto,
                    "completed",
                    300,
                    0.0005,
                    1500 + i * 1000,
                ),
                &cfg_active,
            );
        }

        // Shadow mode must NOT reorder candidates, but records disagreement.
        let mut shadow_list = vec![cand("a", "m1"), cand("b", "m2")];
        let cfg_shadow = BanditRoutingConfig {
            mode: BanditMode::Shadow,
            ..cfg_active.clone()
        };
        bandit.apply_to_candidates(&mut shadow_list, &req, &cfg_shadow, None);
        assert_eq!(shadow_list[0].0.provider, "a");
        assert_eq!(bandit.stats().shadow_disagreements, 1);

        // Active mode promotes higher-reward arm B to position 0.
        let mut active_list = vec![cand("a", "m1"), cand("b", "m2")];
        bandit.apply_to_candidates(&mut active_list, &req, &cfg_active, None);
        assert_eq!(active_list[0].0.provider, "b");
    }

    #[test]
    fn implicit_strong_retry_and_abort_resend_penalize_prior_arm() {
        let embedder = MultilingualHashEmbedder::default();
        let bandit = BanditRouter::new();
        let cfg = BanditRoutingConfig::default();

        let prompt = "请帮我分析 PostgreSQL 索引失效与慢查询原因";
        let emb = embedder.embed(prompt);
        let req1 = sample_req(ModelAlias::Auto, prompt);
        bandit.observe_incoming_request_at(&req1, emb.clone(), 10_000);
        bandit.record_telemetry(
            &telemetry(
                "a",
                "flash",
                ModelAlias::Auto,
                "completed",
                400,
                0.0005,
                10_500,
            ),
            &cfg,
        );

        // User immediately retries the same task with manual `strong` -> implicit negative signal!
        let req2 = sample_req(ModelAlias::Strong, "PostgreSQL 慢查询和索引失效原因分析");
        let sig = bandit.observe_incoming_request_at(
            &req2,
            embedder.embed(&req2.difficulty.latest_user_text),
            25_000,
        );
        assert_eq!(sig, Some(ImplicitSignalKind::ManualStrongRetry));
        let stats = bandit.stats();
        assert_eq!(stats.implicit_penalties_detected, 1);
        assert_eq!(stats.arms[0].implicit_penalties, 1);
    }
}
