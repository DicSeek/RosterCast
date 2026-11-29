# Compatibility & Verification Matrix (V2.1)

This matrix distinguishes between:
1. **Compiled & Automated Engineering Verification** (Rust workspace tests, clippy, fmt, 46-case offline eval, Tauri v2 frontend + portable desktop build, and live CLI + `mock_upstream` HTTP smoke test — **all passed**).
2. **Desktop GUI Interactive & Live Client Integration** (requires interactive desktop window run & user client config/profile).
3. **Real-Upstream Quality & Cost Eval** (requires user-authorized real providers, models, and API budget).

---

## 1. Local Environment & Client Versions Observed

Checked on Windows (`2026-11-27`):

| Component | Observed Version / State | Notes |
| --- | --- | --- |
| Rust / Cargo | `1.100.0` (`stable-x86_64-pc-windows-msvc`) | Installed & verified. |
| Visual Studio / MSVC | `VS 2022 BuildTools 14.44.35207` | Installed & verified. |
| Node.js / npm / pnpm | `node v20.18.3` / `npm 10.8.2` / `pnpm 12.23.0` | Installed & verified. |
| Edge WebView2 Runtime | `158.0.4370.33` | Installed & verified. |
| Codex CLI (`codex --version`) | `codex-cli 0.171.0` | Installed locally; live client test not yet run. |
| Codex Windows Desktop (`OpenAI.Codex`) | `26.1120.6357.0` | Appx package present; live client test not yet run. |
| DeepSeek Harness | **Not detected** | Checked `deepseek-harness` & `dsh`; neither found in `PATH`. |
| Claude Code / Claude Desktop | `2.1.332` / `6.28899.6.0` | Installed locally; 3P Code/Chat/Cowork not yet run. |

---

## 2. Client Verification Matrix (`C01`)

| Client | Version | Surface / Entry | Protocol | Upstream | Status | Evidence / Blocker |
| --- | --- | --- | --- | --- | --- | --- |
| Codex CLI | `0.171.0` | Custom provider (`wire_api = "responses"`) | Responses (HTTP SSE) | Mock / Real | **Not Run** | Binaries ready (`model-router-cli.exe` / `router-desktop.exe`); awaiting user-authorized profile test. |
| Codex Windows Desktop | `26.1120.6357.0` | Desktop custom provider entry | Responses (HTTP SSE) | Mock / Real | **Not Run** | Awaiting manual desktop UI verification. |
| DeepSeek Harness | _Not detected_ | Custom Model API (`OpenAI Responses`) | Responses | Mock / Real | **Not Run** | Client binary not detected on machine. |
| Claude Desktop 3P (Code) | `6.28899.6.0` (`2.1.332`) | Official 3P gateway (`POST /v1/messages`) | Messages | Mock / Real | **Not Run** | Binaries ready; awaiting 3P gateway test. |
| Claude Desktop 3P (Chat) | `6.28899.6.0` | Official 3P gateway (`POST /v1/messages`) | Messages | Mock / Real | **Not Run** | Separate verification required after Code surface. |
| Claude Desktop 3P (Cowork) | `6.28899.6.0` | Official 3P gateway (`POST /v1/messages`) | Messages | Mock / Real | **Not Run** | Separate verification required after Code surface. |

> **Messages served by a Responses-only upstream**: `crates/router-core/tests/gateway_integration.rs::bridge_serves_messages_from_a_responses_only_upstream` covers the translation path against a mock Responses upstream (JSON body, SSE text, SSE `tool_use` round-trip, `function_call_output` follow-up, `count_tokens` → `501`). Live verification on 2026-11-28 against magpie passed for Claude Code 2.1.332 (non-stream, SSE text, Bash tool round). A Responses upstream that allowlists client User-Agents (e.g. magpie's `client_not_allowed` 403 for some models) needs the provider's `user_agent` set in the provider form; the gateway sends only what the user configures and never impersonates a client by default.

> **Client model names**: Claude Code sends whatever model the session selected. Set `routing.unrecognized_model_policy = "map_to_auto"` when the client has saved model names of its own (e.g. a `modelPicker` entry `auto/gpt-6.2-sol`), otherwise the gateway answers `400 invalid_model_alias` because only `auto` / `fast` / `strong` are known.

---

## 3. Automated & Build Verification Matrix

| ID | Scope | Status | Evidence |
| --- | --- | --- | --- |
| Rust Gates | `fmt --check`, `clippy --workspace --locked --all-targets -- -D warnings`, `test --workspace --locked --all-targets` | **Passed** | `179/179` tests passed in debug (`router-cli` 2, `router-core` unit 44, `chat_gateway` 24, `chat_translate` 12, `gateway_integration` 13, `route_groups` 11, `route_groups_gateway` 11, `routing_cases` 9, `router-desktop` 53), `0` clippy warnings. The release-only `release_build_embeds_frontend_assets` gate adds one more when built in release. Regression suites: `gateway_integration::stream_outcomes_*` (5, terminal-event truthfulness on native/Chat/Messages streaming), `chat_gateway::rc_*` (5, cross-protocol tier selection and tool-history routing), `router-desktop::rc_apply_*` (5, rollback-safe Apply Configuration against two mock upstreams). |
| `R01`–`R04`, `S02`, FIX-3/FIX-5 | `crates/router-core/tests/routing_cases.rs` | **Passed (`9/9`)** | Includes `RuntimeModeOverride` + state affinity protection + `map_to_auto` + offline preview + UTF-8 byte token estimation for CJK. |
| `S01`, `S02`, `F01`, `A01`, FIX-2/FIX-4/G02/G04/G05 | `crates/router-core/tests/gateway_integration.rs` | **Passed (`13/13`)** | End-to-end Responses/Messages JSON & SSE, `TelemetryHub`, `GatewayController`, context error keywords, redaction sentinels, plus the five `stream_outcomes_*` tests (normal end, explicit truncation, half-sentence EOF, upstream error, half-sent tool arguments on every entry point) and `reload_bind_failure_rolls_back_to_the_previous_config`. |
| `E01` (46-case offline routing eval) | `eval/cases.jsonl`, `crates/router-core/examples/offline_eval.rs` | **Passed (`46/46`)** | `complex` 13/13, `narrow` 13/13, `tool_round` 10/10, `uncertain` 10/10, `critical_missed = 0` (two CJK long-context cases added with P1-12). |
| CLI Live Smoke Test | `model-router-cli.exe` + `mock_upstream.exe` | **Passed** | `check` OK; `/health` `ok`; Responses `flash`/`flagship` `200`; Messages `flash` `200`. |
| Desktop Frontend & Portable Binary | `pnpm --dir apps/router-desktop run build` + `tauri build --no-bundle` | **Passed** | `tsc --noEmit` 0 errors; built `target\release\router-desktop.exe`. |
| CI Workflow | `.github/workflows/ci.yml` (`windows-latest`) | **Added** | Runs frontend `pnpm run build`, `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test --workspace --locked --all-targets`, and the offline eval on push/PR. |
| Desktop NSIS/MSI Installer Bundle | `tauri build` | **Blocked (Network)** | `nsis-3.13.zip` download from GitHub timed out; portable `router-desktop.exe` built and ready. |
| `G01`–`G05` Interactive GUI Walkthrough | `router-desktop.exe` tray/window/keyring UI | **Not Run (Interactive)** | Backend controller/telemetry/alias logic verified in automated tests; interactive tray/GUI awaiting manual run. |
| `E01` (Real-upstream quality/cost eval) | `eval/RUBRIC.md`, `eval/live_pair.py`, `eval/RESULTS-2026-11-28.md` | **Run, gate not met (1 case)** | Two full 20-case paired runs on a dedicated `127.0.0.1:8799` gateway against the authorized magpie relay. Quality: `strong` 19/20 vs `auto` 18/20 (`delta_pp = -5.0`), one new "critical" failure `complex-02` in each run — run 1 a same-model answer error that the baseline also produced in 2/3 repeats, run 2 the correct requested keys plus an extra field rejected by strict equality (requested-keys re-score 19/20, 0.0 pp). Cost: $0.9302 vs $0.1668 (82.1%) in run 1, $0.9380 vs $0.2009 (78.6%) in run 2. Latency P50 6442→1506 ms and 5773→2045 ms. Do not treat the offline 46/46 as evidence of live quality, and do not quote the savings as general — this relay injects ≈18.3k input tokens of system context. |
