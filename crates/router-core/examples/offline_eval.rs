//! Offline deterministic routing evaluation against `eval/cases.jsonl`.
//! Run with: `cargo run -p router-core --example offline_eval`

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use serde::Deserialize;

use router_core::config::{DifficultyPolicy, Tier};
use router_core::routing::difficulty::assess_difficulty_with_policy;
use router_core::routing::{DifficultyInput, ToolResultSignal};

#[derive(Deserialize)]
struct EvalToolSignal {
    is_error: bool,
    text_snippet: String,
}

#[derive(Deserialize)]
struct EvalCase {
    id: String,
    group: String,
    critical_hard: bool,
    #[serde(default)]
    difficulty_policy: DifficultyPolicy,
    expected_tier: String,
    system_prompt_chars: usize,
    mounted_tool_count: usize,
    prior_user_texts: Vec<String>,
    tool_results: Vec<EvalToolSignal>,
    has_unanswered_tool_results: bool,
    latest_user_text: String,
}

#[derive(Default)]
struct GroupStats {
    total: usize,
    matched: usize,
    critical_missed: usize,
}

fn open_cases_file() -> File {
    for candidate in ["eval/cases.jsonl", "../../eval/cases.jsonl"] {
        if Path::new(candidate).exists() {
            return File::open(candidate).expect("failed to open eval/cases.jsonl");
        }
    }
    panic!("failed to locate eval/cases.jsonl");
}

fn main() {
    let file = open_cases_file();
    let reader = BufReader::new(file);

    let mut groups: BTreeMap<String, GroupStats> = BTreeMap::new();
    let mut total = 0usize;
    let mut matched = 0usize;
    let mut critical_missed = 0usize;

    for (line_no, line_res) in reader.lines().enumerate() {
        let line = line_res.expect("read error");
        if line.trim().is_empty() {
            continue;
        }
        let case: EvalCase = serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("invalid JSON at line {}: {e}", line_no + 1));

        let expected = match case.expected_tier.as_str() {
            "flash" => Tier::Flash,
            "flagship" => Tier::Flagship,
            other => panic!("unknown expected_tier '{other}' in {}", case.id),
        };

        let input = DifficultyInput {
            latest_user_text: case.latest_user_text.clone(),
            prior_user_texts: case.prior_user_texts.clone(),
            prior_assistant_turns: case.prior_user_texts.len(),
            tool_results: case
                .tool_results
                .iter()
                .map(|t| ToolResultSignal {
                    is_error: t.is_error,
                    text_snippet: t.text_snippet.clone(),
                })
                .collect(),
            has_unanswered_tool_results: case.has_unanswered_tool_results,
            has_new_user_turn: !case.latest_user_text.trim().is_empty(),
            system_prompt_chars: case.system_prompt_chars,
            mounted_tool_count: case.mounted_tool_count,
        };

        let d1 = assess_difficulty_with_policy(&input, case.difficulty_policy);
        let d2 = assess_difficulty_with_policy(&input, case.difficulty_policy);
        assert_eq!(d1, d2, "non-deterministic routing decision for {}", case.id);

        total += 1;
        let entry = groups.entry(case.group.clone()).or_default();
        entry.total += 1;

        if d1.tier == expected {
            matched += 1;
            entry.matched += 1;
        } else {
            eprintln!(
                "MISMATCH {} ({} policy={:?}): expected {}, got {} (reason={})",
                case.id, case.group, case.difficulty_policy, expected, d1.tier, d1.reason_code
            );
            if case.critical_hard {
                critical_missed += 1;
                entry.critical_missed += 1;
            }
        }
    }

    println!("Offline Routing Evaluation ({total} cases)");
    println!(
        "{:<12} {:>6} {:>8} {:>16}",
        "Group", "Total", "Matched", "CriticalMissed"
    );
    for (g, st) in &groups {
        println!(
            "{:<12} {:>6} {:>8} {:>16}",
            g, st.total, st.matched, st.critical_missed
        );
    }
    println!("TOTAL: {matched}/{total} matched, critical_missed={critical_missed}");
    if matched != total {
        std::process::exit(1);
    }
}
