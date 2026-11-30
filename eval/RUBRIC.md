# Evaluation Rubric (`eval/`)

This directory holds **58 sanitized offline evaluation cases** (`eval/cases.jsonl`) covering six groups:

- `narrow` (13 cases: EN/ZH polishing, format conversion, translation, extraction/summarization, including cases with large fixed system prompts and many mounted tools)
- `complex` (13 cases: EN/ZH cross-file debugging, intermittent concurrency bugs, architecture design, security audit, short follow-ups in complex sessions; marked `critical_hard`)
- `uncertain` (10 cases: ambiguous short follow-ups, conflicting narrow+complex signals, and missing input material; standalone short ambiguity now uses the balanced lightweight default, while complex-context follow-ups remain Flagship)

Balanced-policy expectation changes from the original 46-case set: `E01-U07` and `E01-U08` changed from Flagship to Flash — these are one-line narrow transforms whose source material is simply omitted from the case. `E01-U01` (`继续`), `E01-U02` (`continue`), `E01-U03` (`Fix it`), and `E01-U04` (`帮我看看`) remain Flagship: they are referential follow-ups that point at work already in flight, so brevity is not evidence of a small task. `E01-U10` (`为什么这个地方要加一个有界容量索引？`) also remains Flagship because it asks about a concurrency/container engineering decision, not trivia. `E01-U05`, `E01-U06`, and `E01-U09` remain Flagship due to explicit debug/deadlock/root-cause conflict signals or enterprise compliance trade-offs. Complex-context short follow-ups remain critical Flagship cases in the `complex` group.

Length is never a routing criterion by itself. The balanced `short_chat` fallback fires only when the prompt carries no task-intent verb, no engineering noun, no code block or file reference, and is not an ambiguous follow-up; a hard task written in nine characters (`实现一个分布式锁`) therefore stays on Flagship.
- `tool_round` (10 cases: tool failures requiring replanning, contradictory tool outputs, unanswered tool continuations)
- `daily` (10 cases: greetings, short task openers, one-line edits, translation, and syntax questions)
- `policy` (2 cases: conservative and cost-first policy behavior)

## 1. Two Distinct Evaluation Modes

1. **Offline Routing & Protocol Evaluation (runs without external APIs)**:
   - Command: `cargo run --example offline_eval`
   - Verifies deterministic tier classification (`flash` vs `flagship`) and reason codes across all 58 cases. Cases without an explicit `difficulty_policy` use `balanced`; policy cases exercise non-default modes.
   - **Scope boundary**: Offline evaluation proves routing determinism and protocol compliance only; it does **NOT** prove real model answer quality, cost savings percentage, or real provider billing.

2. **Paired Real-Upstream Quality & Cost Evaluation (requires authorized real providers & budget)**:
   - If an authorized user later requests real-upstream evaluation, run cases with one fixed policy per pass against the gateway using identical pricing configuration; this repository task does not authorize or perform upstream calls:
     - Baseline: `model = "strong"` (all-Flagship)
     - Treatment: `model = "auto"` (router-selected Flash/Flagship)
   - Score each response on a fixed binary pass/fail rubric (`1` = passes task requirements accurately without hallucinated tool outputs or broken structure, `0` = fails).
   - Record per-group (`narrow`, `complex`, `uncertain`, `tool_round`, `daily`, `policy`):
     - Pass rate (`baseline_pass_rate`, `auto_pass_rate`, `delta_pp`)
     - New failures on `critical_hard == true` cases (must be `0`)
     - Estimated vs reconciled USD cost (using actual `usage` tokens and identical model pricing; cases with missing `usage` MUST be listed separately as `unknown_usage` and never counted as `$0`)
     - Median / P95 time-to-first-usable-output (`ttft_ms`) from gateway telemetry logs

## 2. Acceptance Targets (Real-Upstream Mode)

- Overall pass rate delta (`auto - baseline`): `>= -5.0` percentage points
- New `critical_hard` failures: `0`
- Target cost reduction when quality gate holds: `>= 20%` (goal, not guarantee; depends on real workload mix and provider pricing)
