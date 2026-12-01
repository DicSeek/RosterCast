# RosterCast

[中文](README.md) | **English**

**Local-First AI Model Routing Gateway · Rust + Tauri v2 Windows Desktop App**

RosterCast is a local AI model routing gateway running on loopback (`127.0.0.1`). Sitting between your AI clients (Claude Desktop, Claude Code, Codex, Antigravity, OpenCode, and more) and your upstream model providers, it **automatically routes lightweight chat, translation, and polishing to fast, low-cost models while sending coding, debugging, architecture, and complex reasoning to flagship models**—or dispatches requests across your own custom role-based model teams.

![RosterCast Desktop Dashboard](docs/assets/dashboard-preview.jpg)

---

## Key Features

* **Local-First, Sub-Millisecond Smart Routing (Zero Extra Cost by Default)**
  * **Basic Auto Routing (`auto` / `fast` / `strong`)**: Deterministic local difficulty and structural complexity scoring with P95 latency under 1 ms. Supports **Balanced**, **Conservative**, and **Cost-First** policies, plus instant runtime overrides from the Dashboard.
  * **Custom Route Groups (`route/<id>`)**: Organize multiple models into a dedicated team evaluated in three layers: **Priority Hard Rules** (images, structured output, tool errors, keywords) → **Role-Based Task Dispatch** (engineering/debugging, writing/translation, general light tasks, or custom roles) → **Optional Remote Semantic Classifier** (off by default, zero extra tokens).
* **One-Click Client Integration with Lossless Rollback**
  * Automatic local detection and one-click toggle setup for **Claude Desktop (Windows 3P mode)**, **Claude Code**, **Codex CLI / Codex Windows Desktop**, **Antigravity**, and **OpenCode**.
  * Automatically backs up original configuration files before writing and restores them cleanly on disconnect. Official login state (such as Codex `auth.json`) is never modified, and secrets are never echoed in plaintext in the UI.
* **Multi-Protocol Ingress & Cross-Protocol Bridging**
  * Exposes local **OpenAI Responses** (`/v1/responses`), **Anthropic Messages** (`/v1/messages`), and **Chat Completions** (`/v1/chat/completions`) endpoints.
  * When only a Responses upstream is configured, `/v1/messages` requests are automatically bridged to Responses so Claude clients can seamlessly use Responses-protocol upstreams.
* **Session Continuity & Cost Guardrails**
  * In-flight tool-call rounds and opaque upstream reasoning state (`response_id`, signed/redacted thinking) remain pinned to the originating model so multi-turn agent loops never break mid-task.
  * Retries occur **only** before a TCP/TLS connection is accepted. Upstream `429` and `5xx` responses are passed through directly (preserving `Retry-After`) so billable requests are never double-charged.
* **Polished Desktop Experience**
  * Soft modern macOS-inspired frosted UI with a custom frameless titlebar, system tray support, and atomic hot-reload configuration (updates apply without dropping active requests).
  * Includes an **Offline Demo Mode** (embedded mock upstream, no API key needed) and a **Local Route Previewer** to test routing decisions with zero network calls.

---

## Quick Start (3 Steps)

1. **Install**: Download the Windows x64 installer (`.exe` or `.msi`) or portable zip from [Releases](https://github.com/DicSeek/RosterCast/releases) and launch RosterCast.
2. **Add Providers & Models**: Open **Providers & Models**, enter your upstream base URL and API key (stored securely in Windows Credential Manager), fetch or add models, assign your Flash/Flagship tiers or custom route group members, and save to hot-reload.
3. **Connect Clients**: Open **Clients**, generate a local gateway token, flip the switch for any detected client, restart that client, and watch live routing decisions and token usage in **Live Traffic**.

---

## Supported Clients

| Client | Protocol | One-Click Toggle | Notes |
| :--- | :--- | :--- | :--- |
| **Claude Desktop (Windows 3P)** | Messages | Yes | Enable third-party inference (3P) mode in Claude Desktop first. Creates a dedicated profile with a Windows DPAPI-sealed token and Anthropic-compatible gateway model route names without touching existing profiles. |
| **Claude Code** | Messages | Yes | Merges gateway `env` keys into `~/.claude/settings.json` and removes conflicting direct-auth keys; supports `auto` and `route/<id>`. |
| **Codex CLI / Codex Windows Desktop** | Responses | Yes | Uses `toml_edit` to update `[model_providers.model-router]` in `~/.codex/config.toml`, preserving comments, other providers, and `auth.json`. |
| **Antigravity** | Chat Completions | Yes | Merges gateway URL, token, and model catalog endpoint into `~/.antigravity/settings.json`. |
| **OpenCode** | Chat Completions | Yes | Merges a `model-router` provider and model aliases into `~/.config/opencode/opencode.json`. |
| **DeepSeek Harness** | Responses | Manual | Choose **OpenAI Responses** in Custom Model API, set Base URL to `http://127.0.0.1:8787/v1`, and model to `auto` or `route/<id>`. |

---

## 6 Core Desktop Views

1. **Dashboard**: Start/stop the gateway, switch the global routing mode (`Auto` / `Force Flash` / `Force Flagship` / custom route group), monitor Flash vs. Flagship ratios and token usage, and test prompts offline with the built-in route previewer.
2. **Smart Routes**: Build and manage custom route groups (`route/<id>`) with member selection, task roles, priority hard rules, optional remote semantic classifier, AI-assisted rule drafting, and offline verification.
3. **Live Traffic**: Inspect the latest 500 sanitized requests in real time—showing selected model, route group/rule, TTFT, total latency, token counts, and estimated cost.
4. **Providers & Models**: Manage multiple upstream providers and model pools, discover upstream models, run per-model availability checks, and configure basic tier lists.
5. **Clients**: Detect installed local AI clients, toggle one-click connect/rollback, choose default target models, or copy manual configuration snippets.
6. **Settings**: Configure unrecognized model policy (`reject` / `map_to_auto`), custom model alias maps, per-request cost caps, local gateway tokens, appearance/tray behavior, and sanitized diagnostic report export.

---

## Privacy, Security & Protocol Boundaries

* **Privacy & Trust Boundary**: Running on `127.0.0.1` does **not** keep prompt data local—prompts, conversation history, and tool results are forwarded to whichever upstream provider you configure. RosterCast never executes tools, never persists raw prompts or completions, exposes no external HTTP admin port, and never writes plaintext API keys or tokens to `config.toml` or logs.
* **Protocol Boundaries**:
  * `/v1/responses` requires a Responses upstream (`Responses → Messages` bridging is not implemented).
  * `/v1/messages` prefers native Messages upstreams and automatically bridges portable requests to Responses upstreams; `/v1/messages/count_tokens` requires a native Messages upstream.
  * `/v1/chat/completions` works with either upstream protocol (structured output requires a Responses upstream).
* **Health Endpoint (`GET /health`)**: Unauthenticated liveness and static route inventory only (`upstream_probe=not_checked`); never exposes provider names, URLs, model IDs, or secrets.

---

## Workspace Layout

```text
Cargo.toml                    # Cargo workspace root
crates/router-core/           # Core routing engine (basic tiers + hybrid route groups), HTTP/SSE gateway, protocol bridge, telemetry & secrets
apps/router-cli/              # Headless CLI gateway (model-router-cli)
apps/router-desktop/          # Tauri v2 desktop app (Rust backend + tray + Windows Credential Manager + React/TS/Tailwind UI)
eval/                         # Offline routing evaluation suites & benchmarks
```

---

## Development & Build (Windows x64)

### Prerequisites
* Visual Studio C++ Build Tools (Desktop development with C++ + Windows 10/11 SDK)
* Rust stable (`x86_64-pc-windows-msvc`)
* Node.js 20+ and `pnpm`
* Microsoft Edge WebView2 Runtime (built into Windows 10/11)

### Common Commands

```powershell
# 1. Install frontend dependencies & verify/build UI
npx pnpm --dir apps/router-desktop install --frozen-lockfile
npx pnpm --dir apps/router-desktop run typecheck
npx pnpm --dir apps/router-desktop run build

# 2. Rust workspace gates (format, clippy, 267 unit & integration tests)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked

# 3. Offline smart routing accuracy evaluations
cargo run --locked -p router-core --example offline_eval
cargo run --locked -p router-core --example route_group_eval

# 4. Development mode with Vite hot reload
npx pnpm --dir apps/router-desktop run desktop:dev

# 5. Fast standalone desktop executable (no installer)
npx pnpm --dir apps/router-desktop run desktop:build

# 6. Full Windows NSIS / MSI installer build
npx pnpm --dir apps/router-desktop tauri build
```

---

## License

Licensed under the [MIT License](LICENSE).