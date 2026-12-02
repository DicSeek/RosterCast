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
use crate::telemetry::{now_unix_ms, CostStatus, RequestTelemetry};

pub mod shadow;
pub use shadow::{
    analyze_shadow_log, analyze_shadow_log_str, BanditShadowCandidateScore, BanditShadowRecord,
    ShadowArmSummary, ShadowDisagreementPair, ShadowLogReport, ShadowPolicyReplay,
    ShadowRecordKind,
};

pub const CONTEXT_DIM: usize = 8;
pub const DEFAULT_DISCOUNT_FACTOR: f64 = 0.99;
const MAX_RECENT_INTERACTIONS: usize = 32;
const MAX_PENDING_CONTEXTS: usize = 256;
const PENDING_CONTEXT_TTL_MS: u64 = 10 * 60 * 1000;
const SHADOW_LOG_COMPACT_INTERVAL: u64 = 256;
const STRONG_RETRY_WINDOW_MS: u64 = 90_000;
const ABORT_RESEND_WINDOW_MS: u64 = 60_000;
const TOOL_ERROR_WINDOW_MS: u64 = 120_000;
const SIMILARITY_THRESHOLD: f32 = 0.55;
const TOOL_ERROR_SIMILARITY_THRESHOLD: f32 = 0.70;
const TOOL_ERROR_PENALTY: f64 = -0.25;

/// Substrings in a tool-error snippet that clearly indicate user refusal or
/// transient external infrastructure issues rather than a model error.
const EXTERNAL_TOOL_ERROR_MARKERS: &[&str] = &[
    "user rejected",
    "user denied",
    "rejected by user",
    "denied by user",
    "cancelled by user",
    "canceled by user",
    "rate limit",
    "too many requests",
    "http 429",
    "timed out",
    "connection refused",
    "network unreachable",
];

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
    /// Opt-in toggle for penalizing prior arms when a follow-up tool turn reports
    /// a new tool error (`ToolErrorEscalation`). Defaults to `false` to prevent
    /// noisy penalties from normal coding-agent build/test/probe failures.
    #[serde(default)]
    pub penalize_tool_errors: bool,
    /// Discounted LinUCB forgetting factor `gamma` in `(0.5, 1.0]`.
    /// `1.0` keeps infinite stationary history; `0.99` (default) gives an effective
    /// ~100-observation window per arm so weights smoothly adapt to upstream drift.
    #[serde(default = "default_discount_factor")]
    pub discount_factor: f64,
}

impl Default for BanditRoutingConfig {
    fn default() -> Self {
        Self {
            mode: BanditMode::Off,
            exploration_alpha: default_exploration_alpha(),
            cost_weight: default_cost_weight(),
            latency_weight: default_latency_weight(),
            min_observations_before_active: default_min_observations(),
            penalize_tool_errors: false,
            discount_factor: default_discount_factor(),
        }
    }
}

fn default_discount_factor() -> f64 {
    DEFAULT_DISCOUNT_FACTOR
}

pub(crate) fn compute_completed_reward(
    actual_cost_usd: Option<f64>,
    ttft_ms: Option<u64>,
    duration_ms: u64,
    cfg: &BanditRoutingConfig,
) -> f64 {
    let cost_pen = actual_cost_usd
        .filter(|c| c.is_finite() && *c >= 0.0)
        .map(|usd| (usd * 20.0).min(1.0))
        .unwrap_or(0.0);
    let lat_pen = ttft_ms
        .or(Some(duration_ms))
        .map(|ms| (ms as f64 / 10_000.0).min(1.0))
        .unwrap_or(0.0);
    (1.0 - cfg.cost_weight * cost_pen - cfg.latency_weight * lat_pen).clamp(0.0, 1.0)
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
pub(crate) struct ArmState {
    provider: String,
    model_id: String,
    /// Inverse design matrix A^{-1} where A = I_8 + V.
    a_inv: [[f64; CONTEXT_DIM]; CONTEXT_DIM],
    /// Discounted outer-product accumulator V = sum gamma^(t-s) x_s x_s^T.
    /// Automatically backfilled from `a_inv` when migrating v1 `bandit_state.json`.
    #[serde(default)]
    v: [[f64; CONTEXT_DIM]; CONTEXT_DIM],
    /// Discounted reward-weighted context accumulator b = sum gamma^(t-s) r_s x_s.
    b: [f64; CONTEXT_DIM],
    pulls: u64,
    total_reward: f64,
    #[serde(default)]
    effective_pulls: f64,
    #[serde(default)]
    discounted_reward: f64,
    implicit_penalties: u64,
}

impl ArmState {
    pub(crate) fn new(provider: &str, model_id: &str) -> Self {
        let mut a_inv = [[0.0f64; CONTEXT_DIM]; CONTEXT_DIM];
        for (i, row) in a_inv.iter_mut().enumerate() {
            row[i] = 1.0;
        }
        Self {
            provider: provider.to_string(),
            model_id: model_id.to_string(),
            a_inv,
            v: [[0.0f64; CONTEXT_DIM]; CONTEXT_DIM],
            b: [0.0; CONTEXT_DIM],
            pulls: 0,
            total_reward: 0.0,
            effective_pulls: 0.0,
            discounted_reward: 0.0,
            implicit_penalties: 0,
        }
    }

    /// Backfills `v`, `effective_pulls`, and `discounted_reward` when loading legacy v1
    /// `bandit_state.json` files so Discounted LinUCB migrates without losing prior learning.
    fn backfill_from_v1_if_needed(&mut self) {
        if self.pulls > 0 && is_zero_matrix(&self.v) {
            if let Some(a) = invert_spd_matrix(&self.a_inv) {
                for i in 0..CONTEXT_DIM {
                    for j in 0..CONTEXT_DIM {
                        let val = if i == j {
                            (a[i][j] - 1.0).max(0.0)
                        } else {
                            a[i][j]
                        };
                        self.v[i][j] = if val.is_finite() { val } else { 0.0 };
                    }
                }
            }
        }
        if self.pulls > 0 && self.effective_pulls <= 0.0 {
            self.effective_pulls = self.pulls as f64;
            self.discounted_reward = self.total_reward;
        }
    }

    /// Discounted LinUCB update (Russac et al. 2019):
    /// - `V_t = gamma * V_{t-1} + x x^T`
    /// - `A_t = I_8 + V_t` (ridge stays fixed at `I_8`, so `A_t` stays strictly SPD)
    /// - `b_t = gamma * b_{t-1} + r x`
    ///
    /// Reduces identically to stationary Sherman-Morrison LinUCB when `gamma = 1.0`.
    pub(crate) fn update(
        &mut self,
        x: &TaskContext,
        reward: f64,
        is_penalty: bool,
        discount_factor: f64,
    ) {
        let gamma = if discount_factor.is_finite() {
            discount_factor.clamp(0.5001, 1.0)
        } else {
            DEFAULT_DISCOUNT_FACTOR
        };
        for (i, row) in self.v.iter_mut().enumerate() {
            let xi = x[i];
            for (j, cell) in row.iter_mut().enumerate() {
                *cell = gamma * (*cell) + xi * x[j];
            }
        }
        for (bi, &xi) in self.b.iter_mut().zip(x.iter()) {
            *bi = gamma * (*bi) + reward * xi;
        }
        let mut a = self.v;
        for (i, row) in a.iter_mut().enumerate() {
            row[i] += 1.0;
        }
        if let Some(inv) = invert_spd_matrix(&a) {
            self.a_inv = inv;
        }
        self.pulls = self.pulls.saturating_add(1);
        self.total_reward += reward;
        self.effective_pulls = gamma * self.effective_pulls + 1.0;
        self.discounted_reward = gamma * self.discounted_reward + reward;
        if is_penalty {
            self.implicit_penalties = self.implicit_penalties.saturating_add(1);
        }
    }

    pub(crate) fn ucb_score(&self, x: &TaskContext, alpha: f64) -> f64 {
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

    fn effective_avg_reward(&self) -> f64 {
        if self.effective_pulls > 1e-9 {
            ((self.discounted_reward / self.effective_pulls) * 1000.0).round() / 1000.0
        } else if self.pulls > 0 {
            ((self.total_reward / self.pulls as f64) * 1000.0).round() / 1000.0
        } else {
            0.0
        }
    }
}

fn is_zero_matrix(m: &[[f64; CONTEXT_DIM]; CONTEXT_DIM]) -> bool {
    m.iter().all(|row| row.iter().all(|&v| v == 0.0))
}

/// Exact Cholesky inversion for an 8×8 symmetric positive-definite matrix (`A = L L^T`).
fn invert_spd_matrix(
    a: &[[f64; CONTEXT_DIM]; CONTEXT_DIM],
) -> Option<[[f64; CONTEXT_DIM]; CONTEXT_DIM]> {
    let mut l = [[0.0f64; CONTEXT_DIM]; CONTEXT_DIM];
    for i in 0..CONTEXT_DIM {
        for j in 0..=i {
            let mut sum = 0.5 * (a[i][j] + a[j][i]);
            for k in 0..j {
                sum -= l[i][k] * l[j][k];
            }
            if i == j {
                if !sum.is_finite() || sum <= 1e-12 {
                    return None;
                }
                l[i][j] = sum.sqrt();
            } else {
                l[i][j] = sum / l[j][j];
            }
        }
    }

    // Invert lower-triangular L -> l_inv.
    let mut l_inv = [[0.0f64; CONTEXT_DIM]; CONTEXT_DIM];
    for i in 0..CONTEXT_DIM {
        l_inv[i][i] = 1.0 / l[i][i];
        for j in 0..i {
            let mut sum = 0.0;
            for k in j..i {
                sum += l[i][k] * l_inv[k][j];
            }
            l_inv[i][j] = -sum / l[i][i];
        }
    }

    // A^{-1} = L^{-T} L^{-1}.
    let mut inv = [[0.0f64; CONTEXT_DIM]; CONTEXT_DIM];
    for i in 0..CONTEXT_DIM {
        for j in i..CONTEXT_DIM {
            let mut sum = 0.0;
            for row_k in &l_inv[j..CONTEXT_DIM] {
                sum += row_k[i] * row_k[j];
            }
            if !sum.is_finite() {
                return None;
            }
            inv[i][j] = sum;
            inv[j][i] = sum;
        }
    }
    Some(inv)
}

#[derive(Debug, Clone)]
struct PendingContext {
    timestamp_ms: u64,
    context: TaskContext,
    prompt_embedding: Vec<f32>,
    alias: ModelAlias,
    had_tools: bool,
    tool_error_count: usize,
}

#[derive(Debug, Clone)]
struct PendingShadowDecision {
    timestamp_ms: u64,
    mode: BanditMode,
    alias: ModelAlias,
    context: TaskContext,
    baseline_provider: String,
    baseline_model_id: String,
    bandit_provider: String,
    bandit_model_id: String,
    agreed: bool,
    candidates: Vec<BanditShadowCandidateScore>,
}

#[derive(Debug, Clone)]
struct RecentInteraction {
    request_id: String,
    timestamp_ms: u64,
    provider: String,
    model_id: String,
    alias: ModelAlias,
    status: String,
    context: TaskContext,
    prompt_embedding: Vec<f32>,
    had_tools: bool,
    tool_error_count: usize,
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
    #[serde(default)]
    pub shadow_log_entries: usize,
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
    pending_contexts: HashMap<String, PendingContext>,
    pending_shadow_decisions: HashMap<String, PendingShadowDecision>,
    total_decisions: u64,
    shadow_agreements: u64,
    shadow_disagreements: u64,
    implicit_penalties_detected: u64,
    updates_since_save: u64,
    shadow_log_entries: usize,
    shadow_appends_since_compact: u64,
}

pub struct BanditRouter {
    inner: Mutex<BanditInner>,
    persist_path: Mutex<Option<PathBuf>>,
    shadow_log_path: Mutex<Option<PathBuf>>,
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
            shadow_log_path: Mutex::new(None),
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
            for mut arm in parsed.arms {
                arm.backfill_from_v1_if_needed();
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

    /// Attaches a sanitized JSONL log path (`bandit_shadow.jsonl`) for Shadow/Active decision records.
    /// Does not create or write the file until a non-`Off` decision completes.
    pub fn attach_shadow_log(&self, path: PathBuf) -> Result<usize, String> {
        let mut path_guard = self
            .shadow_log_path
            .lock()
            .expect("bandit shadow path mutex poisoned");
        let count = if path.exists() {
            shadow::count_shadow_log_entries(&path)
        } else {
            0
        };
        {
            let mut inner = self.inner.lock().expect("bandit mutex poisoned");
            inner.shadow_log_entries = count;
        }
        *path_guard = Some(path);
        Ok(count)
    }

    pub fn shadow_log_path(&self) -> Option<PathBuf> {
        self.shadow_log_path
            .lock()
            .expect("bandit shadow path mutex poisoned")
            .clone()
    }

    pub fn reset(&self) -> Result<(), String> {
        let shadow_guard = self
            .shadow_log_path
            .lock()
            .expect("bandit shadow path mutex poisoned");
        {
            let mut inner = self.inner.lock().expect("bandit mutex poisoned");
            *inner = BanditInner::default();
        }
        if let Some(shadow_path) = shadow_guard.as_ref() {
            if shadow_path.exists() {
                let _ = std::fs::remove_file(shadow_path);
            }
        }
        drop(shadow_guard);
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
                avg_reward: a.effective_avg_reward(),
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
            shadow_log_entries: inner.shadow_log_entries,
            arms,
        }
    }

    /// Observes an incoming request to detect implicit user dissatisfaction signals
    /// (manual strong retry, abort-and-resend, opt-in tool error escalation) and apply
    /// immediate negative LinUCB feedback to the responsible prior arm.
    ///
    /// No-op when `cfg.mode == BanditMode::Off` (never mutates state or writes disk).
    pub fn observe_incoming_request(
        &self,
        request_id: &str,
        req: &RouteRequest,
        prompt_embedding: Vec<f32>,
        cfg: &BanditRoutingConfig,
    ) -> Option<ImplicitSignalKind> {
        self.observe_incoming_request_at(request_id, req, prompt_embedding, cfg, now_unix_ms())
    }

    pub fn observe_incoming_request_at(
        &self,
        request_id: &str,
        req: &RouteRequest,
        prompt_embedding: Vec<f32>,
        cfg: &BanditRoutingConfig,
        now_ms: u64,
    ) -> Option<ImplicitSignalKind> {
        if cfg.mode == BanditMode::Off {
            return None;
        }
        let ctx = extract_task_context(req);
        let had_tools =
            req.required_capabilities.function_tools || req.difficulty.mounted_tool_count > 0;
        let error_tool_snippets: Vec<&str> = req
            .difficulty
            .tool_results
            .iter()
            .filter(|t| t.is_error)
            .map(|t| t.text_snippet.as_str())
            .collect();
        let tool_error_count = error_tool_snippets.len();

        let mut inner = self.inner.lock().expect("bandit mutex poisoned");
        inner
            .pending_contexts
            .retain(|_, v| now_ms.saturating_sub(v.timestamp_ms) <= PENDING_CONTEXT_TTL_MS);
        if !request_id.is_empty() {
            if !inner.pending_contexts.contains_key(request_id)
                && inner.pending_contexts.len() >= MAX_PENDING_CONTEXTS
            {
                if let Some(oldest_key) = inner
                    .pending_contexts
                    .iter()
                    .min_by_key(|(_, v)| v.timestamp_ms)
                    .map(|(k, _)| k.clone())
                {
                    inner.pending_contexts.remove(&oldest_key);
                }
            }
            inner.pending_contexts.insert(
                request_id.to_string(),
                PendingContext {
                    timestamp_ms: now_ms,
                    context: ctx,
                    prompt_embedding: prompt_embedding.clone(),
                    alias: req.alias,
                    had_tools,
                    tool_error_count,
                },
            );
        }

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
            // Signal 3 (opt-in + denoised): Incoming tool-result continuation introduces a new
            // non-external tool error right after a prior tool-capable turn on the same task.
            if cfg.penalize_tool_errors
                && req.difficulty.has_unanswered_tool_results
                && prev.status == "completed"
                && prev.had_tools
                && age <= TOOL_ERROR_WINDOW_MS
                && sim >= TOOL_ERROR_SIMILARITY_THRESHOLD
                && tool_error_count > prev.tool_error_count
            {
                let new_errors = &error_tool_snippets[prev.tool_error_count..];
                if new_errors
                    .iter()
                    .any(|snippet| !is_external_tool_error(snippet))
                {
                    detected = Some((
                        idx,
                        ImplicitSignalKind::ToolErrorEscalation,
                        TOOL_ERROR_PENALTY,
                    ));
                    break;
                }
            }
        }

        if let Some((idx, kind, penalty)) = detected {
            let (prev_req_id, provider, model_id, prev_alias, prev_ctx) = {
                let entry = &mut inner.recent[idx];
                entry.penalized = true;
                (
                    entry.request_id.clone(),
                    entry.provider.clone(),
                    entry.model_id.clone(),
                    entry.alias,
                    entry.context,
                )
            };
            let arm = inner
                .arms
                .entry((provider.clone(), model_id.clone()))
                .or_insert_with(|| ArmState::new(&provider, &model_id));
            arm.update(&prev_ctx, penalty, true, cfg.discount_factor);
            inner.implicit_penalties_detected = inner.implicit_penalties_detected.saturating_add(1);
            inner.updates_since_save = inner.updates_since_save.saturating_add(1);
            drop(inner);
            let _ = self.save_if_attached();
            self.append_shadow_record_if_attached(BanditShadowRecord {
                kind: ShadowRecordKind::ImplicitPenalty,
                timestamp_ms: now_ms,
                request_id: prev_req_id,
                mode: cfg.mode,
                alias: prev_alias,
                target_tier: None,
                context: prev_ctx,
                baseline_provider: provider.clone(),
                baseline_model_id: model_id.clone(),
                bandit_provider: provider.clone(),
                bandit_model_id: model_id.clone(),
                executed_provider: provider,
                executed_model_id: model_id,
                agreed: true,
                candidates: Vec::new(),
                status: "implicit_penalty".to_string(),
                ttft_ms: None,
                duration_ms: 0,
                actual_cost_usd: None,
                cost_status: CostStatus::UnknownUsage,
                cache_hit_ratio: None,
                computed_reward: penalty,
                implicit_penalty: Some(kind),
            });
            return Some(kind);
        }
        None
    }

    /// Consumes completed/failed/cancelled telemetry to update LinUCB arm weights
    /// and record recent interactions for implicit signal detection.
    ///
    /// When `cfg.mode == BanditMode::Off`, this is a strict no-op on arm weights
    /// and persistence (never writes to disk).
    pub fn record_telemetry(&self, item: &RequestTelemetry, cfg: &BanditRoutingConfig) {
        if cfg.mode == BanditMode::Off {
            let mut inner = self.inner.lock().expect("bandit mutex poisoned");
            inner.pending_contexts.remove(&item.request_id);
            inner.pending_shadow_decisions.remove(&item.request_id);
            return;
        }
        if item.status == "rejected" {
            let mut inner = self.inner.lock().expect("bandit mutex poisoned");
            inner.pending_contexts.remove(&item.request_id);
            inner.pending_shadow_decisions.remove(&item.request_id);
            return;
        }
        let (Some(provider), Some(model_id)) =
            (item.provider.as_deref(), item.actual_model.as_deref())
        else {
            let mut inner = self.inner.lock().expect("bandit mutex poisoned");
            inner.pending_contexts.remove(&item.request_id);
            inner.pending_shadow_decisions.remove(&item.request_id);
            return;
        };

        let mut should_save = false;
        let shadow_record: Option<BanditShadowRecord>;
        {
            let mut inner = self.inner.lock().expect("bandit mutex poisoned");
            let (ctx, embedding, alias, had_tools, tool_error_count) = inner
                .pending_contexts
                .remove(&item.request_id)
                .map(|p| {
                    (
                        p.context,
                        p.prompt_embedding,
                        p.alias,
                        p.had_tools,
                        p.tool_error_count,
                    )
                })
                .unwrap_or_else(|| {
                    (
                        [1.0, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.3],
                        Vec::new(),
                        item.alias,
                        false,
                        0,
                    )
                });
            let pending_shadow = inner.pending_shadow_decisions.remove(&item.request_id);

            if inner.recent.len() >= MAX_RECENT_INTERACTIONS {
                inner.recent.pop_front();
            }
            inner.recent.push_back(RecentInteraction {
                request_id: item.request_id.clone(),
                timestamp_ms: item.timestamp_ms,
                provider: provider.to_string(),
                model_id: model_id.to_string(),
                alias,
                status: item.status.clone(),
                context: ctx,
                prompt_embedding: embedding,
                had_tools,
                tool_error_count,
                penalized: false,
            });

            let computed_reward = if item.status == "completed" {
                let reward = compute_completed_reward(
                    item.actual_cost_usd,
                    item.ttft_ms,
                    item.duration_ms,
                    cfg,
                );
                let arm = inner
                    .arms
                    .entry((provider.to_string(), model_id.to_string()))
                    .or_insert_with(|| ArmState::new(provider, model_id));
                arm.update(&ctx, reward, false, cfg.discount_factor);
                inner.updates_since_save = inner.updates_since_save.saturating_add(1);
                should_save = inner.updates_since_save >= 5;
                if should_save {
                    inner.updates_since_save = 0;
                }
                reward
            } else if item.status != "cancelled" {
                // Upstream failure (5xx, 429, timeout, stream error) -> strong negative reward.
                let arm = inner
                    .arms
                    .entry((provider.to_string(), model_id.to_string()))
                    .or_insert_with(|| ArmState::new(provider, model_id));
                arm.update(&ctx, -1.0, true, cfg.discount_factor);
                inner.updates_since_save = inner.updates_since_save.saturating_add(1);
                should_save = true;
                inner.updates_since_save = 0;
                -1.0
            } else {
                0.0
            };

            shadow_record = pending_shadow.map(|ps| BanditShadowRecord {
                kind: ShadowRecordKind::Decision,
                timestamp_ms: item.timestamp_ms,
                request_id: item.request_id.clone(),
                mode: ps.mode,
                alias: ps.alias,
                target_tier: item.target_tier,
                context: ps.context,
                baseline_provider: ps.baseline_provider,
                baseline_model_id: ps.baseline_model_id,
                bandit_provider: ps.bandit_provider,
                bandit_model_id: ps.bandit_model_id,
                executed_provider: provider.to_string(),
                executed_model_id: model_id.to_string(),
                agreed: ps.agreed,
                candidates: ps.candidates,
                status: item.status.clone(),
                ttft_ms: item.ttft_ms,
                duration_ms: item.duration_ms,
                actual_cost_usd: item.actual_cost_usd,
                cost_status: item.cost_status,
                cache_hit_ratio: item.usage.cache_hit_ratio(),
                computed_reward,
                implicit_penalty: None,
            });
        }
        if should_save {
            let _ = self.save_if_attached();
        }
        if let Some(rec) = shadow_record {
            self.append_shadow_record_if_attached(rec);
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
        self.apply_to_candidates_for_request(None, candidates, req, cfg, health);
    }

    pub fn apply_to_candidates_for_request(
        &self,
        request_id: Option<&str>,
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

        let now_ms = now_unix_ms();
        let mut inner = self.inner.lock().expect("bandit mutex poisoned");
        let mut scores: Vec<(usize, f64, u64)> = Vec::with_capacity(healthy_len);
        let mut logged_candidates: Vec<BanditShadowCandidateScore> =
            Vec::with_capacity(healthy_len);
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
            logged_candidates.push(BanditShadowCandidateScore {
                provider: cand.provider.clone(),
                model_id: cand.model_id.clone(),
                ucb_score: (score * 10_000.0).round() / 10_000.0,
                pulls,
            });
        }

        scores.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let bandit_best_idx = scores[0].0;
        let agreed = bandit_best_idx == 0;
        inner.total_decisions = inner.total_decisions.saturating_add(1);
        if agreed {
            inner.shadow_agreements = inner.shadow_agreements.saturating_add(1);
        } else {
            inner.shadow_disagreements = inner.shadow_disagreements.saturating_add(1);
        }

        if let Some(req_id) = request_id.filter(|id| !id.is_empty()) {
            inner
                .pending_shadow_decisions
                .retain(|_, v| now_ms.saturating_sub(v.timestamp_ms) <= PENDING_CONTEXT_TTL_MS);
            if !inner.pending_shadow_decisions.contains_key(req_id)
                && inner.pending_shadow_decisions.len() >= MAX_PENDING_CONTEXTS
            {
                if let Some(oldest) = inner
                    .pending_shadow_decisions
                    .iter()
                    .min_by_key(|(_, v)| v.timestamp_ms)
                    .map(|(k, _)| k.clone())
                {
                    inner.pending_shadow_decisions.remove(&oldest);
                }
            }
            inner.pending_shadow_decisions.insert(
                req_id.to_string(),
                PendingShadowDecision {
                    timestamp_ms: now_ms,
                    mode: cfg.mode,
                    alias: req.alias,
                    context: ctx,
                    baseline_provider: candidates[0].0.provider.clone(),
                    baseline_model_id: candidates[0].0.model_id.clone(),
                    bandit_provider: candidates[bandit_best_idx].0.provider.clone(),
                    bandit_model_id: candidates[bandit_best_idx].0.model_id.clone(),
                    agreed,
                    candidates: logged_candidates,
                },
            );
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

    fn append_shadow_record_if_attached(&self, record: BanditShadowRecord) {
        let path_guard = self
            .shadow_log_path
            .lock()
            .expect("bandit shadow path mutex poisoned");
        let Some(path) = path_guard.as_ref() else {
            return;
        };
        let is_decision = record.kind == ShadowRecordKind::Decision;
        if let Err(err) = shadow::append_shadow_record(path, &record) {
            tracing::warn!(error = %err, "写入 Bandit Shadow 决策日志失败");
            return;
        }
        let should_compact = {
            let mut inner = self.inner.lock().expect("bandit mutex poisoned");
            if is_decision {
                inner.shadow_log_entries = inner.shadow_log_entries.saturating_add(1);
            }
            inner.shadow_appends_since_compact =
                inner.shadow_appends_since_compact.saturating_add(1);
            if inner.shadow_appends_since_compact >= SHADOW_LOG_COMPACT_INTERVAL {
                inner.shadow_appends_since_compact = 0;
                true
            } else {
                false
            }
        };
        if should_compact {
            if let Ok(kept_decisions) = shadow::compact_shadow_log_if_needed(path) {
                let mut inner = self.inner.lock().expect("bandit mutex poisoned");
                inner.shadow_log_entries = kept_decisions;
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
                version: 2,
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

fn is_external_tool_error(snippet: &str) -> bool {
    let lower = snippet.to_ascii_lowercase();
    EXTERNAL_TOOL_ERROR_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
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
    use crate::routing::{DifficultyInput, RequiredCapabilities, ToolResultSignal};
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
                cache_read_price_per_million_usd: None,
                cache_write_price_per_million_usd: None,
            },
            Protocol::Responses,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn telemetry(
        request_id: &str,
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
            request_id: request_id.into(),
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
            penalize_tool_errors: false,
            discount_factor: 0.99,
        };
        let req = sample_req(ModelAlias::Auto, "Summarize this short changelog");

        // Arm A is slow & pricey; Arm B is fast & cheap.
        for i in 0..4 {
            let req_a = format!("req-a-{i}");
            bandit.observe_incoming_request_at(&req_a, &req, vec![], &cfg_active, 1000 + i * 1000);
            bandit.record_telemetry(
                &telemetry(
                    &req_a,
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
            let req_b = format!("req-b-{i}");
            bandit.observe_incoming_request_at(&req_b, &req, vec![], &cfg_active, 1500 + i * 1000);
            bandit.record_telemetry(
                &telemetry(
                    &req_b,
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
        let cfg = BanditRoutingConfig {
            mode: BanditMode::Shadow,
            ..Default::default()
        };

        let prompt = "请帮我分析 PostgreSQL 索引失效与慢查询原因";
        let emb = embedder.embed(prompt);
        let req1 = sample_req(ModelAlias::Auto, prompt);
        bandit.observe_incoming_request_at("req-1", &req1, emb.clone(), &cfg, 10_000);
        bandit.record_telemetry(
            &telemetry(
                "req-1",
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
            "req-2",
            &req2,
            embedder.embed(&req2.difficulty.latest_user_text),
            &cfg,
            25_000,
        );
        assert_eq!(sig, Some(ImplicitSignalKind::ManualStrongRetry));
        let stats = bandit.stats();
        assert_eq!(stats.implicit_penalties_detected, 1);
        assert_eq!(stats.arms[0].implicit_penalties, 1);
    }

    #[test]
    fn off_mode_never_mutates_state_or_writes_disk() {
        let dir = std::env::temp_dir().join(format!(
            "rostercast_bandit_off_{}_{}",
            std::process::id(),
            now_unix_ms()
        ));
        let path = dir.join("bandit_state.json");
        let bandit = BanditRouter::new();
        bandit.attach_storage(path.clone()).unwrap();
        let cfg_off = BanditRoutingConfig::default();
        assert_eq!(cfg_off.mode, BanditMode::Off);

        let embedder = MultilingualHashEmbedder::default();
        let req = sample_req(ModelAlias::Auto, "hello world");
        let emb = embedder.embed("hello world");

        // Trigger well over the 5-update flush threshold plus upstream failures and retries.
        for i in 0..8 {
            let id = format!("off-req-{i}");
            assert_eq!(
                bandit.observe_incoming_request_at(&id, &req, emb.clone(), &cfg_off, 1000 + i * 10),
                None
            );
            bandit.record_telemetry(
                &telemetry(
                    &id,
                    "a",
                    "m1",
                    ModelAlias::Auto,
                    if i == 7 {
                        "upstream_error_status"
                    } else {
                        "completed"
                    },
                    300,
                    0.001,
                    1005 + i * 10,
                ),
                &cfg_off,
            );
        }

        let stats = bandit.stats();
        assert!(stats.arms.is_empty(), "Off mode must not learn arms");
        assert_eq!(stats.total_decisions, 0);
        assert_eq!(stats.implicit_penalties_detected, 0);
        assert!(
            !path.exists(),
            "Off mode must never create or write bandit_state.json on disk"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_context_is_isolated_by_request_id_under_interleaved_requests() {
        let embedder = MultilingualHashEmbedder::default();
        let bandit = BanditRouter::new();
        let cfg = BanditRoutingConfig {
            mode: BanditMode::Shadow,
            ..Default::default()
        };

        let prompt_a = "请帮我排查 Rust 异步死锁与 RwLock 锁顺序问题";
        let prompt_b = "写一首关于秋天落叶的短诗";
        let mut req_a = sample_req(ModelAlias::Auto, prompt_a);
        req_a.required_capabilities.function_tools = true;
        let req_b = sample_req(ModelAlias::Fast, prompt_b);

        // Interleave: A starts, B starts before A finishes, B finishes first, then A finishes.
        bandit.observe_incoming_request_at("req-a", &req_a, embedder.embed(prompt_a), &cfg, 10_000);
        bandit.observe_incoming_request_at("req-b", &req_b, embedder.embed(prompt_b), &cfg, 10_100);

        bandit.record_telemetry(
            &telemetry(
                "req-b",
                "p-b",
                "model-b",
                ModelAlias::Fast,
                "completed",
                200,
                0.001,
                10_200,
            ),
            &cfg,
        );
        bandit.record_telemetry(
            &telemetry(
                "req-a",
                "p-a",
                "model-a",
                ModelAlias::Auto,
                "completed",
                400,
                0.002,
                10_300,
            ),
            &cfg,
        );

        // Now retry prompt A with manual `strong`: it must penalize `p-a/model-a`, NOT `p-b/model-b`!
        let retry_a = sample_req(ModelAlias::Strong, "Rust 异步死锁和 RwLock 锁顺序排查");
        let sig = bandit.observe_incoming_request_at(
            "req-a-retry",
            &retry_a,
            embedder.embed(&retry_a.difficulty.latest_user_text),
            &cfg,
            15_000,
        );
        assert_eq!(sig, Some(ImplicitSignalKind::ManualStrongRetry));

        let stats = bandit.stats();
        let arm_a = stats
            .arms
            .iter()
            .find(|a| a.provider == "p-a")
            .expect("arm a recorded");
        let arm_b = stats
            .arms
            .iter()
            .find(|a| a.provider == "p-b")
            .expect("arm b recorded");
        assert_eq!(arm_a.implicit_penalties, 1, "model-a should be penalized");
        assert_eq!(
            arm_b.implicit_penalties, 0,
            "concurrent model-b must not be contaminated by req-a"
        );
    }

    #[test]
    fn tool_error_escalation_is_opt_in_and_denoised() {
        let embedder = MultilingualHashEmbedder::default();
        let bandit = BanditRouter::new();
        let cfg_default = BanditRoutingConfig {
            mode: BanditMode::Shadow,
            ..Default::default()
        };
        assert!(!cfg_default.penalize_tool_errors);

        let prompt = "修复 crates/router-core 中的路由选择器测试失败";
        let emb = embedder.embed(prompt);
        let mut req_turn1 = sample_req(ModelAlias::Auto, prompt);
        req_turn1.required_capabilities.function_tools = true;
        bandit.observe_incoming_request_at("t1", &req_turn1, emb.clone(), &cfg_default, 10_000);
        bandit.record_telemetry(
            &telemetry(
                "t1",
                "p1",
                "m1",
                ModelAlias::Auto,
                "completed",
                300,
                0.001,
                10_500,
            ),
            &cfg_default,
        );

        // Build a follow-up tool-result error turn for the same task.
        let mut req_tool_err = sample_req(ModelAlias::Auto, prompt);
        req_tool_err.required_capabilities.function_tools = true;
        req_tool_err.difficulty.has_unanswered_tool_results = true;
        req_tool_err.difficulty.tool_results.push(ToolResultSignal {
            is_error: true,
            text_snippet: "invalid argument: unknown field 'foo'".into(),
        });

        // 1) Disabled by default: must NOT trigger ToolErrorEscalation.
        assert_eq!(
            bandit.observe_incoming_request_at(
                "t2-off",
                &req_tool_err,
                emb.clone(),
                &cfg_default,
                12_000
            ),
            None
        );

        // 2) Enabled, but external user rejection must be ignored as noise.
        let cfg_enabled = BanditRoutingConfig {
            mode: BanditMode::Shadow,
            penalize_tool_errors: true,
            ..Default::default()
        };
        let mut req_user_denied = req_tool_err.clone();
        req_user_denied.difficulty.tool_results[0].text_snippet =
            "Error: user rejected tool execution".into();
        assert_eq!(
            bandit.observe_incoming_request_at(
                "t2-denied",
                &req_user_denied,
                emb.clone(),
                &cfg_enabled,
                12_500,
            ),
            None
        );

        // 3) Enabled, but unrelated session prompt must NOT blame p1/m1.
        let unrelated_prompt = "帮我写一份东京五日游行程攻略";
        let mut req_unrelated = req_tool_err.clone();
        req_unrelated.difficulty.latest_user_text = unrelated_prompt.into();
        assert_eq!(
            bandit.observe_incoming_request_at(
                "t2-unrelated",
                &req_unrelated,
                embedder.embed(unrelated_prompt),
                &cfg_enabled,
                13_000,
            ),
            None
        );

        // 4) Enabled, same task + active tool-result turn + new actionable error -> triggers once!
        assert_eq!(
            bandit.observe_incoming_request_at(
                "t2",
                &req_tool_err,
                emb.clone(),
                &cfg_enabled,
                14_000
            ),
            Some(ImplicitSignalKind::ToolErrorEscalation)
        );
        bandit.record_telemetry(
            &telemetry(
                "t2",
                "p2",
                "m2",
                ModelAlias::Auto,
                "completed",
                350,
                0.002,
                14_500,
            ),
            &cfg_enabled,
        );

        // 5) Subsequent tool turn succeeds, carrying the historical error + new ok result:
        //    must NOT re-trigger ToolErrorEscalation against p2/m2!
        let mut req_turn3_ok = req_tool_err.clone();
        req_turn3_ok.difficulty.tool_results.push(ToolResultSignal {
            is_error: false,
            text_snippet: "all tests passed".into(),
        });
        assert_eq!(
            bandit.observe_incoming_request_at("t3", &req_turn3_ok, emb, &cfg_enabled, 16_000),
            None
        );

        let stats = bandit.stats();
        assert_eq!(stats.implicit_penalties_detected, 1);
        let arm1 = stats.arms.iter().find(|a| a.provider == "p1").unwrap();
        let arm2 = stats.arms.iter().find(|a| a.provider == "p2").unwrap();
        assert_eq!(arm1.implicit_penalties, 1);
        assert_eq!(arm2.implicit_penalties, 0);
    }

    #[test]
    fn discounted_linucb_adapts_to_non_stationary_regime_shift() {
        let req = sample_req(ModelAlias::Auto, "Explain Rust borrow checker lifetimes");
        let ctx = extract_task_context(&req);

        // Cholesky inverse sanity check after mixed context updates.
        let mut arm_check = ArmState::new("p", "m");
        for i in 0..10 {
            let mut x = ctx;
            x[1] = (i as f64) * 0.1;
            x[5] = if i % 2 == 0 { 1.0 } else { 0.0 };
            arm_check.update(&x, 0.8, false, 0.95);
        }
        let mut a = arm_check.v;
        for (i, row) in a.iter_mut().enumerate() {
            row[i] += 1.0;
        }
        for (i, a_row) in a.iter().enumerate() {
            for j in 0..CONTEXT_DIM {
                let prod: f64 = a_row
                    .iter()
                    .zip(arm_check.a_inv.iter())
                    .map(|(&a_ik, inv_row)| a_ik * inv_row[j])
                    .sum();
                let expected = if i == j { 1.0 } else { 0.0 };
                assert!(
                    (prod - expected).abs() < 1e-11,
                    "A * A^-1 mismatch at ({i},{j}): {prod}"
                );
            }
        }

        // Regime shift: Arm A starts fast & cheap for 35 rounds, then degrades badly for 20 rounds.
        let run_scenario = |gamma: f64| -> (f64, f64) {
            let mut arm_a = ArmState::new("a", "m1");
            let mut arm_b = ArmState::new("b", "m2");
            for _ in 0..35 {
                arm_a.update(&ctx, 0.95, false, gamma);
                arm_b.update(&ctx, 0.50, false, gamma);
            }
            for _ in 0..20 {
                arm_a.update(&ctx, 0.10, false, gamma);
                arm_b.update(&ctx, 0.92, false, gamma);
            }
            (arm_a.ucb_score(&ctx, 0.05), arm_b.ucb_score(&ctx, 0.05))
        };

        let (disc_a, disc_b) = run_scenario(0.92);
        assert!(
            disc_b > disc_a,
            "Discounted LinUCB (gamma=0.92) should adapt to regime shift: B={disc_b}, A={disc_a}"
        );
        let (stat_a, stat_b) = run_scenario(1.0);
        assert!(
            (disc_b - disc_a) > (stat_b - stat_a),
            "Discounted LinUCB should separate the improved arm more decisively than stationary LinUCB"
        );
    }

    #[test]
    fn shadow_log_writes_sanitized_jsonl_and_replays_off_policy_presets() {
        let dir = std::env::temp_dir().join(format!(
            "rostercast_bandit_shadow_{}_{}",
            std::process::id(),
            now_unix_ms()
        ));
        let state_path = dir.join("bandit_state.json");
        let log_path = dir.join("bandit_shadow.jsonl");
        let bandit = BanditRouter::new();
        bandit.attach_storage(state_path).unwrap();
        bandit.attach_shadow_log(log_path.clone()).unwrap();

        let cfg_shadow = BanditRoutingConfig {
            mode: BanditMode::Shadow,
            discount_factor: 0.99,
            ..Default::default()
        };
        let prompt = "SECRET_PROMPT_SENTINEL_MUST_NOT_LEAK";
        let req = sample_req(ModelAlias::Auto, prompt);
        let embedder = MultilingualHashEmbedder::default();
        let emb = embedder.embed(prompt);

        for i in 0..6 {
            let req_id = format!("shadow-req-{i}");
            bandit.observe_incoming_request_at(
                &req_id,
                &req,
                emb.clone(),
                &cfg_shadow,
                1000 + i * 1000,
            );
            let mut cands = if i % 2 == 0 {
                vec![cand("a", "m1"), cand("b", "m2")]
            } else {
                vec![cand("b", "m2"), cand("a", "m1")]
            };
            bandit.apply_to_candidates_for_request(
                Some(&req_id),
                &mut cands,
                &req,
                &cfg_shadow,
                None,
            );
            let (prov, model, ttft, cost) = if i % 2 == 0 {
                ("a", "m1", 8000, 0.04)
            } else {
                ("b", "m2", 300, 0.001)
            };
            bandit.record_telemetry(
                &telemetry(
                    &req_id,
                    prov,
                    model,
                    ModelAlias::Auto,
                    "completed",
                    ttft,
                    cost,
                    1100 + i * 1000,
                ),
                &cfg_shadow,
            );
        }

        let raw_log = std::fs::read_to_string(&log_path).expect("shadow log created");
        assert!(
            !raw_log.contains("SECRET_PROMPT_SENTINEL_MUST_NOT_LEAK"),
            "shadow log must never contain raw prompt text"
        );

        let report = analyze_shadow_log(&log_path).expect("analyze shadow log");
        assert_eq!(report.total_decisions, 6);
        assert_eq!(report.shadow_decisions, 6);
        assert_eq!(report.arms.len(), 2);
        assert_eq!(report.policy_replays.len(), 5);
        assert!(report
            .policy_replays
            .iter()
            .any(|r| r.matched_decisions > 0));
        assert_eq!(bandit.stats().shadow_log_entries, 6);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
