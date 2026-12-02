# RosterCast

[中文](README.md) | **English**

**Local-First AI Model Routing Gateway · Rust + Tauri v2 Desktop App (Windows & macOS) + Static Linux CLI & Docker Image**

RosterCast is a local AI model routing gateway running on loopback (`127.0.0.1`). Sitting between your AI clients (Claude Code, Claude Desktop, Codex, Antigravity, OpenCode, and more) and your upstream model providers, it **automatically routes lightweight chat, translation, and polishing to fast, low-cost models while sending coding, debugging, architecture, and complex reasoning to flagship models**—or dispatches requests across your own custom role-based model teams, tracking real savings and first-token speedup in a **persistent 7-day ledger**.

![RosterCast Desktop Dashboard (7-Day Savings & Speedup Ledger)](docs/assets/dashboard-preview.jpg)

### Interactive Walkthrough (7-Day Ledger · Route Preview · One-Click Presets · Live Traffic · Client Setup)

![RosterCast Interactive Demo](docs/assets/demo.gif)

---

## Key Features

* **One-Click Scenario Presets & Layered Settings (Zero Config Fatigue)**
  * Choose from 3 top-level scenario presets—**Balanced Daily (Recommended)**, **Max Savings**, and **Flagship & Fastest**—to apply and hot-reload immediately without wrestling with low-level knobs.
  * Advanced and experimental features (L2b semantic prototypes, local ONNX embeddings, LinUCB online bandit, affinity & alias maps) stay cleanly collapsed with explicit scope labels so you always know which knobs affect basic `auto/fast/strong` vs. custom `route/<id>` groups.
* **Persistent 7-Day Savings & First-Token Speedup Ledger (with Prompt Caching Cost Accounting)**
  * Persists daily savings (compared against an all-flagship baseline) and **Flash vs. Flagship average TTFT speedup** across app restarts (31-day rolling retention on disk with exact local-timezone day rollups). Offline Demo Mode traffic is isolated so it never pollutes real history.
  * Natively parses Anthropic `cache_read_input_tokens` / `cache_creation_input_tokens` and OpenAI `input_tokens_details.cached_tokens` (with optional per-model cache read/write prices and protocol-aware discount defaults), giving **Claude Code & Codex** users accurate long-session cost, cache hit rates, and baseline savings.
  * When an upstream streaming relay omits `usage` counts, RosterCast automatically falls back to local UTF-8 byte estimation and marks those entries clearly with `~` (`estimated_only`) to keep accounting honest.
* **Health-Aware Failover & Dynamic Same-Tier Ranking**
  * Tracks sliding-window provider health, `429` rate limits, EWMA TTFT, and observed per-request cost. Failing or rate-limited channels enter automatic circuit-breaker cooldowns, with 4 same-tier ranking policies: **Config Order**, **Balanced**, **Fastest (TTFT)**, and **Cheapest**.
* **Local-First, Multi-Layer Smart Routing (Zero Extra Cost by Default)**
  * **Basic Auto Routing (`auto` / `fast` / `strong`)**: Deterministic local difficulty and structural complexity scoring with P95 latency under 1 ms, plus instant runtime overrides from the Dashboard.
  * **Custom Route Groups (`route/<id>`)**: Evaluates **Priority Hard Rules → Role-Based Local Evidence → L2a Persisted Semantic Feedback Memory (one-click corrections from Live Traffic, k-NN) → Optional L2b Local Semantic Prototypes (built-in 384-dim zero-dep multilingual hash or on-demand local ONNX `Multilingual-E5-small` inference) → Optional Remote Semantic Classifier** (off by default, with optional recent-history window).
  * **Optional Contextual Bandit (Discounted LinUCB, Experimental)**: Completely off with zero disk writes by default. Supports a tunable forgetting factor (`discount_factor`, default `0.99`) so weights smoothly adapt to non-stationary upstream drift. Run in **Shadow Mode** to collect sanitized decision logs (`bandit_shadow.jsonl`) and run `model-router-cli shadow-report` for off-policy counterfactual replay before enabling active mode.
* **One-Click Client Integration with Lossless Rollback**
  * Automatic local detection and one-click toggle setup for **Claude Code**, **Codex CLI / Codex Desktop**, **Antigravity**, **OpenCode**, and **Claude Desktop (Windows 3P mode)**.
  * Automatically backs up original configuration files before writing and restores them cleanly on disconnect. Official login state (such as Codex `auth.json`) is never modified; secrets are stored securely in the OS credential store (Windows Credential Manager / macOS Keychain) and never echoed in plaintext.
* **Multi-Protocol Ingress, Cross-Protocol Bridging & Reasoning Effort Controls**
  * Exposes local **OpenAI Responses** (`/v1/responses`), **Anthropic Messages** (`/v1/messages`), and **Chat Completions** (`/v1/chat/completions`) endpoints, automatically bridging `/v1/messages` to Responses upstreams when needed.
  * Full `reasoning_effort` passthrough and per-model overrides. In-flight tool rounds and opaque upstream reasoning state stay pinned to the originating model; retries happen **only** before a TCP/TLS connection is accepted (`429`/`5xx` pass through directly so billable requests are never double-charged).

---

## Quick Start (3 Steps)

1. **Install**: Download the desktop installer or static headless binary from [Releases](https://github.com/DicSeek/RosterCast/releases):
   * **Windows x64**: `.exe` (NSIS installer) or `.msi`
   * **macOS**: Apple Silicon (`aarch64` `.dmg`) or Intel (`x64` `.dmg`)
   * **Linux / WSL / Headless Servers**: single-file static `model-router-cli-linux-{x86_64,aarch64}-musl.tar.gz`, or the lightweight multi-arch Docker image (`ghcr.io/dicseek/rostercast:latest`)
2. **Add Providers & Models**: Open **Providers & Models**, enter your upstream base URL and API key (stored securely in your OS keychain), fetch or add models, assign your Flash/Flagship tiers or custom route group members (fill per-1M pricing to unlock USD savings bills), and save to hot-reload.
3. **Pick a Preset & Connect Clients**: Pick a scenario preset in **Settings** (defaults to **Balanced Daily**), open **Clients** to generate a local gateway token and flip the toggle for any detected client, restart that client, and track live routing, 7-day savings, and TTFT speedup in **Dashboard** and **Live Traffic**.

> [!NOTE]
> **First-Time Launch on macOS (Unsigned / Gatekeeper Notice)**
> Current macOS `.dmg` builds are not yet signed or notarized with an Apple Developer ID, so macOS Gatekeeper may show *"RosterCast is damaged and can't be opened"* or *"unidentified developer"*. After dragging `RosterCast.app` into `/Applications`, clear the quarantine attribute once in Terminal:
> ```bash
> xattr -cr /Applications/RosterCast.app
> ```
> If prompted again, go to **System Settings → Privacy & Security** and click **Open Anyway**.

---

## Supported Clients

| Client | Protocol | Platforms | One-Click Toggle | Notes |
| :--- | :--- | :--- | :--- | :--- |
| **Claude Code** | Messages | Windows / macOS | Yes | Merges gateway `env` keys into `~/.claude/settings.json` and removes conflicting direct-auth keys; supports `auto` and `route/<id>`. |
| **Codex CLI / Codex Desktop** | Responses | Windows / macOS | Yes | Uses `toml_edit` to update `[model_providers.model-router]` in `~/.codex/config.toml`, preserving comments, other providers, and `auth.json`. |
| **Antigravity** | Chat Completions | Windows / macOS | Yes | Merges gateway URL, token, and model catalog endpoint into `~/.antigravity/settings.json`. |
| **OpenCode** | Chat Completions | Windows / macOS | Yes | Merges a `model-router` provider and model aliases into `~/.config/opencode/opencode.json`. |
| **Claude Desktop (3P)** | Messages | Windows | Yes | Enable third-party inference (3P) mode in Claude Desktop first. Creates an isolated profile with a Windows DPAPI-sealed token without touching existing profiles. |
| **DeepSeek Harness** | Responses | Cross-platform | Manual | Choose **OpenAI Responses** in Custom Model API, set Base URL to `http://127.0.0.1:8787/v1`, and model to `auto` or `route/<id>`. |

---

## 6 Core Desktop Views

1. **Dashboard**: Start/stop the gateway, switch the global routing target (`Auto` / `Force Flash` / `Force Flagship` / custom route group), inspect the **persistent 7-day savings & TTFT speedup ledger** (with daily trend bars and `7 Days / Current Session` switcher), run **Offline Demo Mode**, and test prompts offline in the built-in route previewer.
2. **Smart Routes**: Build and manage custom route groups (`route/<id>`) with member selection, task roles, priority hard rules, optional remote semantic classifier (with recent-history window), AI-assisted rule drafting, and offline regression checks.
3. **Live Traffic**: Inspect the latest 500 sanitized requests in real time—showing selected model, route group/rule, TTFT, total latency, token counts, and reconciled or `~` locally estimated cost—and save one-click routing corrections straight into **L2a semantic memory**.
4. **Providers & Models**: Manage multiple upstream providers and model pools, discover upstream models, run per-model availability checks, configure per-model `reasoning_effort`, and assign basic tier lists.
5. **Clients**: Detect installed local AI clients, toggle one-click connect/rollback, choose default target models, or copy manual configuration snippets.
6. **Settings**: Top-level 3 **one-click scenario presets** plus cost cap & unrecognized model policy; collapsible **Advanced / Experimental** section (fine-grained policies, L2b / ONNX embeddings, LinUCB Bandit shadow/active modes, affinity & alias maps), plus loopback server/token security, theme, tray, and sanitized diagnostic export.

---

## Privacy, Security & Protocol Boundaries

* **Privacy & Trust Boundary**: RosterCast binds loopback (`127.0.0.1`) by default (Docker / headless LAN binding requires explicit `allow_non_loopback = true` plus a mandatory >= 24-character high-entropy local token). Running locally does **not** keep prompt data local—prompts, conversation history, and tool results are forwarded to whichever upstream provider you configure. RosterCast never executes tools, never persists raw prompts or completions, exposes no external HTTP admin port, and never writes plaintext API keys or tokens to `config.toml`, `savings_ledger.json`, `bandit_shadow.jsonl`, or logs.
* **Protocol Boundaries**:
  * `/v1/responses` requires a Responses upstream (`Responses → Messages` bridging is not implemented).
  * `/v1/messages` prefers native Messages upstreams and automatically bridges portable requests to Responses upstreams; `/v1/messages/count_tokens` requires a native Messages upstream.
  * `/v1/chat/completions` works with either upstream protocol (structured output requires a Responses upstream).
* **Health Endpoint (`GET /health`)**: Unauthenticated liveness and static route inventory only (`upstream_probe=not_checked`); never exposes provider names, URLs, model IDs, or secrets.

---

## Workspace Layout

```text
Cargo.toml                    # Cargo workspace root
crates/router-core/           # Core routing engine (basic tiers + hybrid route groups + health failover + semantic memory + LinUCB bandit), HTTP/SSE gateway, persistent ledger & secrets
apps/router-cli/              # Headless CLI gateway (model-router-cli)
apps/router-desktop/          # Tauri v2 desktop app (Rust backend + tray + Windows/macOS credential store + React/TS/Tailwind UI)
eval/                         # Offline routing evaluation suites & benchmarks
```

---

## Development & Build (Windows & macOS)

### Prerequisites
* **Rust stable** (Windows: `x86_64-pc-windows-msvc`; macOS: `aarch64-apple-darwin` / `x86_64-apple-darwin`)
* **Node.js 20+** and `pnpm`
* **Windows**: Visual Studio C++ Build Tools (Desktop development with C++ + Windows 10/11 SDK) + Microsoft Edge WebView2 Runtime (built into Windows 10/11)
* **macOS**: Xcode Command Line Tools (`xcode-select --install`)

### Common Commands

```bash
# 1. Install frontend dependencies & verify/build UI
npx pnpm --dir apps/router-desktop install --frozen-lockfile
npx pnpm --dir apps/router-desktop run typecheck
npx pnpm --dir apps/router-desktop run build

# 2. Rust workspace gates (format, clippy, 297 unit & integration tests)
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

# 6. Full installer bundle (Windows NSIS/MSI or macOS DMG)
npx pnpm --dir apps/router-desktop tauri build
```

### Headless CLI & Docker Deployment (Linux / WSL / Servers)

`model-router-cli` shares the same persistent state engine as the desktop app (`savings_ledger.json`, `semantic_memory.json`, `bandit_state.json`, `bandit_shadow.jsonl`), graceful `SIGTERM` shutdown, `SIGHUP` / `--watch` config hot reload, and terminal setup/report subcommands:

```bash
# 1. Generate a strong local token (>= 24 chars required when binding non-loopback)
export ROUTER_LOCAL_TOKEN="$(openssl rand -hex 24)"
export OPENAI_API_KEY="sk-..."
export ANTHROPIC_API_KEY="sk-ant-..."

# 2. Validate config and start the gateway
model-router-cli check --config ./config.toml
model-router-cli serve --config ./config.toml --data-dir ./data --watch

# 3. Print copy-pasteable Claude Code / Codex / OpenCode snippets (never prints raw tokens)
model-router-cli connect --config ./config.toml --client all

# 4. Inspect persisted 7-day savings / cache stats & run offline Bandit Shadow replay
model-router-cli stats --data-dir ./data
model-router-cli shadow-report --data-dir ./data
```

With Docker Compose (binds `0.0.0.0:8787` inside the container with `allow_non_loopback = true`, mapped only to host `127.0.0.1:8787`):

```bash
cp config.example.toml config.toml
docker compose -f docker-compose.example.yml up -d
```

---

## License

Licensed under the [MIT License](LICENSE).
