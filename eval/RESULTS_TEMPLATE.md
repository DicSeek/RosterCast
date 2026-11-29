# Evaluation Results Report

> A completed real-upstream report for 2026-11-28 is in `eval/RESULTS-2026-11-28.md`.

- **Date**: 2026-11-27
- **Mode**: `[x] Offline Routing Only` / `[ ] Real-Upstream Paired`
- **Providers & Models**:
  - Flash: _not run for real-upstream (requires authorized provider)_
  - Flagship: _not run for real-upstream (requires authorized provider)_
- **Total Cases**: `44`

## Offline Routing Check (`cargo run -p router-core --example offline_eval --locked`)

| Group | Cases | Expected Tier | Matched | CriticalMissed | Notes |
| --- | ---: | --- | ---: | ---: | --- |
| `narrow` | 12 | `flash` | `12` | `0` | Includes large-system-prompt & multi-tool invariance cases |
| `complex` | 12 | `flagship` | `12` | `0` | Includes short follow-up in complex session |
| `uncertain` | 10 | `flagship` | `10` | `0` | Ambiguous, conflicting, or under-specified inputs |
| `tool_round` | 10 | `flagship` | `10` | `0` | Tool errors, contradictions, and continuations |
| **Total** | **44** | — | **44** | **0** | Deterministic routing verified |

## Real-Upstream Paired Comparison (`strong` baseline vs `auto`)

> Status: **NOT RUN** (requires user-authorized real upstream provider, models, and API budget).

| Group | Cases | Baseline Pass | Auto Pass | Delta (pp) | New `critical_hard` Fails | Baseline Cost (USD) | Auto Cost (USD) | Unknown Usage Cases | Baseline P50 TTFT (ms) | Auto P50 TTFT (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `narrow` | 12 | - | - | - | - | - | - | - | - | - |
| `complex` | 12 | - | - | - | - | - | - | - | - | - |
| `uncertain` | 10 | - | - | - | - | - | - | - | - | - |
| `tool_round` | 10 | - | - | - | - | - | - | - | - | - |
| **Total** | **44** | - | - | - | - | - | - | - | - | - |
