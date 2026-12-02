//! Sanitized Bandit Shadow decision logging & offline counterfactual replay.
//!
//! Records strictly numeric/identifier telemetry (`bandit_shadow.jsonl`) — zero
//! prompts, code, tool arguments, or secrets — so users running Shadow mode can
//! evaluate forgetting factors (`discount_factor`) and reward weights on their
//! own real traffic before enabling Active mode.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::config::{ModelAlias, Tier};
use crate::telemetry::CostStatus;

use super::{
    compute_completed_reward, ArmState, BanditMode, BanditRoutingConfig, ImplicitSignalKind,
    TaskContext,
};

pub const MAX_SHADOW_LOG_LINES: usize = 10_000;
const SHADOW_LOG_KEEP_LINES: usize = 5_000;
const BALANCED_COST_WEIGHT: f64 = 0.25;
const BALANCED_LATENCY_WEIGHT: f64 = 0.15;

static SHADOW_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BanditShadowCandidateScore {
    pub provider: String,
    pub model_id: String,
    pub ucb_score: f64,
    pub pulls: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShadowRecordKind {
    #[default]
    Decision,
    ImplicitPenalty,
}

/// One sanitized JSONL entry in `bandit_shadow.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BanditShadowRecord {
    #[serde(default)]
    pub kind: ShadowRecordKind,
    pub timestamp_ms: u64,
    pub request_id: String,
    pub mode: BanditMode,
    pub alias: ModelAlias,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_tier: Option<Tier>,
    pub context: TaskContext,
    pub baseline_provider: String,
    pub baseline_model_id: String,
    pub bandit_provider: String,
    pub bandit_model_id: String,
    pub executed_provider: String,
    pub executed_model_id: String,
    pub agreed: bool,
    #[serde(default)]
    pub candidates: Vec<BanditShadowCandidateScore>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_cost_usd: Option<f64>,
    pub cost_status: CostStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_hit_ratio: Option<f64>,
    pub computed_reward: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub implicit_penalty: Option<ImplicitSignalKind>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShadowArmSummary {
    pub provider: String,
    pub model_id: String,
    pub executed_count: usize,
    pub completed_count: usize,
    pub success_rate_pct: f64,
    pub avg_ttft_ms: Option<u64>,
    pub avg_cost_usd: Option<f64>,
    pub avg_reward: f64,
    pub implicit_penalties: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowDisagreementPair {
    pub baseline: String,
    pub bandit: String,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShadowPolicyReplay {
    pub preset_name: String,
    pub discount_factor: f64,
    pub exploration_alpha: f64,
    pub cost_weight: f64,
    pub latency_weight: f64,
    pub matched_decisions: usize,
    pub match_rate_pct: f64,
    pub avg_reward: Option<f64>,
    pub avg_ttft_ms: Option<u64>,
    pub avg_cost_usd: Option<f64>,
    pub success_rate_pct: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShadowLogReport {
    pub total_decisions: usize,
    pub shadow_decisions: usize,
    pub active_decisions: usize,
    pub agreements: usize,
    pub disagreements: usize,
    pub agreement_rate_pct: Option<f64>,
    pub implicit_penalties: usize,
    pub skipped_malformed_lines: usize,
    pub arms: Vec<ShadowArmSummary>,
    pub disagreement_pairs: Vec<ShadowDisagreementPair>,
    pub policy_replays: Vec<ShadowPolicyReplay>,
    pub recommendation: String,
}

pub(crate) fn append_shadow_record(path: &Path, record: &BanditShadowRecord) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create bandit shadow log directory: {e}"))?;
    }
    let line = serde_json::to_string(record)
        .map_err(|e| format!("failed to serialize shadow record: {e}"))?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("failed to open bandit shadow log: {e}"))?;
    writeln!(file, "{line}").map_err(|e| format!("failed to write bandit shadow log: {e}"))?;
    Ok(())
}

pub(crate) fn compact_shadow_log_if_needed(path: &Path) -> Result<usize, String> {
    if !path.exists() {
        return Ok(0);
    }
    let content = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read bandit shadow log: {e}"))?;
    let lines: Vec<&str> = content.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.len() <= MAX_SHADOW_LOG_LINES {
        return Ok(count_decision_lines(&lines));
    }
    let kept = &lines[lines.len() - SHADOW_LOG_KEEP_LINES..];
    let mut out = kept.join("\n");
    out.push('\n');
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("bandit_shadow.jsonl");
    let seq = SHADOW_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(out.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("failed to write compacted shadow log: {err}"));
    }
    std::fs::rename(&tmp, path).or_else(|_| {
        let _ = std::fs::remove_file(path);
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("failed to commit compacted shadow log: {e}")
        })
    })?;
    Ok(count_decision_lines(kept))
}

fn count_decision_lines(lines: &[&str]) -> usize {
    lines
        .iter()
        .filter(|line| {
            serde_json::from_str::<BanditShadowRecord>(line)
                .map(|r| r.kind == ShadowRecordKind::Decision)
                .unwrap_or(false)
        })
        .count()
}

pub fn count_shadow_log_entries(path: &Path) -> usize {
    let Ok(content) = std::fs::read_to_string(path) else {
        return 0;
    };
    content
        .lines()
        .filter(|line| {
            !line.trim().is_empty()
                && serde_json::from_str::<BanditShadowRecord>(line)
                    .map(|r| r.kind == ShadowRecordKind::Decision)
                    .unwrap_or(false)
        })
        .count()
}

/// Parses a `bandit_shadow.jsonl` file and runs offline summary + counterfactual
/// off-policy matched-action replay (Li et al. 2011) across candidate forgetting
/// factors and reward weight combinations.
pub fn analyze_shadow_log(path: &Path) -> Result<ShadowLogReport, String> {
    if !path.exists() {
        return Ok(ShadowLogReport {
            total_decisions: 0,
            shadow_decisions: 0,
            active_decisions: 0,
            agreements: 0,
            disagreements: 0,
            agreement_rate_pct: None,
            implicit_penalties: 0,
            skipped_malformed_lines: 0,
            arms: Vec::new(),
            disagreement_pairs: Vec::new(),
            policy_replays: Vec::new(),
            recommendation:
                "尚未找到影子决策日志（bandit_shadow.jsonl）。请将 [routing.bandit].mode 设为 \"shadow\" 运行一段时间后再分析。"
                    .to_string(),
        });
    }
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read shadow log {}: {e}", path.display()))?;
    Ok(analyze_shadow_log_str(&raw))
}

pub fn analyze_shadow_log_str(raw: &str) -> ShadowLogReport {
    let mut decisions: Vec<BanditShadowRecord> = Vec::new();
    let mut penalties_by_req: HashMap<String, (ImplicitSignalKind, f64)> = HashMap::new();
    let mut skipped_malformed_lines = 0usize;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<BanditShadowRecord>(trimmed) {
            Ok(rec) => match rec.kind {
                ShadowRecordKind::Decision => decisions.push(rec),
                ShadowRecordKind::ImplicitPenalty => {
                    if let Some(kind) = rec.implicit_penalty {
                        penalties_by_req
                            .entry(rec.request_id)
                            .or_insert((kind, rec.computed_reward));
                    }
                }
            },
            Err(_) => {
                skipped_malformed_lines += 1;
            }
        }
    }

    // Attach delayed implicit penalties onto their originating decisions.
    for rec in &mut decisions {
        if rec.implicit_penalty.is_none() {
            if let Some(&(kind, _)) = penalties_by_req.get(&rec.request_id) {
                rec.implicit_penalty = Some(kind);
            }
        }
    }

    let total_decisions = decisions.len();
    let mut shadow_decisions = 0usize;
    let mut active_decisions = 0usize;
    let mut agreements = 0usize;
    let mut disagreements = 0usize;
    let mut implicit_penalties = 0usize;

    #[derive(Default)]
    struct ArmAgg {
        executed: usize,
        completed: usize,
        ttft_sum: u64,
        ttft_count: u64,
        cost_sum: f64,
        cost_count: usize,
        reward_sum: f64,
        penalties: usize,
    }
    let mut arm_aggs: HashMap<(String, String), ArmAgg> = HashMap::new();
    let mut disagree_counts: HashMap<(String, String), usize> = HashMap::new();

    for rec in &decisions {
        match rec.mode {
            BanditMode::Shadow => shadow_decisions += 1,
            BanditMode::Active => active_decisions += 1,
            BanditMode::Off => {}
        }
        if rec.agreed {
            agreements += 1;
        } else {
            disagreements += 1;
            let from = format!("{}/{}", rec.baseline_provider, rec.baseline_model_id);
            let to = format!("{}/{}", rec.bandit_provider, rec.bandit_model_id);
            *disagree_counts.entry((from, to)).or_insert(0) += 1;
        }
        let penalty_delta = penalties_by_req
            .get(&rec.request_id)
            .map(|(_, p)| *p)
            .unwrap_or(0.0);
        if rec.implicit_penalty.is_some() {
            implicit_penalties += 1;
        }
        let agg = arm_aggs
            .entry((rec.executed_provider.clone(), rec.executed_model_id.clone()))
            .or_default();
        agg.executed += 1;
        if rec.status == "completed" {
            agg.completed += 1;
            if let Some(ttft) = rec.ttft_ms {
                agg.ttft_sum = agg.ttft_sum.saturating_add(ttft);
                agg.ttft_count += 1;
            }
            if let Some(cost) = rec.actual_cost_usd.filter(|c| c.is_finite() && *c >= 0.0) {
                agg.cost_sum += cost;
                agg.cost_count += 1;
            }
        }
        agg.reward_sum += rec.computed_reward + penalty_delta;
        if rec.implicit_penalty.is_some() {
            agg.penalties += 1;
        }
    }

    let mut arms: Vec<ShadowArmSummary> = arm_aggs
        .into_iter()
        .map(|((provider, model_id), agg)| ShadowArmSummary {
            provider,
            model_id,
            executed_count: agg.executed,
            completed_count: agg.completed,
            success_rate_pct: if agg.executed > 0 {
                ((agg.completed as f64 / agg.executed as f64) * 10_000.0).round() / 100.0
            } else {
                0.0
            },
            avg_ttft_ms: (agg.ttft_count > 0).then(|| agg.ttft_sum / agg.ttft_count),
            avg_cost_usd: (agg.cost_count > 0).then(|| {
                ((agg.cost_sum / agg.cost_count as f64) * 1_000_000.0).round() / 1_000_000.0
            }),
            avg_reward: if agg.executed > 0 {
                ((agg.reward_sum / agg.executed as f64) * 1000.0).round() / 1000.0
            } else {
                0.0
            },
            implicit_penalties: agg.penalties,
        })
        .collect();
    arms.sort_by(|a, b| {
        b.executed_count
            .cmp(&a.executed_count)
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.model_id.cmp(&b.model_id))
    });

    let mut disagreement_pairs: Vec<ShadowDisagreementPair> = disagree_counts
        .into_iter()
        .map(|((baseline, bandit), count)| ShadowDisagreementPair {
            baseline,
            bandit,
            count,
        })
        .collect();
    disagreement_pairs.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.baseline.cmp(&b.baseline))
    });

    let presets = [
        ("stationary_1.00", 1.00, 0.35, 0.25, 0.15),
        ("discounted_balanced_0.99", 0.99, 0.35, 0.25, 0.15),
        ("discounted_fast_adapt_0.95", 0.95, 0.35, 0.25, 0.15),
        ("cost_focused_0.99", 0.99, 0.25, 0.50, 0.10),
        ("speed_focused_0.99", 0.99, 0.25, 0.10, 0.45),
    ];

    let policy_replays: Vec<ShadowPolicyReplay> = presets
        .into_iter()
        .map(|(name, gamma, alpha, cost_w, lat_w)| {
            replay_policy(
                &decisions,
                &penalties_by_req,
                name,
                gamma,
                alpha,
                cost_w,
                lat_w,
            )
        })
        .collect();

    let agreement_rate_pct = (total_decisions > 0)
        .then(|| ((agreements as f64 / total_decisions as f64) * 10_000.0).round() / 100.0);

    let recommendation = build_recommendation(total_decisions, agreement_rate_pct, &policy_replays);

    ShadowLogReport {
        total_decisions,
        shadow_decisions,
        active_decisions,
        agreements,
        disagreements,
        agreement_rate_pct,
        implicit_penalties,
        skipped_malformed_lines,
        arms,
        disagreement_pairs,
        policy_replays,
        recommendation,
    }
}

fn replay_policy(
    decisions: &[BanditShadowRecord],
    penalties_by_req: &HashMap<String, (ImplicitSignalKind, f64)>,
    preset_name: &str,
    discount_factor: f64,
    exploration_alpha: f64,
    cost_weight: f64,
    latency_weight: f64,
) -> ShadowPolicyReplay {
    let sim_cfg = BanditRoutingConfig {
        mode: BanditMode::Active,
        exploration_alpha,
        cost_weight,
        latency_weight,
        min_observations_before_active: 1,
        penalize_tool_errors: false,
        discount_factor,
    };

    let mut sim_arms: HashMap<(String, String), ArmState> = HashMap::new();
    let mut matched = 0usize;
    let mut completed = 0usize;
    let mut reward_sum = 0.0;
    let mut ttft_sum = 0u64;
    let mut ttft_count = 0u64;
    let mut cost_sum = 0.0;
    let mut cost_count = 0usize;

    for rec in decisions {
        if rec.candidates.len() <= 1 {
            continue;
        }
        // Pick highest UCB candidate among the same healthy candidate set logged at decision time.
        let mut best_idx = 0usize;
        let mut best_score = f64::NEG_INFINITY;
        for (idx, c) in rec.candidates.iter().enumerate() {
            let score = sim_arms
                .get(&(c.provider.clone(), c.model_id.clone()))
                .map(|arm| arm.ucb_score(&rec.context, exploration_alpha))
                .unwrap_or_else(|| {
                    ArmState::new(&c.provider, &c.model_id)
                        .ucb_score(&rec.context, exploration_alpha)
                });
            if score > best_score {
                best_score = score;
                best_idx = idx;
            }
        }
        let chosen = &rec.candidates[best_idx];
        // Unbiased replay evaluator: only score and update when simulated choice matches logged executed arm.
        if chosen.provider == rec.executed_provider && chosen.model_id == rec.executed_model_id {
            matched += 1;
            let (base_reward, is_failure) = if rec.status == "completed" {
                completed += 1;
                if let Some(ttft) = rec.ttft_ms {
                    ttft_sum = ttft_sum.saturating_add(ttft);
                    ttft_count += 1;
                }
                if let Some(cost) = rec.actual_cost_usd.filter(|c| c.is_finite() && *c >= 0.0) {
                    cost_sum += cost;
                    cost_count += 1;
                }
                (
                    compute_completed_reward(
                        rec.actual_cost_usd,
                        rec.ttft_ms,
                        rec.duration_ms,
                        &sim_cfg,
                    ),
                    false,
                )
            } else if rec.status != "cancelled" {
                (-1.0, true)
            } else {
                (0.0, false)
            };

            let arm = sim_arms
                .entry((chosen.provider.clone(), chosen.model_id.clone()))
                .or_insert_with(|| ArmState::new(&chosen.provider, &chosen.model_id));
            if rec.status != "cancelled" {
                arm.update(&rec.context, base_reward, is_failure, discount_factor);
            }
            let mut total_r = base_reward;
            if let Some(&(_, pen)) = penalties_by_req.get(&rec.request_id) {
                arm.update(&rec.context, pen, true, discount_factor);
                total_r += pen;
            }
            reward_sum += total_r;
        }
    }

    ShadowPolicyReplay {
        preset_name: preset_name.to_string(),
        discount_factor,
        exploration_alpha,
        cost_weight,
        latency_weight,
        matched_decisions: matched,
        match_rate_pct: if !decisions.is_empty() {
            ((matched as f64 / decisions.len() as f64) * 10_000.0).round() / 100.0
        } else {
            0.0
        },
        avg_reward: (matched > 0)
            .then(|| ((reward_sum / matched as f64) * 1000.0).round() / 1000.0),
        avg_ttft_ms: (ttft_count > 0).then(|| ttft_sum / ttft_count),
        avg_cost_usd: (cost_count > 0)
            .then(|| ((cost_sum / cost_count as f64) * 1_000_000.0).round() / 1_000_000.0),
        success_rate_pct: (matched > 0)
            .then(|| ((completed as f64 / matched as f64) * 10_000.0).round() / 100.0),
    }
}

fn build_recommendation(
    total_decisions: usize,
    agreement_rate_pct: Option<f64>,
    replays: &[ShadowPolicyReplay],
) -> String {
    if total_decisions < 30 {
        return format!(
            "当前仅积累 {total_decisions} 条多候选决策，样本量偏少（建议至少在 Shadow 模式运行 30～100 条请求后再调整遗忘因子或开启 Active）。"
        );
    }
    // Compare `avg_reward` strictly across presets sharing the same balanced reward weights
    // (0.25 cost / 0.15 latency) so forgetting-factor selection is apples-to-apples rather than
    // biased by differing penalty weight sums.
    let best_balanced = replays
        .iter()
        .filter(|r| {
            r.matched_decisions >= 10
                && r.avg_reward.is_some()
                && (r.cost_weight - BALANCED_COST_WEIGHT).abs() < 1e-9
                && (r.latency_weight - BALANCED_LATENCY_WEIGHT).abs() < 1e-9
        })
        .max_by(|a, b| {
            a.avg_reward
                .unwrap_or(f64::NEG_INFINITY)
                .total_cmp(&b.avg_reward.unwrap_or(f64::NEG_INFINITY))
        });

    let mut alt_notes: Vec<String> = Vec::new();
    if let Some(cost_p) = replays
        .iter()
        .find(|r| r.preset_name.starts_with("cost_focused") && r.matched_decisions >= 10)
    {
        if let Some(cost) = cost_p.avg_cost_usd {
            alt_notes.push(format!("省钱向参考均值费用 ${cost:.5}"));
        }
    }
    if let Some(speed_p) = replays
        .iter()
        .find(|r| r.preset_name.starts_with("speed_focused") && r.matched_decisions >= 10)
    {
        if let Some(ttft) = speed_p.avg_ttft_ms {
            alt_notes.push(format!("提速向参考均值首字 {ttft}ms"));
        }
    }
    let alt_suffix = if alt_notes.is_empty() {
        String::new()
    } else {
        format!("（{}）", alt_notes.join("；"))
    };

    match best_balanced {
        Some(top) => format!(
            "同权重均衡口径下 '{}' 表现最优（匹配 {} 条，均值回报 {:.3}，discount_factor={}）；当前影子一致率 {}{}。",
            top.preset_name,
            top.matched_decisions,
            top.avg_reward.unwrap_or(0.0),
            top.discount_factor,
            agreement_rate_pct
                .map(|v| format!("{v:.1}%"))
                .unwrap_or_else(|| "暂无".into()),
            alt_suffix,
        ),
        None => "均衡权重预设匹配样本不足（Shadow 模式下若基线很少切换渠道，匹配率会偏低），建议继续收集多候选流量后再评估。".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_recommendation_compares_same_reward_scale_only() {
        let replays = vec![
            ShadowPolicyReplay {
                preset_name: "stationary_1.00".into(),
                discount_factor: 1.00,
                exploration_alpha: 0.35,
                cost_weight: 0.25,
                latency_weight: 0.15,
                matched_decisions: 40,
                match_rate_pct: 50.0,
                avg_reward: Some(0.71),
                avg_ttft_ms: Some(600),
                avg_cost_usd: Some(0.002),
                success_rate_pct: Some(98.0),
            },
            ShadowPolicyReplay {
                preset_name: "discounted_balanced_0.99".into(),
                discount_factor: 0.99,
                exploration_alpha: 0.35,
                cost_weight: 0.25,
                latency_weight: 0.15,
                matched_decisions: 42,
                match_rate_pct: 52.5,
                avg_reward: Some(0.78),
                avg_ttft_ms: Some(500),
                avg_cost_usd: Some(0.0018),
                success_rate_pct: Some(99.0),
            },
            ShadowPolicyReplay {
                preset_name: "cost_focused_0.99".into(),
                discount_factor: 0.99,
                exploration_alpha: 0.25,
                cost_weight: 0.50,
                latency_weight: 0.10,
                matched_decisions: 35,
                match_rate_pct: 43.75,
                avg_reward: Some(0.95),
                avg_ttft_ms: Some(700),
                avg_cost_usd: Some(0.0011),
                success_rate_pct: Some(97.0),
            },
        ];

        let rec = build_recommendation(80, Some(62.5), &replays);
        assert!(rec.contains("discounted_balanced_0.99"), "got: {rec}");
        assert!(!rec.contains("'cost_focused_0.99' 表现最优"), "got: {rec}");
        assert!(rec.contains("$0.00110"), "got: {rec}");
    }
}
