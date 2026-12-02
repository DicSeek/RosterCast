# RosterCast

**中文** | [English](README.en.md)

**本地大模型智能路由网关 · Rust + Tauri v2 桌面端（Windows / macOS）+ Linux 静态 CLI & Docker 镜像**

RosterCast 是一个运行在本机回环地址（`127.0.0.1`）的大模型智能路由网关。它坐在你的 AI 客户端（Claude Code、Claude Desktop、Codex、Antigravity、OpenCode 等）和上游模型供应商之间，**自动把简单问答、润色翻译交给快且便宜的模型，把写代码、排错、架构设计与复杂推理交给旗舰模型**——也可以按你自定义的“团队分工”把不同任务分给不同模型，并用 **7 天持久化账本**把每一分省下来的钱和每一次首字提速算给你看。

![RosterCast 桌面端总览（7 天省钱与提速账本）](docs/assets/dashboard-preview.jpg)

### 交互演示（账本 · 快速试测 · 一键预设 · 实时流量 · 客户端接入）

![RosterCast 交互演示](docs/assets/demo.gif)

---

## 核心特性

* **一键场景预设 + 分层设置（开箱即用，不被参数墙劝退）**
  * 设置页顶层提供 **「日常均衡（推荐） / 极致省钱 / 旗舰极速」** 3 套一键场景预设，点选即刻热重载生效，无需理解底层算法即可上手。
  * 高级与实验性选项（L2b 语义原型、本地 ONNX 模型、LinUCB 在线自适应、会话亲和与别名映射）默认折叠并标注各自生效范围，既保持界面清爽又保留完整可调性。
* **7 天持久化省钱与首字提速账本（含 Prompt Caching 真实成本核算）**
  * 本地持久化近 7 天（磁盘滚动保留 31 天，按本机时区精确归日）的**省钱账单（对比全走旗舰基线）**与**首字延迟（TTFT）提速对比**，关闭重启不丢数据；演示模式流量自动隔离，不污染真实账本。
  * 原生解析 Anthropic `cache_read_input_tokens` / `cache_creation_input_tokens` 与 OpenAI `input_tokens_details.cached_tokens`（支持按模型自定义缓存读/写单价及协议默认折扣系数），让 **Claude Code / Codex** 长会话的账单、缓存命中率与省钱对比贴近真实账单。
  * 上游流式响应（如部分中转站）漏报 `usage` 时，自动按本地 UTF-8 字节兜底估算并以 `~` 明确标识，诚实区分实测对账与估算数据。
* **健康感知、故障熔断与同档位多渠道择优**
  * 滑窗追踪上游成功率、`429` 限流、实测 TTFT 与实测单次成本；连续失败或限流自动进入冷却熔断并切走，支持 **主备顺序 / 综合均衡 / 速度优先 / 成本优先** 四种同档位排序策略。
* **本地优先、多层次智能分流（默认零额外费用）**
  * **基础自动分流（`auto` / `fast` / `strong`）**：纯本地规则与结构复杂度判定，P95 延迟低于 1 毫秒，支持总览页随时一键切换全局默认分流目标或临时强制档位。
  * **自定义智能路由组（`route/<id>`）**：按 **优先硬规则 → 角色本地证据 → L2a 语义反馈记忆库（流量页一键纠错，持久化 k-NN）→ 可选 L2b 本地语义原型（内置零依赖 384 维多语言哈希，支持一键国内镜像/官方源按需下载本地 ONNX `Multilingual-E5-small` 推理）→ 可选远程语义分类器** 逐层决策，远程分类器默认关闭。
  * **可选在线自适应（Discounted LinUCB Contextual Bandit，实验性）**：默认关闭且零写盘；支持可调遗忘因子（`discount_factor`，默认 `0.99`）平滑适应上游速度与稳定性波动。建议先开「影子模式」积累脱敏决策日志（`bandit_shadow.jsonl`），再用 `model-router-cli shadow-report` 做离线反事实回放对比不同遗忘因子与奖励权重后再决定是否放量。
* **主流 AI 客户端一键接入，随时无损回滚**
  * 内置 **Claude Code**、**Claude Desktop (Windows 3P 网关模式)**、**Codex CLI / Codex 桌面版**、**Antigravity**、**OpenCode** 的本地自动检测与一键开关接入。
  * 写入前自动备份原配置文件，关闭开关即原样还原；不改动官方登录态（如 Codex 的 `auth.json`），密钥与令牌加密存入系统凭据库（Windows Credential Manager / macOS Keychain），绝不在界面明文回显。
* **多协议入口、跨协议桥接与 Reasoning Effort 全链路控制**
  * 同时提供 OpenAI Responses（`/v1/responses`）、Anthropic Messages（`/v1/messages`）和 Chat Completions（`/v1/chat/completions`）三个本机入口；仅配 Responses 上游时，`/v1/messages` 自动桥接转发。
  * 支持各客户端 `reasoning_effort` 全链路透传与按模型覆盖；进行中的工具调用轮次与上游加密推理状态严格绑定原模型；仅在 TCP/TLS 建连未受理前重试，上游 `429` / `5xx` 直接透传，**绝不盲目重试导致重复计费**。

---

## 快速上手（3 步用起来）

1. **下载安装**：前往 [Releases](https://github.com/DicSeek/RosterCast/releases) 下载对应平台安装包或静态二进制：
   * **Windows x64**：`.exe`（NSIS 安装包）或 `.msi`
   * **macOS**：Apple Silicon（`aarch64` `.dmg`）或 Intel（`x64` `.dmg`）
   * **Linux / WSL / 服务器（无界面）**：静态单文件 `model-router-cli-linux-{x86_64,aarch64}-musl.tar.gz`，或轻量多架构 Docker 镜像（`ghcr.io/dicseek/rostercast:latest`）
2. **添加供应商与模型**：打开左侧 **「模型与供应商」**，填入你的上游地址与 API Key（自动加密存入系统凭据库），拉取或添加模型，并为轻量档 / 旗舰档或自定义路由组分配模型（补全美元单价即可解锁美元省钱账单），保存即热重载生效。
3. **选预设并一键接入客户端**：在 **「设置」** 选一套符合习惯的场景预设（默认「日常均衡」），再打开 **「客户端接入」** 生成本机网关令牌并打开对应客户端开关（按提示重启客户端），即可在 **「总览」** 与 **「实时流量」** 查看实时分流、7 天省钱金额与首字提速对比。

> [!NOTE]
> **macOS 首次打开说明（未签名 / Gatekeeper 提示）**
> 当前发布的 macOS `.dmg` 尚未进行 Apple Developer 证书签名与公证，首次启动时系统可能弹出「“RosterCast”已损坏，无法打开」或「无法验证开发者」。将 `RosterCast.app` 拖入「应用程序」文件夹后，在终端执行一次以下命令清除隔离属性即可正常打开：
> ```bash
> xattr -cr /Applications/RosterCast.app
> ```
> 如仍被拦截，请前往「系统设置 → 隐私与安全性」点击「仍要打开」。

---

## 支持的客户端

| 客户端 | 接入协议 | 平台 | 一键开关 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| **Claude Code** | Messages | Windows / macOS | 支持 | 仅合并 `~/.claude/settings.json` 中的 `env` 网关字段并清理冲突密钥；支持 `auto` 与 `route/<id>`。 |
| **Codex CLI / Codex 桌面版** | Responses | Windows / macOS | 支持 | 通过 `toml_edit` 无损更新 `~/.codex/config.toml` 的 `[model_providers.model-router]`，保留注释与其他供应商，不碰 `auth.json` 登录态。 |
| **Antigravity** | Chat Completions | Windows / macOS | 支持 | 合并 `~/.antigravity/settings.json` 网关字段与模型目录地址，保留其他个性化设置。 |
| **OpenCode** | Chat Completions | Windows / macOS | 支持 | 合并 `~/.config/opencode/opencode.json` 中的 `model-router` 供应商与模型别名。 |
| **Claude Desktop (3P)** | Messages | Windows | 支持 | 需先在 Claude Desktop 开启第三方推理（3P）模式；接入后自动生成带 Windows DPAPI 加密令牌的独立配置，不影响原有配置。 |
| **DeepSeek Harness** | Responses | 跨平台 | 手动填写 | 自定义模型 API 选择 OpenAI Responses，Base URL 填 `http://127.0.0.1:8787/v1`，模型填 `auto` 或 `route/<id>`。 |

---

## 桌面端 6 大功能页

1. **总览**：一键启停网关、切换全局默认分流目标（自动分流 / 强制轻量 / 强制旗舰 / 指定路由组）、查看**持久化 7 天省钱与首字提速账本**（含每日趋势柱图与「近 7 天 / 本次运行」切换），并内置**离线演示模式**与**本地快速试测**。
2. **智能路由**：可视化管理自定义路由组（`route/<id>`），配置参与模型、任务分工角色、优先硬规则、可选远程语义分类器（支持最近历史窗口），支持自然语言让 AI 生成规则草案并离线回归验证。
3. **实时流量**：实时滚动查看最近 500 条脱敏请求记录，展示命中模型、路由组/规则、首字耗时（TTFT）、总耗时、Token 用量与费用估算（含 `~` 兜底估算标记），并支持在详情抽屉一键纠错写入 **L2a 语义反馈记忆库**。
4. **模型与供应商**：统一管理多个上游供应商与模型池，支持一键拉取上游模型列表、单模型连通性检测、模型级 `reasoning_effort` 覆盖以及基础分流档位分配。
5. **客户端接入**：自动探测本机已安装的 AI 客户端，提供一键接入/断开回滚、目标模型切换以及手动配置片段。
6. **设置**：顶层提供 3 套**一键场景预设**与费用上限/未识别别名策略；底部折叠**高级 / 实验性路由选项**（细分策略、L2b / ONNX 本地句向量、LinUCB Bandit 影子与在线自适应、亲和与自定义别名），以及本机端口、凭据令牌、主题、托盘与脱敏诊断报告导出。

---

## 隐私、安全与协议边界

* **隐私与数据边界**：RosterCast 默认仅监听 `127.0.0.1`（容器/服务器场景需显式设置 `allow_non_loopback = true` 且强制校验 ≥ 24 位强随机令牌），运行在本地并不代表对话数据留在本地——你的提示词、历史消息与工具结果仍会转发给你配置的上游模型供应商。网关本身不执行任何工具、不落盘原始提示词与回复内容、不开放外部 HTTP 管理端口，也不向 `config.toml`、`savings_ledger.json`、`bandit_shadow.jsonl` 或日志写入任何明文 API Key / 令牌。
* **协议兼容边界**：
  * `/v1/responses` 需要配置 Responses 上游（暂未实现 `Responses → Messages` 反向桥接）。
  * `/v1/messages` 优先使用原生 Messages 上游，也支持自动桥接到 Responses 上游；`/v1/messages/count_tokens` 仅在存在原生 Messages 上游时可用。
  * `/v1/chat/completions` 可复用任一上游协议（结构化输出需要 Responses 上游）。
* **健康检查（`GET /health`）**：无需认证，仅返回本地已注册路由与静态候选状态（`upstream_probe=not_checked`），不暴露任何供应商名称、地址、模型名或密钥。

---

## 项目结构

```text
Cargo.toml                    # Cargo 工作区根配置
crates/router-core/           # 核心路由引擎（基础分档 + hybrid 路由组 + 健康熔断 + 语义记忆 + LinUCB Bandit）、HTTP/SSE 网关、持久化账本与凭据抽象
apps/router-cli/              # 无界面命令行网关（model-router-cli）
apps/router-desktop/          # Tauri v2 跨平台桌面端（Rust 后端 + 系统托盘 + Windows/macOS 系统凭据库 + React/TS/Tailwind 前端）
eval/                         # 离线路由评估集与实测脚本
```

---

## 本地开发与构建（Windows / macOS）

### 环境要求
* **Rust stable**（Windows：`x86_64-pc-windows-msvc`；macOS：`aarch64-apple-darwin` / `x86_64-apple-darwin`）
* **Node.js 20+** 与 `pnpm`
* **Windows**：Visual Studio C++ Build Tools（含 Windows 10/11 SDK）+ Edge WebView2 Runtime（Win10/11 默认内置）
* **macOS**：Xcode Command Line Tools（`xcode-select --install`）

### 常用命令

```bash
# 1. 安装前端依赖并构建前端资源
npx pnpm --dir apps/router-desktop install --frozen-lockfile
npx pnpm --dir apps/router-desktop run typecheck
npx pnpm --dir apps/router-desktop run build

# 2. Rust 全工作区门禁（格式、静态检查、297 项单测与集成测试）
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

# 6. 构建正式安装包（Windows NSIS/MSI 或 macOS DMG）
npx pnpm --dir apps/router-desktop tauri build
```

### 无界面 CLI 与 Docker 部署（Linux / WSL / 服务器）

`model-router-cli` 具备与桌面端一致的持久化能力（`savings_ledger.json`、`semantic_memory.json`、`bandit_state.json`、`bandit_shadow.jsonl`）、`SIGTERM` 优雅退出、`SIGHUP` / `--watch` 配置热重载，以及终端接入与报表命令：

```bash
# 1. 生成强随机本机令牌（非回环绑定时强制要求 >= 24 字符）
export ROUTER_LOCAL_TOKEN="$(openssl rand -hex 24)"
export OPENAI_API_KEY="sk-..."
export ANTHROPIC_API_KEY="sk-ant-..."

# 2. 校验配置并启动（持久化目录默认读取 ROUTER_DATA_DIR 或 ~/.local/share/model-router）
model-router-cli check --config ./config.toml
model-router-cli serve --config ./config.toml --data-dir ./data --watch

# 3. 打印 Claude Code / Codex / OpenCode 接入片段（不回显明文令牌）
model-router-cli connect --config ./config.toml --client all

# 4. 查看持久化 7 天省钱/缓存命中/提速报表 & Bandit 影子离线回放分析
model-router-cli stats --data-dir ./data
model-router-cli shadow-report --data-dir ./data
```

使用 Docker Compose（镜像默认容器内绑定 `0.0.0.0:8787` + `allow_non_loopback = true`，宿主机仅映射 `127.0.0.1:8787`）：

```bash
cp config.example.toml config.toml
docker compose -f docker-compose.example.yml up -d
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
