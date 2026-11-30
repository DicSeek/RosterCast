# Implementation Status (V2.1)

## 运行时语义分类器触发时机与防误配提示（2026-11-30）

- 后端 `ClassifierMode` 默认已为 `after_rules`，字段缺失时由 Serde 默认补齐；未做配置迁移或覆盖，显式 `before_rules` 保持序列化、重载和运行行为。
- 新开启分类器默认 after；下拉文案注明推荐原因，存在确定性规则且设置 before 时显示费用/延迟警告及快捷切换。说明中注明状态亲和性与预算硬保护的例外。
- 新增覆盖默认、显式 before 往返、difficulty 规则 after 命中跨三种入口零分类调用的回归测试；当前验证结果和 Release 产物将在门禁完成后补记。

## 基础难度分类器与自定义规则难度条件（2026-11-30，本轮交付）

- **本阶段核心功能完成：是（离线 Rust/前端证据）**。`RoutingConfig.difficulty_policy` 新增 `balanced`（默认）、`conservative`、`cost_first` 三档；旧配置缺失字段时反序列化为 balanced。自动路由按硬护栏、最新输入轻量分类、长上下文/结构复杂度评分及最近两轮复杂上下文继承判定，保持工具错误、未完成工具轮次和状态亲和性安全边界；不记录用户提示词正文。
- **分类行为**：balanced 下 `1`、`你好`、`我交给你一个任务`、`把按钮文字改成保存`、`翻译 hello`、简短语法问答走 Flash；明确复杂、复杂+窄冲突、长上下文、多文件/代码结构及复杂会话中的短追问走 Flagship。仅扫描 `prior_user_texts.rev().take(2)`，明确新窄任务不会被旧历史粘连。**长度本身不是判据**：`short_chat` 兜底要求同时满足「无任务动词、无工程名词、无代码块/文件引用、非指代式追问」，因此「实现一个分布式锁」这类短句仍走旗舰。原因码新增 `trivial_chat`、`simple_task`、`simple_qa`、`short_chat`、`inherited_complex`、`complex_and_narrow_conflict`、`long_context_complex`、`high_complexity`、`cost_first_default` 等，桌面预演/监控提供中文说明与原始码。
- **自定义路由联动**：`RouteCondition::Difficulty { difficulty = "simple" | "complex" }` 可用于 any/all，分别复用同一判定结果的 Flash/Flagship；离线预演、RuleEditor 与 AI 草案提示/schema 校验均已接通，旧规则条件继续兼容。
- **桌面与配置**：规则与系统设置新增三档策略选择器及中文说明；自定义规则编辑器新增基础难度条件；`config.example.toml` 补充配置注释。
- **评测变更**：离线集由 46 扩展为 58 个用例，新增 10 个日常轻量、2 个策略差异用例；原 uncertain 中 7 个独立短/轻量用例预期从 Flagship 改为 Flash，明确复杂冲突与复杂权衡用例仍保持 Flagship。`critical_missed=0`。
- **本轮实测**：`cargo fmt --all -- --check` 通过；`cargo clippy --workspace --locked --all-targets -- -D warnings` 通过；`cargo test --workspace --locked --all-targets` 通过（Rust/桌面全部测试）；`cargo run -p router-core --example offline_eval --locked` 通过（58/58，critical_missed=0）；最终前端源码的 `npx --yes pnpm --dir apps/router-desktop run typecheck` 与 `run build` 均通过。此前长上下文测试 fixture 未达阈值的失败已修复，全量重跑通过；未放宽产品阈值或删除断言。
- **隔离组件验收**：使用 `apps/router-desktop/target/difficulty-policy-acceptance.{html,tsx}` 合成配置与 mock IPC，实际操作 SettingsPage、SmartRoutesPage/RuleEditor 和 TrafficPage。旧配置缺策略时显示 balanced；三档逐一选择并核对保存参数；新建难度条件默认 simple，可改 complex，any/all 参数进入保存及预演候选配置；修改条件清除旧预演，重新挂载保留已保存的内存配置；预演与监控表/详情同时显示中文原因及原始码。原因映射定向核对包含合法规则 ID `fallback` 不误报备选回退、真正 `:fallback` 标记、状态绑定、未知码透传等六项。修正省钱优先说明，短追问继承仅适用于 balanced。隔离页交互期间捕获的新增运行错误为空；普通 Vite 根页既有 `transformCallback`/`invoke` 错误仍属非 Tauri 环境，不计作原生结果。上述组件证据只证明 React 编辑、参数传递和显示，不证明 Rust 选路、落盘或原生 IPC；实际选择器与离线预演行为由 Rust 测试证明。
- **边界 / 延期**：未调用真实付费上游，未读取或修改真实客户端配置，未运行原生桌面 GUI 或真实客户端接入/断开，未重建本轮 Release 可执行文件或安装包，未提交/推送；这些不属于本轮离线核心链路证据。

- **Current Phase (2026-11-29)**: 全局 `auto` 运行时目标、磁盘草稿/网关快照隔离、编排助手输出额度三项源码与桌面 Release 构建已完成。Rust 全目标编译、前端 typecheck/build 通过；按本轮要求未运行测试套件，未进行原生 IPC/真实上游/真实客户端验收。最新桌面产物与证据见本节，历史阶段的测试结果不作为本轮验证。
- **Workspace**: `D:\AAA反重力\rust路由程序` (`Cargo.lock` & `apps/router-desktop/pnpm-lock.yaml` generated and locked).

## 全局 auto 目标、配置草稿隔离与编排额度（2026-11-29，当前交付）

- **本阶段核心功能完成：是（源码与编译/构建交付；未执行测试套件）**。总览可在基础 `auto` 与已启用 `route/<id>` 间切换，仅改网关内存，不写网关 TOML 或客户端配置；基础目标保留三档覆盖，自定义目标复用组规则与运行时分类器，顶部徽标和目标说明同步显示。切换仅影响新的 `auto` 请求，显式 `fast`/`strong`/`route/<id>` 不跟随。应用进程重启后恢复基础 `auto`。
- **连续性与失效语义**：三种生成入口对 `auto` 先调用现有亲和性解析与 pinned-plan 构造，优先原上游，不因切组而检查新组成员；沿用协议/过期/冲突/能力/预算保护，禁止绑定请求故障切成员。选中组被删除或禁用后保留目标字符串，新 `auto` 请求和离线预演明确报错，界面提示重新选择，不静默回落、不因缺失组 panic；有效原上游的续接仍优先。Messages 原生计数跟随目标但保持确定性、不调用分类器。
- **总览预演**：请求模型选择器列出 `auto`（跟随全局）、`fast`、`strong` 和所有配置组（含禁用标记）；展示组名/ID/成员与规则数、命中规则名/ID及分类器离线提示。`preview_route` 在控制器内解析当前目标，仍不发外网请求；修改输入/目标/配置会清除旧结果并丢弃过时响应。
- **草稿/运行时隔离**：`get_config` 同时返回控制器快照、可不完整的磁盘草稿、未应用差异和读取错误。`save_config_draft` 始终只写磁盘（停机也不隐式替换控制器，避免并发启动时被重置/停机）；App 保存后重新读取后端，不再 `setConfig(explicit)`。供应商页读写磁盘草稿，自定义路由、接入中心、规则设置和总览仅使用控制器快照。全页共用醒目未应用提示及一键应用按钮；应用仍走既有验证、密钥解析、监听预备、持久化后发布路径；失败不破坏旧网关。未应用草稿存在时，其它配置编辑页保存会明确阻止，避免旧快照覆盖草稿。
- **编排输出**：`commands/ai.rs` 直接尊重 `model.max_output_tokens`，取消 4096 截断；响应限制及错误文案统一为 1 MiB。原最多 300 秒截止、单次请求不自动重试、不落盘、不记录描述/响应正文及其它安全验证保持不变。
- **改动源码**：`crates/router-core/src/controller.rs`、`api/{mod,common,messages}.rs`、`routing/selector.rs`；`apps/router-desktop/src-tauri/src/commands/{config,gateway,ai}.rs`、`src-tauri/src/lib.rs`；桌面 `src/App.tsx`、`src/components/Layout.tsx`、`src/pages/{DashboardPage,ProvidersPage}.tsx`、`src/lib/{types,tauri}.ts`。另新增 `apps/router-desktop/target/runtime-routing-preview.{html,tsx}` 隔离组件预览，未打入生产入口。
- **编译与产物**：`cargo check --workspace --all-targets --locked` 通过（含测试目标的编译，不执行测试）；`npm --prefix apps/router-desktop run typecheck` 通过；`npm --prefix apps/router-desktop run desktop:build` 通过（`tauri build --no-bundle`，内部执行 `tsc --noEmit && vite build`）。日志为 `target/runtime-routing-final-check.log` 和 `target/runtime-routing-desktop-build.log`。本轮修改 Rust 文件的 `rustfmt --check` 通过；全工作区 `cargo fmt --all -- --check` 曾因已有 `commands/ai/tests.rs` 格式差异失败，未为此改无关测试文件。
- **最新桌面产物**：`target/release/router-desktop.exe`，21,371,904 bytes，SHA-256 `BF67409938B07B15557952AD3CE1158F5D5015362E16E5CC3AAC2DB1D1DEE36B`；内嵌最新 `apps/router-desktop/dist`。没有生成 NSIS/MSI 安装包，也没有重建 CLI Release。交付前 `Get-Process -Name router-desktop` 检出数量为 0；未主动结束或启动原生应用。若用户另有旧版在运行，应先从托盘完全退出再打开新产物。
- **组件预览边界**：通过 preview 工具运行独立 1421 端口及上述合成数据/mock IPC 页面，确认目标选择、基础覆盖隐藏、请求下拉、组/规则展示、保存草稿后运行时模型不增加、自定义页不显示草稿独有模型、点击应用后模型出现并清除提示。隔离页面记录的新增错误为空；首次普通 Vite 根页因无 Tauri IPC 产生的 `transformCallback` 错误不当作原生运行结果。该证据只覆盖 React 界面/参数流，不证明 Rust 真实选路、原生命令或实际落盘。
- **排除/延期**：遵用户要求未执行单元/集成测试套件，未运行真实/付费 LLM 分类或编排请求，未进行原生桌面验收、真实客户端接入/断开；没有修改真实客户端配置、提交、推送、安装或发布。

## 可用模型池与基础智能路由拆分（2026-11-29，历史阶段）

- **本阶段核心功能完成：是（源码 + 离线/loopback HTTP + 组件交互）**。供应商与模型页的「可用模型池」只维护资产，列表限高 420px、内部滚动；手动新增和 API 勾选只加入模型池，新资产不带 `tier`，不会自动进入基础路由。池中显示基础/自定义引用或「未分配」，删除池排序和档位编辑。池正下方「基础智能路由」只有 Flash / 旗舰两档的手动添加、移除、上移、下移；同一模型可以同时在两档，无一键智能填充。独立「自定义智能路由」页继续引用同一模型池。
- **配置与兼容**：`ModelConfig.tier` 变为可选，仅用于旧配置兼容；缺失 `routing.basic_routing` 时按旧模型顺序和旧 `tier` 推导，缺失 `tier` 默认为旗舰。前端读取时生成显式可编辑两档，保存/应用提交显式配置；已有显式配置原样保留。显式两档成员用 `{ provider, id }` 复合引用，候选顺序由各槽位决定；档位来自命中槽位而非资产的旧标记。`effective_basic_tier_models` 统一选择器、可用别名、模型列表、客户端就绪判断及成本基线的数据来源，旧配置保留原协议优先顺序。
- **空配置是明确状态**：`basic_routing = Some({ flash: [], flagship: [] })` 不等于缺省，校验、保存、热重载和重启都不再从模型池推导候选；`auto / fast / strong` 明确返回 `no_qualified_candidate`，启用的 `route/<id>` 仍正常服务、模型列表不暴露已停用的基础别名。基础槽位分别校验未知引用和同档重复，跨档复用合法。供应商/模型删除及标识变更同时检查 basic_routing 与 route_groups 的成员、默认、备选、规则、职责、分类器引用，阻止操作并显示具体引用位置，不静默改配置。
- **真实后端证据**：`routing_cases` 覆盖槽位优先级、池中未分配资产排除、同模型跨档/状态亲和性、旧配置、显式空、非法引用与跨协议顺序。`route_groups_gateway::basic_slots_hot_reload_and_empty_persistence_survive_restart_over_http` 实际运行 loopback 网关/上游，临时 TOML 保存、热重载、停机重建；空基础路由后，三入口 × 三别名全部 503 且没有上游调用，OpenAI/Antigravity 模型列表仅暴露启用组，自定义组仍 HTTP 200。桌面真实配置命令测试 `rc_apply_explicit_empty_basic_slots_preserves_custom_only_config` 验证 apply、运行时配置和临时落盘一致、自定义组继续请求成功。
- **续接会话的补齐**：核对并保留上一会话的拆分实现；修复新增 HTTP 验收的两处响应格式断言：Messages 错误码位于 `error.message` 的稳定前缀，Antigravity 列表位于 `body.list`，没有改产品响应格式或削弱断言。格式化本轮相关 Rust 测试；独立预览使用 1421，未干扰已占用的 1420。
- **最终门禁全部通过**：`cargo fmt --all -- --check`；`cargo clippy --workspace --all-targets --locked -- -D warnings`；`cargo test --workspace --locked --all-targets`（226 passed，0 failed/ignored）；`npm --prefix apps/router-desktop run typecheck`；`npm --prefix apps/router-desktop run build`。全量测试在断言修复后通过，并在 Rust 格式化后再次通过。原始输出：`target/basic-routing-workspace-tests-final.log`、`target/basic-routing-clippy.log`、`target/basic-routing-typecheck.log`、`target/basic-routing-frontend-build.log`。
- **组件验收及边界**：复用 `apps/router-desktop/target/basic-routing-acceptance.html` 的合成模型 + mock IPC，实际操作 App/ProvidersPage/ModelTable/BasicRoutePanel：旧配置迁移为 2/7；手动/API 新增仍未分配且无 tier；同模型跨档、双向排序、移除、首尾按钮禁用；模型与供应商的删除/改名引用保护；两档清空后的校验/保存/应用参数，以及重挂载后仍为空；空池选择和添加禁用。1280px 两列、768px 单列，池列表的 max-height=420px / overflow-y=auto 由计算样式确认，验收后恢复默认视口。截图：`target/basic-routing-component-empty-slots-20261129.jpg`。这些只证明 React 组件与参数传递，不是 Rust 预演、原生 IPC 或文件落盘证据；真实后端证据为上一条 HTTP/命令测试。普通 Vite 根页曾因缺少 Tauri IPC 报 transformCallback，fixture 重载后无新增同类错误，未把普通浏览器报错当作原生结果。
- **本轮排除/延期**：未重建本轮 Release exe、未运行本轮原生桌面 GUI或真实供应商/真实客户端联调，未安装打包/发布；没有改真实客户端配置、没有接入/断开真实客户端、没有消费真实供应商额度，没有 commit/push。原生或客户端后续验收仍必须重定向到全新临时 home/data 目录，绝不使用真实用户配置。

## Messages→Responses Bridge (historical baseline, 2026-11-28)

- **Problem**: with only a Responses (`magpie`-style) provider configured, `server.messages` could not be enabled — `validate_structure` rejected it and tier filtering forbade cross-protocol routing, so the Claude Code row in 客户端接入中心 stayed disabled ("未接入 · sonnet[1m] 现指向其它地址").
- **Core**: new `crates/router-core/src/api/messages_bridge.rs` (request / response / stream 三个子模块) translates Anthropic Messages → OpenAI Responses requests (system→instructions, messages→input, images→`input_image` data URIs, `tool_use`→`function_call`, `tool_result`→`function_call_output`, tools/tool_choice/max_output_tokens/output_config) and translates both JSON replies and Responses SSE (`response.output_text.delta`, `output_item.added|done`, `function_call_arguments.delta`, `completed|incomplete`) back into Anthropic `message` objects and `message_start…message_stop` events. `messages.rs` picks a native Messages upstream when one exists, else routes through `select_translated_route` (opaque signed-thinking affinity stripped); `count_tokens` returns `501 count_tokens_unavailable` rather than fabricating a count. `validate_structure` now warns instead of failing when an enabled endpoint has no same-protocol model.
- **Desktop**: `endpoint_ready` for Claude Code / Claude Desktop is `server.messages && (Messages tiers || Responses tiers)`; the Clients page shows the blocker inline instead of tooltip-only; dead "关闭 /v1/messages 并应用" hints were removed and the protocol row explains the translation.
- **Tests**: `messages_bridge` unit tests (7) + `gateway_integration::bridge_serves_messages_from_a_responses_only_upstream` (JSON, SSE text, SSE tool round, `function_call_output` follow-up, `count_tokens` 501) all pass; `clippy --workspace --all-targets -D warnings` clean. (Historical count at the time of writing: `136/136`; the current workspace count is `179` in debug, `180` with the release-only asset gate.)
- **Provider User-Agent**: `ProviderConfig.user_agent` (optional) is sent as the upstream `User-Agent`; relays that allowlist clients return `403 client_not_allowed` otherwise. The gateway never impersonates a client on its own — only the value the user configures in the provider form.
- **Live verification (2026-11-28)**: real config with `magpie` (`xingchiapi/gpt-6.1-sol` flagship, `codearts/deepseek-v4.1-flash-1017` flash) on `127.0.0.1:8787` — `/v1/messages` non-stream, SSE text, and `tool_use` round all correct; real Claude Code 2.1.332 answered and completed a Bash tool round through the gateway. `routing.unrecognized_model_policy = "map_to_auto"` keeps Claude Code's saved `modelPicker` names (e.g. `auto/gpt-6.2-sol`) working instead of failing `invalid_model_alias`.
- **Autostart**: `AppSettings.autostart_gateway` (default `true`) starts the gateway from Tauri `setup`, since a connected client is unusable while the gateway is down.

## 自定义智能路由首条核心链路（2026-11-28）

- 已接通独立的顶层 `[[route_groups]]`：引用已配置的至少两个成员，保留原始描述，按顺序匹配五类确定性条件（关键词、图片、最新用户文本字符长度、工具错误、结构化输出），支持 any/all、默认成员或拒绝；不扩展原有 Tier/ModelAlias。
- 第六页签「自定义智能路由」支持组/成员/规则编辑、排序、草稿预演、保存应用、启停、删除及复制 `route/<id>`；监控展示组、规则与实际模型。目标不可达或不满足能力/上下文/预算时明确拒绝，不换成员；未知名称保留原有策略。
- 状态绑定优先：组外绑定拒绝，组内绑定沿用 `state_affinity`、记录组且不伪造规则命中；工具错误规则不能越过绑定。普通选路原因码为 `group:<id>:<rule-id>` / `group:<id>:default`。
- 本轮验证仅为离线/loopback mock：`cargo fmt --all -- --check`、`cargo clippy --workspace --locked --all-targets -- -D warnings`、`cargo test --workspace --locked --all-targets`、桌面前端 typecheck/build 均通过；新增 HTTP 集成覆盖三入口、Chat SSE/遥测、状态绑定、能力/协议/预算拒绝、429/5xx/连接失败不换成员及临时 TOML 保存重载。首轮源码交付时尚未运行本功能的原生桌面 GUI，也未更新历史 Release 二进制；后续重编译与原生隔离验收结果见下一节。真实客户端/上游验收仍未运行；未执行真实客户端接入/断开，未提交或推送。
- 本轮已接通 AI 草案控制面链路：自定义智能路由页明确展示发送给所选供应商/模型的描述、成员能力与当前规则，使用凭据库密钥和 `UpstreamClient` 按 Responses/Messages 发非流式 JSON 请求；严格解析、上限校验、编造成员丢弃告警、超时/4xx/5xx/非 JSON 失败均不静默修补。候选草案可编辑、差异对照、确定性预演，只有明确确认后才进入已有 `save_and_reload_config`；mock 覆盖正常、编造成员、非 JSON、超时、4xx/5xx，验收只用临时数据目录。运行时仍是确定性规则，LLM 运行时分类器未做。
- 本轮明确延期：运行时 LLM 分类、规则级备选/故障转移、客户端一键选组、正则/脚本、导入导出、组级预算、真实供应商与真实额度验收。既有待办（安装包、真实客户端及真实上游评估）仍未由本轮补齐。

## 新版可执行文件与原生隔离验收（2026-11-28）

- 在项目根目录完成 `npm --prefix apps/router-desktop run desktop:build`（Tauri `--no-bundle`，重新 typecheck/build 并内嵌最新前端）、`cargo build -p router-cli --release --locked`；另完成 `cargo build -p router-desktop --locked`，供隔离验收使用。CLI 的 `--version` / `--help` 以及针对本轮 GUI 保存后的临时配置执行 `check --config ...` 均已实际运行成功。
- 新 Release 文件（下文旧版哈希仅作历史记录）：
  - `target/release/router-desktop.exe`：21,005,312 bytes；SHA-256 `D264E5E95393884DF5FF40D95710E040A351B1EC9D88B75E1BDA88F639C8F454`。
  - `target/release/model-router-cli.exe`：8,350,720 bytes；SHA-256 `281110F103AB035BD0927205E82AF3F65457C04A770D592444236D0D90183162`。
- **隔离边界**：Release 编译时不包含 `MODEL_ROUTER_DATA_DIR` / `MODEL_ROUTER_HOME` 开关，因此没有用这些变量直接启动 Release，更没有把这种启动宣称为隔离。原生 GUI 实测使用同一源码新编译的 `target/debug/router-desktop.exe`（默认 `custom-protocol`，内嵌前端，不依赖 Vite/1420）。数据目录、客户端 home、WebView 用户数据目录均指向全新临时目录；最终完整验收配置的 token/provider secret source 全部为 `env`，使用专门测试变量，不读真实凭据。
- 已实际点击内置「一键开启离线模拟模式」并生成/预演草案；为验证保存后仍可调用上游，新增极小的 `apps/router-desktop/src-tauri/examples/ai_mock_host.rs`，**直接复用现有 `MockServerManager`**，独立提供 loopback mock，不另写供应商或 HTTP 客户端。该 helper 的 build、fmt check、定向 Clippy 均通过。
- **原生 GUI 核心链路通过**：选择成员/Responses 编排助手 → 核对发送内容并同意 → 生成草案 → 编辑职责 → 预演命中 A → 确认采用但不落盘 → 点击「保存并应用」才持久化/热重载；再选择 Messages 编排助手要求改给 B → 展示旧 A/新 B 差异 → 丢弃不覆盖 → 再生成、编辑规则名、预演 B → 确认并保存。待确认草案的保存按钮禁用；生成/预演/采用前后均核对临时配置哈希和运行时配置，未提前写入。
- 保存后对实际本机网关发 `route/new-route-group` 请求，HTTP 200，实际返回 `mock-resp-flagship`（B）。原生前端重载、**关闭并重新启动原生进程**后，仍从临时 TOML 恢复 B、用户编辑的规则名和两条职责。
- 原生 `export_diagnostic_report` 实测：密钥哨兵泄漏数 0，描述原文不在报告中，路由组内容为 `omitted_for_privacy`；临时日志检查未发现本轮描述或生成提示标记。最终完整 GUI 验收及进程重启前后，对 8 个真实配置路径的存在性、大小、修改时间、SHA-256 比对均一致；未执行真实客户端接入/断开或配置写回。
- 尝试记录：首个临时窗口退出后，依赖该窗口 mock 的第二窗口曾显示「无法连接到编排助手上游」，未保存；随后改用独立现有 mock helper 完成全部验收。首次尝试的元数据检查曾观察到一个真实客户端文件修改时间变化（大小不变），没有回写或恢复该文件，也没有将当次检查记作通过；后续完整验收增加 SHA-256 并通过上述 8 路径检查。
- 证据：`target/ai-gui-acceptance/acceptance.json`、`03-native-revision-diff.png`、`05-native-process-reopened.png`；临时原生启动与 CDP 驱动保存在同目录。所有自行启动的验收进程在验收结束后关闭。此次没有重跑全工作区测试（上一轮测试已通过），没有直接验收 Release 窗口、没有访问真实供应商/消耗真实额度，没有 commit/push。
- **运行时仍是确定性规则，LLM 运行时分类器未做。**

## 路由组缺陷修复与 Release 重建（2026-11-29）

- 已修复空规则组新建/成员变更后的 AI 首次生成、关键词空格与中英文逗号、移除成员后默认/职责/失效目标选择、AI 最外层单层 Markdown 围栏与缺失职责告警；供应商/模型被路由组引用时阻止删除或标识修改并展示引用组。补上 Chat 入站预演选择器和 UI 选项，保留旧 `protocol` 兼容。
- **离线验证通过**：`cargo fmt --all -- --check`、`cargo clippy --workspace --locked --all-targets -- -D warnings`、`cargo test --workspace --locked --all-targets`（188 passed）、`npx --yes pnpm --dir apps/router-desktop run typecheck`、`npx --yes pnpm --dir apps/router-desktop run build`、`cargo build --workspace --locked --release`。AI 定向测试 8/8、Chat 预演定向测试 1/1 通过；未访问真实上游。
- Release 产物已更新：`target/release/router-desktop.exe`（20 MiB，SHA-256 `78B58A416440D810FC5215968187B0E25A19FA4908181A826C8472A89F4C8F7D`）、`target/release/model-router-cli.exe`（8.5 MiB，SHA-256 `3B2B9107268165BBAD275380FD5D42DD75A922B31E9F2FF365DF50E938750B9C`）。发行版现尊重显式 `MODEL_ROUTER_HOME` / `MODEL_ROUTER_DATA_DIR`，用于隔离目录验收。
- **尚未完成原生 Release 冒烟**：预览浏览器的自动安全门拒绝启动隔离 Release launcher（标记 `Security Weaken`）。Vite 截图只证明静态界面可渲染；其 Tauri IPC 错误属非原生预览环境，不能当作桌面运行证据。因此这轮没有声称真实目录比对通过，也没有声称 Release 原生 GUI 无崩溃；需获准后再启动临时目录验收。未改真实客户端配置，未调用付费上游，未 commit/push。

## 组内显式备选与受控自动回退（2026-11-29）

- **本阶段核心功能完成（离线 + loopback mock 验收）**：规则支持可选 `fallback_members`，默认成员支持可选 `default_fallbacks`，`allow_member_fallback` 缺省 `false`。所有备选列表独立校验组内归属、去重、禁止自指和最多 8 个；旧配置/旧严格模式保留，不从其它规则、Tier 池或组外补成员。
- 开启后按显式顺序预检协议/能力/上下文/预算，首个合格成员成为 primary，全部失败保留原主目标的详细错误。预检改选标记 `group:<id>:<rule-or-default>:fallback`，预演与遥测保留原 `matched_rule`。连接回退复用原 `ConnectUnaccepted` 循环，只收集剩余合格、同 wire 且已获跨供应商授权的成员，并受 `max_connect_retries` 限制；实际改投也标记 `:fallback`、更新实际目标档位。429/500/其它已接受响应与流式中断没有新增重试；状态绑定始终无备选。
- AI 草案可省略备选字段，也可返回有序备选；过滤编造/未选定成员并告警，超限/重复/自指仍拒绝，AI 不得自行开启回退。UI 支持默认关闭的安全说明开关、规则/默认备选添加/排序/删除，移除组成员和切换主目标时同步清理失效/自指备选；AI 对照摘要也显示备选，预演/监控明确展示回退。
- **直接证据**：`route_groups` 与 `route_groups_gateway` 覆盖严格回归、图片/上下文/预算/协议预检、全失败不逃逸、授权/同协议/连接重试上限、绑定不回退、非法配置拒绝，以及三入口 Responses/Messages/Chat 的连接拒绝后成功（JSON/SSE）和 429/500/已接受流中断只调用一次。AI mock 验证可选字段和编造备选过滤。配置落盘/重开仅用临时目录。
- **全量门禁通过**：`cargo fmt --all -- --check`；`cargo clippy --workspace --locked --all-targets -- -D warnings`；`cargo test --workspace --locked --all-targets`（199 passed，0 failed/ignored）；桌面前端 `typecheck` / `build`；`cargo build --workspace --locked --release`。原始门禁输出：`target/member-fallback-gates.log`。
- **浏览器证据的边界**：通过 `apps/router-desktop/target/fallback-acceptance.html` 的隔离 fixture 运行实际 SmartRoutesPage/RuleEditor/TrafficPage 组件，验证默认关闭、开关隐藏且保留备选、添加/双向排序/删除、移除成员后同步清理、保存回调携带新字段、预演/监控徽标及详情；合法规则 ID `fallback` 不误报回退。fixture 的预演结果与遥测是合成数据，不是原生 IPC 或实际选路证据；实际 selector/HTTP 转发证据来自上述 Rust 离线/mock 测试。普通 Vite 根页缺少 Tauri IPC 的报错不计作原生运行结果；原生桌面 GUI 本轮未运行。
- **Release 已更新**：`target/release/router-desktop.exe`，20,986,368 bytes，SHA-256 `37F7B6782DEBD495478C13BFF4D5D91F42E0C21F252085CFCFC30F919FE62D89`；`target/release/model-router-cli.exe`，8,840,192 bytes，SHA-256 `A7AA128B6534F47490FCB10B3EBD0346E4DD2378FA547AB3D28BC64F6C10A966`。
- **范围与延期**：未改运行时分类器和客户端接入逻辑；未调用真实供应商、未改真实客户端配置、未 commit/push。真实上游/真实客户端验收、原生 Release GUI 冒烟及安装发布未由本轮补齐。

## V2.1 Remediation Summary (2026-11-27)

1. **`generate_local_token` & Custom Token Input**: Switched local token generation in `apps/router-desktop/src-tauri/src/commands/secrets.rs` to 256-bit CSPRNG bytes via `getrandom`, returning a one-time `plaintext_once` field for a single-use copy modal in `SettingsPage.tsx` (cleared from UI state on close; post-hoc plaintext reads remain disallowed), and added manual custom gateway token input into Windows Credential Manager (`set_secret`).
2. **`save_and_reload_config` Ordering & Mock Preservation**: Added `DesktopSecretProvider::real_only()` (`keyring_store.rs`) so `save_and_reload_config_inner` validates structure, resolves real secrets (bypassing mock overrides), and completes `GatewayController::reload_config` **before** clearing mock overrides and stopping `MockServerManager`, keeping the running gateway and mock demo uninterrupted on failure.
3. **`detect_local_clients` Non-Blocking & Windowless**: Offloaded client detection to `tokio::task::spawn_blocking`, added `CREATE_NO_WINDOW` (`0x0800_0000`) to Windows subprocess invocations (`check_command_version` and `check_windows_appx`), and supplemented DeepSeek Harness detection with `dsh`.
4. **`router://metrics-updated` Trailing-Edge Throttle**: Replaced drop-only 120ms throttling in `apps/router-desktop/src-tauri/src/lib.rs` (`run_telemetry_forwarder`) with a `tokio::select!` 120ms trailing-edge flush (plus `RecvError::Lagged` handling) so the final request's `MetricsSummary` is never dropped.

## Verified Environment (2026-11-27)

- `rustc`: `1.100.0 (0ef1bc386 2026-11-09)` (`stable-x86_64-pc-windows-msvc`)
- `cargo`: `1.100.0 (3acc79c0c 2026-11-05)` *(note: `rsproxy-sparse` mirror used during crate fetch because direct `index.crates.io` timed out on this network)*
- MSVC Linker: `VS 2022 BuildTools 14.44.35207`
- `node v20.18.3` / `npm 10.8.2` / `pnpm 12.23.0` (via `npx --yes pnpm`)
- Microsoft Edge WebView2 Runtime: `158.0.4370.33`
- NSIS / WiX (`makensis` / `candle`): Not pre-installed locally; `tauri build` NSIS download from `github.com` timed out, so `tauri build --no-bundle` was used to produce the standalone portable `router-desktop.exe`.

## Executed & Passed Verification Gates

1. **Rust Formatting, Lint & Locked Workspace Tests**:
   - `cargo fmt --all -- --check` -> **Passed**
   - `cargo clippy --workspace --locked --all-targets -- -D warnings` -> **Passed (0 warnings)**
   - `cargo test --workspace --locked --all-targets` -> **Passed (179/179 tests in debug; 180 with the release-only asset gate)**:
     - `router-cli` unit tests: `2/2`
     - `router-core` unit tests: `44/44`
     - `router-core` `chat_gateway`: `24/24` (includes the five `rc_*` cross-protocol tier/tool-history regressions), `chat_translate`: `12/12`
     - `router-core` `gateway_integration`: `13/13` (includes the Messages→Responses bridge and the five `stream_outcomes_*` terminal-event tests)
     - `router-core` `route_groups`: `11/11` (route-group rules, affinity pinning, protocol validation), `route_groups_gateway`: `11/11` (end-to-end route groups through the gateway)
     - `router-core` `routing_cases`: `9/9`
     - `router-desktop` unit tests: `53/53` (token generation, mock preservation on failed save, metrics throttle, client readiness, settings defaults, concurrent settings writes, and the five `rc_apply_*` rollback-safe Apply Configuration tests)
2. **Offline 46-Case Evaluation**:
   - `cargo run -p router-core --example offline_eval --locked` -> **46/46 matched, `critical_missed=0`** (`complex` 13/13, `narrow` 13/13, `tool_round` 10/10, `uncertain` 10/10). Two CJK long-context cases were added with the P1-12 byte-based token estimate.
3. **Frontend Typecheck & Production Build**:
   - `npx --yes pnpm --dir apps/router-desktop run typecheck` -> **Passed**
   - `npx --yes pnpm --dir apps/router-desktop run build` -> **Passed**
4. **Release Binaries & Live Mock Smoke Test**:
   - `.\target\release\model-router-cli.exe` (`6,119,936` bytes, SHA-256 `94CEC533CAD1D302A5D40851008B756F0794BE5EB943F0E99D0118996153C10C`)
     - `--version` -> `model-router-cli 0.2.0`
     - `check --config crates/router-core/examples/mock.toml` -> `OK: configuration and required environment variables are valid.`
     - Live `serve` + `mock_upstream.exe` smoke test -> `/health` `ok`, `/v1/responses` (`narrow_task` -> `flash`, `complex_task` -> `flagship`), `/v1/messages` (`narrow_task` -> `flash`) all `200`.
   - `.\target\release\router-desktop.exe` (`16,768,000` bytes, SHA-256 `76495316F1A050AC324DB51B726B8DA534BB114FD37F8057E0F0956D8E74ED70`) via `npx --yes pnpm --dir apps/router-desktop tauri build --no-bundle` -> **Built cleanly**.

## Remaining Manual / Optional Items

1. **NSIS / MSI Installer Bundle** (optional; portable `router-desktop.exe` already runs standalone): install NSIS or run `npx --yes pnpm --dir apps/router-desktop tauri build` with GitHub access for `nsis-3.13.zip`.
2. **Manual Desktop GUI Walkthrough (`G01`–`G05`)**: double-click `.\target\release\router-desktop.exe`, test close-to-tray & tray quit, toggle one-click Offline Mock Demo Mode, and verify live traffic table + Credential Manager secret masking in UI.
3. **Live Client Integration**: per `COMPATIBILITY.md` once the user authorizes client profile tests.
4. **Paired eval runner hardening** (from the 2026-11-28 runs): score only the keys each case asks for (or state "exactly these keys" in the prompt), and repeat a failing `critical_hard` case before recording it as a new critical failure. The full results are in `eval/RESULTS-2026-11-28.md`; raw JSONL and gateway logs are under `target/eval-20261128/`.

## 客户端默认路由组选择（2026-11-29）

- **本阶段核心功能完成（代码 + 离线临时目录验证）**：可导入客户端卡片现在可选 `auto` 或已启用的 `route/<id>`。`connect_client` 后端拒绝不存在/停用的组及无客户端协议兼容成员的组，并返回中文原因；Codex 必须有 Responses 成员。Claude Code 在仅有启用路由组（无双层 Tier）的情况下也可开启接入。
- Claude Code 写入 `ANTHROPIC_MODEL` / `ANTHROPIC_DEFAULT_SONNET_MODEL`；Codex 写入 `model`；Antigravity 写入 `models.defaultModelId`；OpenCode 注册启用组并设置 `model-router/route/<id>`；Claude Desktop 3P 将选择组置顶并列出启用组。检测返回当前模型别名；五种写入路径的无备份断开能清理网关键。
- 二次切换使用现有接入元数据复用初次备份；临时 home 回归覆盖 auto→route/team→route/second 后原始配置仍完整可恢复。Claude Desktop 3P 的重复 apply 同样保留最初的原索引，并断开时清理专属 profile。
- **验证**：route 定向测试 9/9 通过；全工作区 `cargo fmt --all -- --check`、`cargo clippy --workspace --locked --all-targets -- -D warnings`、`cargo test --workspace --locked --all-targets`（CLI 2、Core 45 及集成套件、Desktop 71 均通过）、前端 `typecheck` / `build`、`cargo build --workspace --locked --release` 均通过。该证据均为离线单元/集成测试和构建，不代表真实客户端原生接入验收。
- **安全边界**：测试命令使用新建临时 `MODEL_ROUTER_HOME` 与 `MODEL_ROUTER_DATA_DIR`；测试未把真实客户端配置目录设为 home，未执行真实接入/断开。没有本轮开始前的真实配置快照，因此不声称已完成真实配置前后哈希比对；未读取或写入真实客户端配置。Vite 预览进程正常启动，但 Browser pane 请求持续 `ERR_CONNECTION_REFUSED`，故未取得浏览器界面实测证据；未运行桌面 GUI、未访问真实上游、未提交或推送。
- **延期**：原生桌面/真实客户端接入验收及真实配置前后比对、真实上游验收、安装包/发布；本轮没有扩展其它功能。

## 第 3 轮补齐：运行时 LLM 语义分类器（2026-11-29）

- **本阶段核心功能完成（离线 / loopback mock 边界）**：复用已有 Rust 分类器，不重写后端。前端补齐 snake_case 分类器类型与配置面板（文本模型、触发时机、失败策略、超时、字符上限、职责/规则名开关），默认关闭；关闭清空为 `classifier: null`，避免空/旧模型引用阻断保存。开启时醒目提示额外调用的延迟、费用、失败不重试，以及最新用户文本将发给分类器供应商（即使最终任务去另一供应商）。成员职责和 AI 草案说明随当前组配置更新；普通预演仍完全离线，区域及结果卡片均明确未调用分类器；流量表格/详情标识 LLM 分类器与 `:fallback`。
- **三处修复**：分类失败先回退确定性规则，仍未命中严格遵循 `on_no_match`（Reject 不得强行调默认成员）；供应商/模型删除与改名检查包含分类器引用（含 disabled 配置）；客户端开关阻断原因显示 `modelCompatibilityError`，不再误提示可接入。
- **直接测试证据**：`crates/router-core/tests/runtime_classifier.rs` 使用独立 loopback mock，覆盖校验边界/未配置与非文本模型/三种本机自循环地址、规则命中零分类调用、before/after 顺序、Responses/Messages 分类器及三入站、Unicode 截断与发送白名单/职责开关/Responses `store:false`/Messages 字段隔离、单层 JSON 围栏、组外/编造成员/非 JSON/围栏外文本/超时/429/500 等失败均仅调用一次、Reject 与规则/默认/无命中拒绝、能力/上下文/协议严格或显式备选、真实 response/tool 绑定零分类调用、离线 preview 零上游调用、遥测/DEBUG 日志无提示词或分类器原文、旧 auto/fast/strong。另有 `classifier_failure_cannot_bypass_no_match_rejection` 单测锁定拒绝语义；均通过。
- **全量门禁全部通过**：`cargo fmt --all -- --check`；`cargo clippy --workspace --locked --all-targets -- -D warnings`；`cargo test --workspace --locked --all-targets`（另用全新临时 `MODEL_ROUTER_HOME` / `MODEL_ROUTER_DATA_DIR` 重跑通过）；`cargo run -p router-core --example offline_eval --locked`（46/46，critical_missed=0）；`npx --yes pnpm --dir apps/router-desktop run typecheck`；`npx --yes pnpm --dir apps/router-desktop run build`；`cargo build --workspace --locked --release`。`target/release/router-desktop.exe`（21,211,648 bytes）与 `target/release/model-router-cli.exe`（9,030,144 bytes）已更新。
- **浏览器组件证据及限制**：通过 `apps/router-desktop/tests/classifier-acceptance.html` 加载实际页面组件，验证默认关闭、必填模型与数值校验、配置保存回调、关闭后 null、职责/AI 提示、预演双提示、监控三种识别条件与详情回退、分类器独占模型/供应商引用的删除/改名拦截、客户端协议阻断提示；禁用原生/网络动作计数为 0。面板在 375px 与深色模式下检查无字段溢出。预览启动配置显式绑定 127.0.0.1，解决首次 localhost 连接拒绝；普通 Vite 根页缺少 Tauri IPC 的错误不计为原生证据，隔离 fixture 无失败请求。fixture 预演/遥测是合成数据，不代表原生 IPC 或真实选路；实际分类和转发证据来自 Rust HTTP mock。
- **边界 / 延期**：未调用真实付费上游，未读取或修改真实客户端配置，未启动原生桌面 GUI，未 commit / push。未增加可选的「含 LLM 分类器实测预演」按钮；真实上游/真机 GUI 与客户端接入验收、安装发布和其它扩展仍未做；不以 mock 或构建通过替代这些证据。
