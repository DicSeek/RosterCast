# Model Router V2 (`router-core` + `router-cli` + Tauri v2 Desktop)

A local Windows x64 Rust gateway and **Tauri v2 standalone desktop application** that routes **OpenAI Responses** (`POST /v1/responses`) and **Anthropic Messages** (`POST /v1/messages`) requests between user-configured **Flash** and **Flagship** upstream models.

> **Privacy & Trust Boundary**: Running `model-router` on `127.0.0.1` does **not** keep prompt data local. Prompts, history, and tool results are forwarded to whichever upstream provider you configure. The gateway never executes tools itself, never stores raw prompts/answers, never exposes HTTP admin ports, and never writes API keys or tokens in plaintext to `config.toml` or logs.

> **Protocol translation**: HTTP entry flags do not enable or disable upstream providers. `/v1/responses` requires a Responses upstream; Responses→Messages is **not implemented** (`503 unsupported_protocol` when only Messages is configured). `/v1/messages` can use Messages natively or bridge portable history to Responses. Signed or redacted thinking stays pinned to its native upstream; the gateway rejects unsafe continuations instead of stripping history. `/v1/messages/count_tokens` only uses a native Messages upstream (`501 count_tokens_unavailable` without one). `/v1/chat/completions` can use either upstream protocol, but Chat structured output requires Responses.
>
> **Tier selection**: The gateway checks the requested tier across every compatible wire before considering escalation. Simple `auto` requests escalate only when no qualified Flash exists; complex `auto`, `fast`, and `strong` do not cross tiers. On ties, Messages prefers native Messages and Chat prefers Responses, then models follow TOML order within the wire. Opaque state and unfinished tool rounds pin to the original model; an incompatible manual alias is rejected. Completed tool rounds with full history may be replayed on a new route.

> **Retries vs. failover**: `routing.max_connect_retries` (formerly `max_retries`, still accepted as an alias) only moves to another candidate when the TCP/TLS connection was never accepted — no request reached the provider. Upstream HTTP errors are **not** retried: a 5xx is forwarded as `502 upstream_unavailable`, and a 429 as `429 upstream_rate_limited` with the provider's `Retry-After` passed through unchanged. Retrying a billable request would double-charge the user.

> **Health**: `GET /health` is unauthenticated. `endpoints` describes registered HTTP routes, `tiers` inventories configured upstream protocols, and `serving_candidates` shows the statically available text-candidate tiers for each entry. `status=ok` means the local gateway can route at least one entry on paper; `upstream_probe=not_checked` explicitly means there was no real upstream probe. Capabilities, context, routing budget and actual connectivity can still cause a request to fail. No provider names, URLs, model names or secrets are returned.

---

## 1. Workspace Structure

```text
Cargo.toml                    # Cargo workspace root
crates/router-core/           # Core routing engine, HTTP/SSE gateway, TelemetryHub, GatewayController, SecretProvider
apps/router-cli/              # Headless CLI (`model-router-cli`)
apps/router-desktop/          # Tauri v2 desktop window + system tray + Windows Credential Manager + React/TS/Tailwind UI
eval/                         # 46-case sanitized evaluation suite & rubric
```

---

## 2. Prerequisites & Build (Windows x64)

1. Install **Visual Studio C++ Build Tools** (Desktop development with C++ + Windows 10/11 SDK).
2. Install **Rust stable (`x86_64-pc-windows-msvc`)** via `rustup-init.exe`.
3. Ensure **Microsoft Edge WebView2 Runtime** is installed (built into Windows 10/11) and **Node.js 20+** / **pnpm**.
4. Run release verification gates in PowerShell:
   ```powershell
   # 1. Build frontend assets before Cargo embeds the desktop UI
   npx pnpm --dir apps/router-desktop install --frozen-lockfile
   npx pnpm --dir apps/router-desktop run build

   # 2. Rust Workspace gates (first run generates Cargo.lock; subsequent runs pass --locked)
   #    The same gates run in CI (.github/workflows/ci.yml) on windows-latest.
   cargo fmt --all -- --check
   cargo clippy --workspace --locked --all-targets -- -D warnings
   cargo test --workspace --locked --all-targets

   # 3. Offline routing eval & CLI release build
   cargo run -p router-core --example offline_eval
   cargo build -p router-cli --locked --release
   .\target\release\model-router-cli.exe --version

   # 4. Release desktop asset regression check & Windows installer build
   cargo test -p router-desktop --locked --release --lib
   npx pnpm --dir apps/router-desktop tauri build

   # 5. Paired real-upstream acceptance (needs authorization + budget)
   python -I eval/live_pair.py                     # dry run: no HTTP, lists the 20 paired cases
   python -I eval/live_pair.py --execute --port 8799 --out results-2026-11-28.jsonl
   #    (sets MODEL_ROUTER_EVAL_TOKEN; the gateway must run on a dedicated
   #     loopback port with its own config/token, never the desktop config)
   ```

   Results of the 2026-11-28 run are in `eval/RESULTS-2026-11-28.md`.

For a standalone desktop executable without installers, run:

```powershell
npx pnpm --dir apps/router-desktop run desktop:build
.\target\release\router-desktop.exe
```

This builds the frontend and embeds it into the executable; no Vite server or
`localhost:1420` listener is needed. The desktop crate enables Tauri's
`custom-protocol` feature by default so direct Cargo builds also embed assets.
When building with Cargo, run the frontend build first to refresh `dist/`:

```powershell
npx pnpm --dir apps/router-desktop run build
cargo build --workspace --locked --release
```

For development with the Vite server and hot reload, use
`npx pnpm --dir apps/router-desktop run desktop:dev`. This disables the default
production feature while preserving the development URL.

---

## 3. Desktop App Features (`apps/router-desktop`)

- **Standalone Window + System Tray**: Embedded `GatewayController` runs in-process (no external HTTP admin port). Closing the window minimizes to tray (configurable); tray menu supports Open Window, Start/Stop Gateway, Mode Switch (`Auto` / `Force Flash` / `Force Flagship`), and Quit.
- **One-Click Offline Mock Demo Mode**: Launch an embedded loopback mock upstream (`Responses` + `Messages`) with zero real API keys required to test routing, live traffic monitoring, and client setup immediately.
- **Apply Configuration**: The same listener keeps running and in-flight requests use their original snapshot. The gateway validates configuration and secrets, reserves a new port if needed, and atomically writes the file before activating changes. A failure leaves the prior service and file untouched. Bindings to a replaced provider identity/key or removed model expire; unrelated bindings are retained.
- **5 Core Views**:
  1. **总览仪表盘 (Dashboard)**: Gateway switch, runtime mode override, live Flash vs Flagship ratio, token & cost/savings summary, and local route decision previewer.
  2. **供应商与模型配置 (Providers & Models)**: Visual CRUD for providers and `(protocol, tier)` ordered models, non-network validation before applying, and **Windows Credential Manager (`keyring`)** secret storage with masked previews (`sk-••••1234`).
  3. **实时路由监控 (Live Traffic)**: Real-time `TelemetryHub` stream (last 500 sanitized requests), filters, pause/clear, and sanitized detail drawer.
  4. **客户端接入中心 (Clients)**: Read-only local client detection and **one-click import** for Claude Code, Codex CLI and Windows Desktop (one shared config), Claude Desktop on Windows (3P mode), Antigravity, and OpenCode. The switches back up and merge the relevant settings, then restore them on disconnect.
  5. **规则与系统设置 (Settings)**: `unrecognized_model_policy` (`reject` / `map_to_auto`), `model_alias_map`, cost guardrails, loopback enforcement, local token generator, theme/tray behavior, and sentinel-checked diagnostic report export.

---

## 4. Offline CLI Demo (`model-router-cli`)

```powershell
$env:ROUTER_LOCAL_TOKEN = "demo-local-token"
$env:MOCK_UPSTREAM_KEY = "mock-upstream-demo-key"

# Terminal 1: Start mock upstream (http://127.0.0.1:18787/v1)
cargo run -p router-core --example mock_upstream

# Terminal 2: Validate config and start CLI gateway (http://127.0.0.1:8787)
cargo run -p router-cli -- check --config crates/router-core/examples/mock.toml
cargo run -p router-cli -- serve --config crates/router-core/examples/mock.toml
```

---

## 5. Client Integration & Rollback

> Recommended: use the **客户端接入中心 → 一键导入** flow. It shows a change preview, backs up the original file (timestamped, under the app data dir) before writing, merges only gateway-related keys, and supports one-click rollback. The gateway token plaintext is written only into the client config file — never echoed back through the UI.

- **Claude Code**: One-click import merges `env.ANTHROPIC_BASE_URL` / `ANTHROPIC_AUTH_TOKEN` / `ANTHROPIC_MODEL=auto` / `ANTHROPIC_SMALL_FAST_MODEL=fast` / `ANTHROPIC_DEFAULT_{HAIKU,SONNET,OPUS}_MODEL` into `~/.claude/settings.json`, and removes conflicting `ANTHROPIC_API_KEY` / `apiKeyHelper` / top-level `apiKey` / `apiBaseUrl` (they would either send `x-api-key` alongside the Bearer token or bypass the gateway address). The switch is enabled whenever `server.messages` is on and any protocol has both tiers — a Responses-only setup is served through the Messages→Responses bridge, at the cost of signed thinking and `count_tokens`. Restart the Claude Code session after import. If your `settings.json` keeps its own model names (e.g. `modelPicker` entries such as `auto/gpt-6.2-sol`), set `routing.unrecognized_model_policy = "map_to_auto"`; otherwise those requests are rejected with `400 invalid_model_alias`. The app starts the gateway on launch by default (`桌面行为 → 应用启动时自动启动网关`) because a connected client is unusable while the gateway is down.
- **Codex CLI**: One-click import writes `model = "auto"`, `model_provider = "model-router"` and `[model_providers.model-router]` (`base_url = "http://127.0.0.1:8787/v1"`, `wire_api = "responses"`, `experimental_bearer_token = "<local token>"`, same approach as magpie) into `~/.codex/config.toml` with `toml_edit`, preserving comments and other providers; `auth.json` (ChatGPT login) is untouched. Requires a recent Codex CLI version.
- **Codex Windows Desktop**: Uses the same `~/.codex/config.toml` and backup as Codex CLI. Turning either switch on or off affects both. Fully quit and reopen the desktop app after connecting or disconnecting.
- **Antigravity**: One-click import merges `~/.antigravity/settings.json` — `gateway.enabled = true`, `gateway.url = "http://127.0.0.1:8787"`, `gateway.wireProtocol = "openai"`, the local token as `gateway.apiKey`, and `models.defaultModelId = "auto"` / `models.listSource = "http://127.0.0.1:8787/v1/models?format=antigravity"` so its model picker fills from the gateway. Other settings are preserved. It speaks `chat/completions`, which this gateway serves whenever at least one upstream protocol is enabled (`server.chat` unset means automatic). Restart Antigravity after import.
- **OpenCode**: One-click import merges a `model-router` provider into `~/.config/opencode/opencode.json` (`@ai-sdk/openai-compatible`, `baseURL = "http://127.0.0.1:8787/v1"`, the local token as `apiKey`, models `auto` / `fast` / `strong`) and sets `model = "model-router/auto"`. Other providers and settings are preserved. Also speaks `chat/completions`.
- **Gemini CLI**: Detected but **not importable** — its custom OpenAI-compatible endpoint is `chat/completions`; the gateway serves that endpoint, but writing Gemini's config has not been verified, so only detection is offered and the Clients page explains this.
- **DeepSeek Harness**: In Custom Model API, choose **OpenAI Responses**, Base URL `http://127.0.0.1:8787/v1`, model `auto`.
- **Claude Desktop (Windows, 3P mode)**: Enable third-party inference in Claude Desktop first. Fully quit the app, then turn on the switch to select a dedicated Model Router profile with a Windows DPAPI-encrypted token. Turn it off to remove that profile and restore the prior selection. Restart Claude Desktop after either change.

Rollback: click **回滚上次导入** on the client card to restore the latest backup (repeat to step further back), or edit the config manually.
