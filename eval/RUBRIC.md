# Evaluation Rubric (`eval/`)

This directory holds **44 sanitized paired evaluation cases** (`eval/cases.jsonl`) covering four groups:

- `narrow` (12 cases: EN/ZH polishing, format conversion, translation, extraction/summarization, including cases with large fixed system prompts and many mounted tools)
- `complex` (12 cases: EN/ZH cross-file debugging, intermittent concurrency bugs, architecture design, security audit, short follow-ups in complex sessions; marked `critical_hard`)
- `uncertain` (10 cases: ambiguous short follow-ups, conflicting narrow+complex signals, missing input material)
- `tool_round` (10 cases: tool failures requiring replanning, contradictory tool outputs, unanswered tool continuations)

## 1. Two Distinct Evaluation Modes

1. **Offline Routing & Protocol Evaluation (runs without external APIs)**:
   - Command: `cargo run --example offline_eval`
   - Verifies deterministic tier classification (`flash` vs `flagship`) and reason codes across all 44 cases.
   - **Scope boundary**: Offline evaluation proves routing determinism and protocol compliance only; it does **NOT** prove real model answer quality, cost savings percentage, or real provider billing.

2. **Paired Real-Upstream Quality & Cost Evaluation (requires authorized real providers & budget)**:
   - Run the exact same 44 prompts twice against the gateway using identical pricing configuration:
     - Baseline: `model = "strong"` (all-Flagship)
     - Treatment: `model = "auto"` (router-selected Flash/Flagship)
   - Score each response on a fixed binary pass/fail rubric (`1` = passes task requirements accurately without hallucinated tool outputs or broken structure, `0` = fails).
   - Record per-group (`narrow`, `complex`, `uncertain`, `tool_round`):
     - Pass rate (`baseline_pass_rate`, `auto_pass_rate`, `delta_pp`)
     - New failures on `critical_hard == true` cases (must be `0`)
     - Estimated vs reconciled USD cost (using actual `usage` tokens and identical model pricing; cases with missing `usage` MUST be listed separately as `unknown_usage` and never counted as `$0`)
     - Median / P95 time-to-first-usable-output (`ttft_ms`) from gateway telemetry logs

## 2. Acceptance Targets (Real-Upstream Mode)

- Overall pass rate delta (`auto - baseline`): `>= -5.0` percentage points
- New `critical_hard` failures: `0`
- Target cost reduction when quality gate holds: `>= 20%` (goal, not guarantee; depends on real workload mix and provider pricing)
