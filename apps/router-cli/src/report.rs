//! Offline terminal reports for `model-router-cli stats` and `model-router-cli shadow-report`.

use std::path::Path;

use router_core::routing::bandit::{
    analyze_shadow_log, BanditRouter, BanditStatsSnapshot, ShadowLogReport,
};
use router_core::telemetry::{SavingsLedger, SavingsLedgerSnapshot};

pub fn load_stats_payload(
    data_dir: &Path,
    days: usize,
    tz_offset_minutes: i32,
) -> Result<(SavingsLedgerSnapshot, BanditStatsSnapshot), String> {
    let ledger = SavingsLedger::new();
    let ledger_path = data_dir.join("savings_ledger.json");
    if ledger_path.exists() {
        ledger.attach_storage(ledger_path)?;
    }
    let ledger_snap = ledger.snapshot(days, tz_offset_minutes);

    let bandit = BanditRouter::new();
    let bandit_path = data_dir.join("bandit_state.json");
    if bandit_path.exists() {
        bandit.attach_storage(bandit_path)?;
    }
    let shadow_path = data_dir.join("bandit_shadow.jsonl");
    if shadow_path.exists() {
        let _ = bandit.attach_shadow_log(shadow_path);
    }
    let bandit_snap = bandit.stats();
    Ok((ledger_snap, bandit_snap))
}

pub fn format_stats_text(
    data_dir: &Path,
    ledger: &SavingsLedgerSnapshot,
    bandit: &BanditStatsSnapshot,
) -> String {
    let t = &ledger.totals;
    let mut out = String::new();
    out.push_str(&format!(
        "RosterCast Persisted Stats ({}-day window)\n\
         ========================================\n\
         Data directory   : {}\n\
         Active days      : {} / {}\n\
         Requests         : {} total ({} completed, {} failed, {} rejected, {} cancelled)\n\
         Tier split       : {} flash / {} flagship\n\
         Tokens           : {} input / {} output\n",
        ledger.window_days,
        data_dir.display(),
        ledger.active_days,
        ledger.window_days,
        t.total_requests,
        t.completed_requests,
        t.failed_requests,
        t.rejected_requests,
        t.cancelled_requests,
        t.flash_requests,
        t.flagship_requests,
        t.total_input_tokens,
        t.total_output_tokens,
    ));

    if t.total_cache_read_tokens > 0 || t.total_cache_creation_tokens > 0 {
        let hit_pct = if t.total_input_tokens > 0 {
            (t.total_cache_read_tokens as f64 / t.total_input_tokens as f64) * 100.0
        } else {
            0.0
        };
        out.push_str(&format!(
            "Prompt cache     : {} read ({:.1}% of input) / {} created\n",
            t.total_cache_read_tokens, hit_pct, t.total_cache_creation_tokens
        ));
    }

    if t.comparable_requests > 0 && t.baseline_flagship_cost_usd > 0.0 {
        let prefix = if t.estimated_only_requests > 0 {
            "~"
        } else {
            ""
        };
        out.push_str(&format!(
            "Cost (vs flagship): {prefix}${:.4} actual vs ${:.4} flagship -> saved {prefix}${:.4} ({:.1}%)\n",
            t.comparable_actual_cost_usd,
            t.baseline_flagship_cost_usd,
            t.estimated_savings_usd,
            t.estimated_savings_pct.unwrap_or(0.0),
        ));
    } else {
        out.push_str("Cost (vs flagship): no priced comparable requests yet\n");
    }

    if let (Some(fl), Some(fg)) = (t.flash_avg_ttft_ms, t.flagship_avg_ttft_ms) {
        out.push_str(&format!(
            "First-token TTFT : flash {}ms ({} samples) vs flagship {}ms ({} samples)",
            fl, t.flash_ttft_samples, fg, t.flagship_ttft_samples
        ));
        if let Some(ratio) = t.ttft_speedup_ratio {
            out.push_str(&format!(" -> {:.2}x faster", ratio));
        }
        out.push('\n');
    }

    out.push_str(&format!(
        "\nBandit / Shadow Summary\n\
         -----------------------\n\
         Decisions        : {} (agreements: {}, disagreements: {}, rate: {})\n\
         Implicit signals : {}\n\
         Shadow log rows  : {}\n\
         Tracked arms     : {}\n",
        bandit.total_decisions,
        bandit.shadow_agreements,
        bandit.shadow_disagreements,
        bandit
            .agreement_rate
            .map(|r| format!("{r:.1}%"))
            .unwrap_or_else(|| "n/a".into()),
        bandit.implicit_penalties_detected,
        bandit.shadow_log_entries,
        bandit.arms.len(),
    ));

    out
}

pub fn load_shadow_report(log_path: &Path) -> Result<ShadowLogReport, String> {
    analyze_shadow_log(log_path)
}

pub fn format_shadow_report_text(log_path: &Path, report: &ShadowLogReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "RosterCast Bandit Shadow Report\n\
         ===============================\n\
         Log file         : {}\n\
         Total decisions  : {} (shadow: {}, active: {})\n\
         Agreement        : {} agreed / {} disagreed ({})\n\
         Implicit signals : {}\n",
        log_path.display(),
        report.total_decisions,
        report.shadow_decisions,
        report.active_decisions,
        report.agreements,
        report.disagreements,
        report
            .agreement_rate_pct
            .map(|r| format!("{r:.1}%"))
            .unwrap_or_else(|| "n/a".into()),
        report.implicit_penalties,
    ));
    if report.skipped_malformed_lines > 0 {
        out.push_str(&format!(
            "Skipped lines    : {} malformed\n",
            report.skipped_malformed_lines
        ));
    }

    if !report.arms.is_empty() {
        out.push_str("\nObserved Arms\n-------------\n");
        for arm in &report.arms {
            let ttft = arm
                .avg_ttft_ms
                .map(|v| format!("{v}ms"))
                .unwrap_or_else(|| "-".into());
            let cost = arm
                .avg_cost_usd
                .map(|v| format!("${v:.5}"))
                .unwrap_or_else(|| "-".into());
            out.push_str(&format!(
                "  {}/{:<28} n={:<4} ok={:>5.1}%  ttft={:<7} cost={:<9} avg_r={:>6.3}  penalties={}\n",
                arm.provider,
                arm.model_id,
                arm.executed_count,
                arm.success_rate_pct,
                ttft,
                cost,
                arm.avg_reward,
                arm.implicit_penalties
            ));
        }
    }

    if !report.disagreement_pairs.is_empty() {
        out.push_str(
            "\nTop Disagreements (baseline -> bandit)\n--------------------------------------\n",
        );
        for pair in report.disagreement_pairs.iter().take(10) {
            out.push_str(&format!(
                "  {} -> {}  ({}x)\n",
                pair.baseline, pair.bandit, pair.count
            ));
        }
    }

    if !report.policy_replays.is_empty() {
        out.push_str(
            "\nCounterfactual Off-Policy Replay (Discounted LinUCB Tuning)\n\
             ------------------------------------------------------------\n",
        );
        for p in &report.policy_replays {
            let avg_r = p
                .avg_reward
                .map(|v| format!("{v:.3}"))
                .unwrap_or_else(|| "n/a".into());
            let ttft = p
                .avg_ttft_ms
                .map(|v| format!("{v}ms"))
                .unwrap_or_else(|| "-".into());
            let cost = p
                .avg_cost_usd
                .map(|v| format!("${v:.5}"))
                .unwrap_or_else(|| "-".into());
            out.push_str(&format!(
                "  {:<26} gamma={:.2} cw={:.2} lw={:.2}  matched={:<4} ({:>5.1}%)  avg_r={:<6} ttft={:<7} cost={}\n",
                p.preset_name,
                p.discount_factor,
                p.cost_weight,
                p.latency_weight,
                p.matched_decisions,
                p.match_rate_pct,
                avg_r,
                ttft,
                cost
            ));
        }
    }

    out.push_str(&format!("\nRecommendation: {}\n", report.recommendation));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use router_core::telemetry::now_unix_ms;

    #[test]
    fn stats_and_shadow_report_handle_empty_data_dir_gracefully() {
        let dir = std::env::temp_dir().join(format!(
            "rostercast_cli_report_{}_{}",
            std::process::id(),
            now_unix_ms()
        ));
        let (ledger, bandit) = load_stats_payload(&dir, 7, 0).expect("load empty stats");
        assert_eq!(ledger.totals.total_requests, 0);
        assert_eq!(bandit.total_decisions, 0);
        let text = format_stats_text(&dir, &ledger, &bandit);
        assert!(text.contains("7-day window"));

        let shadow_path = dir.join("bandit_shadow.jsonl");
        let rep =
            load_shadow_report(&shadow_path).expect("missing shadow log returns empty report");
        assert_eq!(rep.total_decisions, 0);
        let rep_text = format_shadow_report_text(&shadow_path, &rep);
        assert!(rep_text.contains("Recommendation:"));
    }
}
