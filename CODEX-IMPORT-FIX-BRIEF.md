# 交给执行 Agent 的修复提示词：Codex 一键接入不生效

> 用法：把本文件整份发给执行 Agent（或让它先读本文件），它应当按"任务"一节直接改代码。
> 本文件里的结论都已在真机 Codex `0.171.0-alpha.13.2` 上实测过（方法见"证据"一节），不是推测。
> 你可以先读"结论速览"再决定是否放行。

---

## 一、现象与结论速览

现象：桌面端一键接入 Codex CLI / Codex Windows 桌面版后，客户端页显示"已接入 · auto"，指向
`http://127.0.0.1:8787/v1`；但打开 Codex 后模型选择器为空（提示组织未配置模型），发消息直接报错。

根因（两条，缺一不可）：

1. **Codex 的模型列表不来自 `GET /v1/models`。** 桌面版的模型选择器走 app-server 的
   `model/list`，数据源是"模型目录（model catalog）"：根键 `model_catalog_json`（本地文件）或
   provider 表里的 `model_catalog_url`（HTTP）。本项目 `client_codex.rs::render()` 两者都没写，
   所以选择器为空——与网关本身是否正常无关。
2. **网关会 400 掉 Codex 默认发送的非 `function` 工具。** `parse_responses_signals` 对任何
   `tools[].type != "function"` 直接返回 400 `capability_filter`。实测 Codex 默认会发
   `web_search`、`namespace`（multi_agent），开启 apply_patch 时还会发 `custom`、
   `tool_search`。所以即便模型列表修好，第一条消息也会被网关拒绝。

修复后目标：接入 → 重启 Codex → 选择器里能看到 `auto` / `fast` / `strong` / `route/<组id>` →
发一条消息能正常返回。

---

## 二、实测证据（照抄即可，不必重新验证）

全部在 `codex.exe`（`C:\Users\常清\AppData\Local\OpenAI\Codex\bin\05cc0fd428644ef6\codex.exe`，
版本 `codex_cli_rs/0.171.0-alpha.13.2`）上完成，使用临时 `CODEX_HOME`，未改动真实配置。

### 2.1 模型目录的三种写法

| 写法 | 是否生效 | 说明 |
|---|---|---|
| 根键 `model_catalog_json = "cat.json"` | 生效 | 路径相对 `CODEX_HOME`；**文件必须存在**，缺失时 Codex 启动直接失败（`os error 2`） |
| provider 表内 `model_catalog_url = "http://..."` | 生效 | 实测请求带 `Authorization: Bearer <experimental_bearer_token>`，并追加 `?client_version=0.171.0`；`debug models`、`app-server model/list`、`exec` 三条路径都认 |
| 根键 `model_catalog_url = "http://..."` | **被忽略** | app-server 启动时告警：`` `model_catalog_url` is ignored `` |

优先级：根 `model_catalog_json` > provider `model_catalog_url`。
→ **本项目应选 provider 级 `model_catalog_url`**：只需在 `render()` 里多写一个字段，
不需要给 `apply()/rollback()` 增加"附带文件"的事务逻辑，断开时整张 provider 表被移除即自动清理。

实测目录拉取请求（网关侧日志应为）：

```
GET /v1/models?format=codex&client_version=0.171.0
Authorization: Bearer <网关令牌>
user-agent: codex_cli_rs/0.171.0-alpha.13.2 (...)
```

（Codex 会把 `client_version` 追加到已有 query 之后；网关现有 `requested_models_format()`
按 `&` 切分、取 `format`，可以直接复用。）

### 2.2 目录条目字段（逐字段二分实测）

必需（缺一个就启动失败，报错点名该字段）：

```
slug, display_name, base_instructions（或 model_messages.instructions_template，可为 ""）,
supported_reasoning_levels, shell_type, visibility, supported_in_api,
priority, support_verbosity, truncation_policy, experimental_supported_tools
```

可省略（有默认值）：`description, default_reasoning_level, default_verbosity,
apply_patch_tool_type, input_modalities, context_window, effective_context_window_percent,
auto_compact_token_limit, service_tiers, supports_search_tool, supports_parallel_tool_calls,
supports_reasoning_summaries, multi_agent_version`。

枚举取值（实测被接受的）：

- `shell_type`: `default | local | shell_command | unified_exec | disabled`
- `visibility`: `list | hide | none`
- `truncation_policy.mode`: `bytes | tokens`
- `supported_reasoning_levels[].effort`: 自由字符串（`none/low/medium/high/xhigh/max/ultra` 都通过）

`base_instructions: ""` 被接受——**用它，不要复制 OpenAI 的长系统提示**。

### 2.3 目录字段如何影响 Codex 实际发送的工具

实测抓包（同一 prompt，只改目录字段/根键）：

- 不配目录（内置 OpenAI 目录）+ 指向本网关：`model/list` 返回空列表，选择器为空 —— 这就是用户看到的现象。
- 最小目录条目：`tools` = 8 个 `function` + 1 个 `namespace`(multi_agent_v1) + 1 个 `web_search`。
- 条目加 `apply_patch_tool_type: "freeform"` → 多出 `custom`(apply_patch)。
- 根键 `web_search = "disabled"` → `web_search` 消失。
- 再加 `[agents] enabled = false` → `namespace` 消失，`tools` 只剩 7 个 `function`。
- `shell_type = "disabled"` → `exec_command`/`write_stdin` 消失（不建议，会失去执行能力）。

→ 用"最小目录 + `web_search = "disabled"` + `[agents] enabled = false`"就能把 Codex 的请求
收敛成网关已经支持的工具集；但**网关仍要放宽**（见 3.3），否则用户自己改配置就会再撞 400。

### 2.4 其它已确认的协议事实

- 请求体固定带：`store:false`、`include:["reasoning.encrypted_content"]`、
  `reasoning:{"summary":"auto"}`、`prompt_cache_key`、`client_metadata`、`tool_choice`、
  `parallel_tool_calls`。网关的转发路径只改两处：替换 `model`，以及在客户端未给
  `max_output_tokens` 时补一个默认值（`responses.rs:117-121`）；其余字段原样透传，所以上述字段不受影响。
- 第二轮（工具回传）历史条目形如
  `{"type":"function_call","status":"completed","id":..,"name":..,"arguments":"{}","call_id":..}` 与
  `{"type":"function_call_output","id":..,"call_id":..,"output":"..."}` —— 网关现有
  `function_call` / `function_call_output` 分支已覆盖。
- 流式回复必须包含 `response.created` … `response.output_item.*` … `response.completed`；
  用最小 mock 已验证 `codex exec` 能完整跑完一轮（文本）和一轮（function_call → 回传 → 文本）。

---

## 三、要改的代码（按顺序）

### 3.1 `crates/router-core/src/api/mod.rs`：新增 Codex 目录端点

在 `build_router()`（约 94–115 行）保持不变的前提下，复用已有 `/v1/models`，在
`handle_models`（163–200 行）里加一个分支，与 `antigravity` 分支（192–194 行）并列：

```rust
if requested_models_format(&uri).as_deref() == Some("codex") {
    return Ok(Json(codex_models(&state.config)));
}
```

放在 `authenticate_request(...)` 之后（目录拉取本来就带 Bearer 令牌，实测如此），
不要额外放宽鉴权。

新增 `fn codex_models(config: &Config) -> serde_json::Value`，形状为 `{"models":[ ... ]}`：

- 对 `config.available_aliases()`（`config.rs:827`）的每个别名输出一条；
- 对 `config.route_groups` 中 `enabled` 的每组输出一条，`slug` 用
  `RouteGroup::external_model()`（`config/route_groups.rs:143`，即 `route/<id>`），
  `display_name` 用组名；
- `context_window` 取该别名/该组"实际可服务成员"的最小值（别名按
  `effective_basic_tier_models()` 过滤 `capabilities.text` 且 provider 存在，可参考
  `antigravity_models()` 204–257 行的写法），取不到时给 `128000`；
- 其余字段按下表固定：

```json
{
  "slug": "auto",
  "display_name": "auto",
  "description": "Model Router 自动路由",
  "base_instructions": "",
  "supported_reasoning_levels": [{"effort": "low", "description": ""},
                                 {"effort": "medium", "description": ""},
                                 {"effort": "high", "description": ""}],
  "shell_type": "unified_exec",
  "visibility": "list",
  "supported_in_api": true,
  "priority": 1,
  "support_verbosity": false,
  "truncation_policy": {"mode": "tokens", "limit": 10000},
  "experimental_supported_tools": [],
  "input_modalities": ["text", "image"],
  "context_window": 128000,
  "effective_context_window_percent": 95
}
```

要点：`priority` 从 1 递增；**不要**输出 `apply_patch_tool_type`、`supports_search_tool`、
`multi_agent_version`（会把工具集扩大）；`base_instructions` 必须是字符串（`""` 合法）。
`input_modalities` 若该别名/组的成员不全支持图片，就写 `["text"]`。

为这个函数写单测：断言 `models` 条数 = 别名数 + 启用的路由组数，`slug` 集合正确，
且每条都含 2.2 列出的全部必需字段。

### 3.2 `apps/router-desktop/src-tauri/src/client_codex.rs`：写入目录地址

`render()`（57–150 行）的 provider 字段数组（104–108 行）现在是 3 项，改成 4 项：

```rust
let catalog_url = format!("{}/models?format=codex", ep.base_v1());
let fields: [(&str, &str); 4] = [
    ("name", "Model Router"),
    ("base_url", &ep.base_v1()),
    ("wire_api", "responses"),
    ("model_catalog_url", &catalog_url),
];
```

`ep.base_v1()` 是 `http://<addr>/v1`，拼出来即 `http://<addr>/v1/models?format=codex`，
与 2.1 实测的请求一致（`?client_version=` 由 Codex 追加）。

同步修改：

- 单测 `fresh_home_renders_expected_toml`（195–205 行）里 `assert_eq!(changes.len(), 6, ...)`
  改为 `7`，并断言 `p["model_catalog_url"].as_str() == Some("http://127.0.0.1:8787/v1/models?format=codex")`。
- `strip()`（153–175 行）**不用改**：`model_catalog_url` 在 provider 表内，整表移除即可。
- `status_from_raw()`（31–55 行）可选增强：把 `model_catalog_url` 缺失视为"未完全接入"，
  用于提示旧版本导入的配置需要重新接入（非必需，做了更好）。

### 3.3 `crates/router-core/src/api/responses.rs`：放宽工具类型

`parse_responses_signals` 的工具循环（456–473 行）当前逻辑是"非 `function` 一律 400"。改为：

- `function` → `capabilities.function_tools = true;`（保持现状）
- `custom`（Codex 的 freeform apply_patch）、`namespace`（multi_agent 嵌套工具）、
  `tool_search` → 同样置 `function_tools = true`，**原样转发**给上游；
- `web_search`、`image_generation`、`file_search`、`code_interpreter` 等"上游托管工具" →
  **从转发给上游的 body 里移除该条**（见下），并 `tracing::debug!` 记录一次；
- 其它未知类型 → 仍返回 400 `capability_filter`，错误消息保留现有措辞。

实现位置注意：这个函数拿到的是 `&serde_json::Map<String, Value>`（不可变），而"移除托管工具"要改 body。
推荐做法：在 `handle_responses` 里，`parse_responses_signals(obj)?` 之前（约 132 行处）对
`obj` 做一次 `strip_hosted_tools(obj)`：

```rust
fn strip_hosted_tools(obj: &mut serde_json::Map<String, Value>) {
    const HOSTED: [&str; 4] = ["web_search", "image_generation", "file_search", "code_interpreter"];
    if let Some(Value::Array(tools)) = obj.get_mut("tools") {
        let before = tools.len();
        tools.retain(|t| !t.get("type").and_then(Value::as_str)
            .is_some_and(|ty| HOSTED.contains(&ty)));
        // tools 为空时删掉该键，避免上游看到空数组
        if tools.is_empty() { /* 标记后由调用方 remove("tools") */ }
    }
}
```

（函数签名可改为返回 `bool` 表示是否被清空，由调用方 `obj.remove("tools")`。）
`tool_choice` 若指向被移除的工具，一并删掉该键，防止上游 400。

保留现有 `item_reference` 的 409（517–524 行）与 `conversation` 的 409（442–449 行）——
Codex 不发送这两类，出现即说明状态不可移植，报错是对的。

新增单测：

- `tools` 含 `custom` / `namespace` / `tool_search` 时 `handle_responses` 不返回 400
  （用现有 mock 上游模式断言上游收到的 body 里该工具仍在）；
- `tools` 含 `web_search` 时上游 body 里没有该工具，且响应成功；
- `tools` 只剩 `web_search` 时上游 body 无 `tools` 键。

### 3.4 `apps/router-desktop/src-tauri/src/commands/clients.rs`：文案与片段

- Codex 片段（711–721 行）加一行 `model_catalog_url = "<base>/models?format=codex"`，
  让"复制配置"与一键接入保持一致。
- `codex_shared` 说明（710 行附近）补一句：模型列表由网关的
  `/v1/models?format=codex` 提供，Codex 每次启动会带着令牌拉取一次；网关未启动时选择器可能为空。
- `resolve_target_model`（546–590 行）逻辑不变。

### 3.5 测试与文档

- `cargo test -p router-core` 与 `cargo test -p router-desktop`（或对应 crate 名）全绿。
- `COMPATIBILITY.md` 里 Codex CLI / Desktop 的"实机验证"从 `Not Run` 改为记录本次验证结论
  （版本号、`model/list` 返回条目、一轮 exec 成功），并注明 `web_search` 由网关剥离。

---

## 四、验收（必须用临时主目录，绝不改真实客户端配置）

```powershell
$env:MODEL_ROUTER_HOME = "$env:TEMP\mr-accept-home"
$env:MODEL_ROUTER_DATA_DIR = "$env:TEMP\mr-accept-data"
New-Item -ItemType Directory -Force $env:MODEL_ROUTER_HOME, $env:MODEL_ROUTER_DATA_DIR | Out-Null
```

1. 启动网关，`GET http://127.0.0.1:8787/v1/models?format=codex`（带 `Authorization: Bearer <令牌>`）
   返回 `{"models":[...]}`，条目含 `auto`（以及 `fast`/`strong`/`route/<id>`，取决于配置）。
2. 在桌面端点"接入 Codex CLI"，检查 `%MODEL_ROUTER_HOME%\.codex\config.toml` 里有
   `model_catalog_url = "http://127.0.0.1:8787/v1/models?format=codex"`。
3. 用**临时 CODEX_HOME** 指向该目录验证（不要动真实 `~/.codex`）：

```powershell
$env:CODEX_HOME = "$env:MODEL_ROUTER_HOME\.codex"
& "$env:LOCALAPPDATA\OpenAI\Codex\bin\<版本目录>\codex.exe" debug models   # 应列出 auto 等条目
& "$env:LOCALAPPDATA\OpenAI\Codex\bin\<版本目录>\codex.exe" app-server     # model/list 应返回非空 data
& "$env:LOCALAPPDATA\OpenAI\Codex\bin\<版本目录>\codex.exe" exec --skip-git-repo-check "你好"
```

4. 点"断开"，确认 `config.toml` 与接入前逐字节一致（有备份时按备份恢复；无备份时 provider 表被移除，
   其它键原样保留）。
5. 关闭开关后 `%MODEL_ROUTER_HOME%\.codex` 下不应残留任何网关生成的文件。

---

## 五、非目标 / 不要做的事

- 不要改 `~/.codex/auth.json`，不要写入或读取用户的官方登录态。
- 不要写根键 `model_catalog_url`（实测被忽略），也不要写根键 `model_catalog_json`
  （需要额外的 sidecar 文件，缺失会让 Codex 启动直接失败，且会覆盖 provider 级配置）。
- 不要为 Claude Code / OpenCode / Antigravity 的接入路径做无关改动。
- 不要改 `apply()` / `rollback()` 的事务结构（本次不需要附带文件）。
- 不要引入新的模型目录缓存文件或后台定时拉取；Codex 每次启动自行拉取。
- 不要用真实用户目录做验收，也不要在验收后残留 `MODEL_ROUTER_HOME` / `CODEX_HOME` 环境变量。
- 不要声称"`/v1/models` 会让 Codex 选择器出现模型"——它不会，选择器只读目录。

---

## 六、风险与已知边界

- 网关未运行时，Codex 拉目录会失败；选择器可能为空或回退到内置目录。属于预期行为，
  在客户端页提示"先启动网关"即可。
- `namespace` / `custom` / `tool_search` 是客户端执行类工具，网关原样转发；若上游
  （某些第三方 Responses 兼容实现）不支持这些工具类型，会由上游返回 400。此时应提示用户
  换用支持 Responses 原生工具的上游，而不是在网关里静默改写工具语义。
- `web_search` 被网关剥离后，模型无法联网搜索；这是当前能力边界，需要在 `COMPATIBILITY.md`
  与客户端页说明里写清楚。
