# RosterCast

**中文** | [English](README.en.md)

**本地大模型智能路由网关 · Rust + Tauri v2 Windows 桌面端**

RosterCast 是一个运行在本机回环地址（`127.0.0.1`）的大模型智能路由网关。它坐在你的 AI 客户端（Claude Desktop、Claude Code、Codex、Antigravity、OpenCode 等）和上游模型供应商之间，**自动把简单问答、润色翻译交给快且便宜的模型，把写代码、排错、架构设计与复杂推理交给旗舰模型**——也可以按你自定义的“团队分工”把不同任务分给不同模型。

![RosterCast 桌面端总览](docs/assets/dashboard-preview.jpg)

---

## 核心特性

* **本地优先、亚毫秒级智能分流（默认零额外费用）**
  * **基础自动分流（`auto` / `fast` / `strong`）**：纯本地规则与结构复杂度判定，P95 延迟低于 1 毫秒；支持「均衡 / 保守优先 / 省钱优先」三种策略，并可在总览页随时一键切换全局默认分流目标。
  * **自定义智能路由组（`route/<id>`）**：把多个模型编成一支“主力分工队”，按 **优先硬规则（带图、结构化输出、工具报错、关键词等） → 任务角色分工（工程排错 / 文案翻译 / 日常轻任务 / 自定义角色） → 可选远程语义分类器** 三层依次判定。远程分类器默认关闭，零额外 Token 消耗。
* **主流 AI 客户端一键接入，随时无损回滚**
  * 内置 **Claude Desktop (3P 网关模式)**、**Claude Code**、**Codex CLI / Codex Windows 桌面版**、**Antigravity**、**OpenCode** 的本地自动检测与一键开关接入。
  * 写入前自动备份原配置文件，关闭开关即原样还原；不改动官方登录态（如 Codex 的 `auth.json`），密钥与令牌绝不在界面明文回显。
* **多协议入口与跨协议自动桥接**
  * 同时提供 OpenAI Responses（`/v1/responses`）、Anthropic Messages（`/v1/messages`）和 Chat Completions（`/v1/chat/completions`）三个本机入口。
  * 当上游仅配置了 Responses 协议时，`/v1/messages` 请求会自动桥接转发到 Responses 上游，Claude 客户端也能直接调用 OpenAI Responses 上游模型。
* **会话连续性与成本护栏**
  * 正在进行的工具调用轮次与上游加密推理状态（`response_id`、thinking 签名等）严格绑定原模型，避免中途切模型导致上下文失效或报错。
  * 仅在 TCP/TLS 连接尚未建立前按配置重试；上游返回 `429` 或 `5xx` 时直接透传（保留 `Retry-After`），**绝不盲目重试导致重复计费**。
* **开箱即用的桌面端体验**
  * 柔和现代的 macOS 磨砂质感界面与自定义无边框标题栏，支持系统托盘常驻、热重载配置（保存即生效，不中断正在进行的请求）。
  * 内置**离线演示模式**（免填 API Key 启动本机模拟上游）和**本地快速试测**，装好就能立刻验证分流效果。

---

## 快速上手（3 步用起来）

1. **下载安装**：前往 [Releases](https://github.com/DicSeek/RosterCast/releases) 下载 Windows x64 安装包（`.exe` / `.msi`）并启动 RosterCast。
2. **添加供应商与模型**：打开左侧 **「模型与供应商」**，填入你的上游地址与 API Key（密钥自动加密存入 Windows 凭据管理器），拉取或添加模型，并为轻量档 / 旗舰档或自定义路由组分配模型，点击保存即可热重载生效。
3. **一键接入客户端**：打开左侧 **「客户端接入」**，先生成本机网关令牌，再把你要用的客户端开关打开（接入后按提示重启对应客户端），之后在 **「实时流量」** 即可看到每条请求的分流命中与 Token 统计。

---

## 支持的客户端

| 客户端 | 接入协议 | 一键开关 | 说明 |
| :--- | :--- | :--- | :--- |
| **Claude Desktop (Windows 3P)** | Messages | 支持 | 需先在 Claude Desktop 开启第三方推理（3P）模式；接入后自动生成带 Windows DPAPI 加密令牌的独立配置，并映射为 Claude 3P 兼容的模型路由名，不影响原有配置。 |
| **Claude Code** | Messages | 支持 | 仅合并 `~/.claude/settings.json` 中的 `env` 网关字段并清理冲突密钥；支持 `auto` 与 `route/<id>`。 |
| **Codex CLI / Codex Windows 桌面版** | Responses | 支持 | 通过 `toml_edit` 无损更新 `~/.codex/config.toml` 的 `[model_providers.model-router]`，保留注释与其他供应商，不碰 `auth.json` 登录态。 |
| **Antigravity** | Chat Completions | 支持 | 合并 `~/.antigravity/settings.json` 网关字段与模型目录地址，保留其他个性化设置。 |
| **OpenCode** | Chat Completions | 支持 | 合并 `~/.config/opencode/opencode.json` 中的 `model-router` 供应商与模型别名。 |
| **DeepSeek Harness** | Responses | 手动填写 | 自定义模型 API 选择 OpenAI Responses，Base URL 填 `http://127.0.0.1:8787/v1`，模型填 `auto` 或 `route/<id>`。 |

---

## 桌面端 6 大功能页

1. **总览**：一键启停网关、切换全局默认分流模式（自动分流 / 强制轻量 / 强制旗舰 / 指定路由组）、查看本次运行请求数与轻量/旗舰占比，并内置**快速试测**（本地零请求预览分流结果）。
2. **智能路由**：可视化管理自定义路由组（`route/<id>`），配置参与模型、任务分工角色、优先硬规则、可选远程语义分类器，支持自然语言让 AI 帮你生成规则草案并离线验证。
3. **实时流量**：实时滚动查看最近 500 条脱敏请求记录，展示命中模型、路由组/规则、首字耗时（TTFT）、总耗时、Token 用量与费用估算，支持筛选、暂停与详情抽屉。
4. **模型与供应商**：统一管理多个上游供应商与模型池，支持一键拉取上游模型列表、单模型连通性检测以及基础分流档位分配。
5. **客户端接入**：自动探测本机已安装的 AI 客户端，提供一键接入/断开回滚、目标模型切换以及手动配置片段。
6. **设置**：管理未识别模型策略（拒绝 / 自动转 `auto`）、自定义模型别名映射、单次请求费用上限、本机网关令牌、外观主题、托盘行为与脱敏诊断报告导出。

---

## 隐私、安全与协议边界

* **隐私与数据边界**：RosterCast 运行在 `127.0.0.1` 并不代表对话数据留在本地——你的提示词、历史消息与工具结果仍会转发给你配置的上游模型供应商。网关本身不执行任何工具、不落盘原始提示词与回复内容、不开放外部 HTTP 管理端口，也不向 `config.toml` 或日志写入任何明文 API Key / 令牌。
* **协议兼容边界**：
  * `/v1/responses` 需要配置 Responses 上游（暂未实现 `Responses → Messages` 反向桥接）。
  * `/v1/messages` 优先使用原生 Messages 上游，也支持自动桥接到 Responses 上游；`/v1/messages/count_tokens` 仅在存在原生 Messages 上游时可用。
  * `/v1/chat/completions` 可复用任一上游协议（结构化输出需要 Responses 上游）。
* **健康检查（`GET /health`）**：无需认证，仅返回本地已注册路由与静态候选状态（`upstream_probe=not_checked`），不暴露任何供应商名称、地址、模型名或密钥。

---

## 项目结构

```text
Cargo.toml                    # Cargo 工作区根配置
crates/router-core/           # 核心路由引擎（基础分档 + hybrid 路由组）、HTTP/SSE 网关、跨协议桥接、遥测与凭据抽象
apps/router-cli/              # 无界面命令行网关（model-router-cli）
apps/router-desktop/          # Tauri v2 桌面端（Rust 后端 + 系统托盘 + Windows 凭据管理器 + React/TS/Tailwind 前端）
eval/                         # 离线路由评估集与实测脚本
```

---

## 本地开发与构建（Windows x64）

### 环境要求
* Visual Studio C++ Build Tools（含 Windows 10/11 SDK）
* Rust stable（`x86_64-pc-windows-msvc`）
* Node.js 20+ 与 `pnpm`
* Microsoft Edge WebView2 Runtime（Windows 10/11 默认内置）

### 常用命令

```powershell
# 1. 安装前端依赖并构建前端资源
npx pnpm --dir apps/router-desktop install --frozen-lockfile
npx pnpm --dir apps/router-desktop run typecheck
npx pnpm --dir apps/router-desktop run build

# 2. Rust 全工作区门禁（格式、静态检查、267 项单测与集成测试）
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked

# 3. 离线智能路由准确度评估
cargo run --locked -p router-core --example offline_eval
cargo run --locked -p router-core --example route_group_eval

# 4. 本地开发模式（前端热更新）
npx pnpm --dir apps/router-desktop run desktop:dev

# 5. 快速构建单文件桌面端（不打安装包）
npx pnpm --dir apps/router-desktop run desktop:build

# 6. 构建正式 Windows NSIS / MSI 安装包
npx pnpm --dir apps/router-desktop tauri build
```

### 离线 CLI 演示（`model-router-cli`）

```powershell
$env:ROUTER_LOCAL_TOKEN = "demo-local-token"
$env:MOCK_UPSTREAM_KEY = "mock-upstream-demo-key"

# 终端 1：启动本机模拟上游（http://127.0.0.1:18787/v1）
cargo run -p router-core --example mock_upstream

# 终端 2：校验配置并启动 CLI 网关（http://127.0.0.1:8787）
cargo run -p router-cli -- check --config crates/router-core/examples/mock.toml
cargo run -p router-cli -- serve --config crates/router-core/examples/mock.toml
```

---

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。