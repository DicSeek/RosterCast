# 任务：给 Model Router 桌面端建立版本基线，并重写全部面向用户的文案（方案 A）

你要在一个 **Rust + Tauri v2 + React 18 + TypeScript + Tailwind 3** 的 Windows 桌面网关项目里工作。
仓库根目录：`D:\AAA反重力\rust路由程序`。

**本次要做的事，按顺序：**

1. 把 `target/` 下那两套验收脚本收进仓库（它们现在随时会被 `cargo clean` 删掉）。
2. 建立 git 基线（项目当前**不是** git 仓库），把当前状态提交为 `baseline-before-copy`。
3. 先把验收脚本和界面文案解耦（否则改文案会弄红验收）。
4. 重写所有**面向用户的文案**，让它像人话，而不是内部设计文档。

**明确不做：** 不改布局、不改 `className`、不改组件结构、不加 i18n 框架、不改任何业务逻辑、不改 IPC 命令名/字段名、不动路由引擎。

---

## 零、不可违反的红线

1. **绝不读写真实客户端配置。** 不要碰 `%APPDATA%\model-router\`、`~\.claude\`、`~\.codex\`、`~\.antigravity\`、`~\.config\opencode\`、`%LOCALAPPDATA%\Claude-3p\` 下的任何文件。跑 UI 验收只能用 `tools/acceptance/launch-debug.ps1` / `launch-release.ps1` 自带的临时目录（它会快照真实配置并在结束时校验未变更）。如果 `real-config-comparison-*.json` / `real-comparison.json` 里 `unchanged` 不是 `true`，立刻停止并报告。
2. **不要改这些文件里的中文**（它们是功能数据或非用户文案）：
   - `crates/router-core/src/routing/difficulty.rs`（难度判断关键词表）
   - `apps/router-desktop/src-tauri/src/commands/ai.rs` 里的 `build_prompt()`（436–465 行）及其 prompt 模板，以及第 91 行的 `instruction` 常量（「你是路由规则编排助手……」）——这两处都是发给 LLM 的指令，改它会改变模型行为，**不是**界面文案
   - `apps/router-desktop/src-tauri/src/mock_server.rs`
   - 任何 `#[cfg(test)]` 里的 fixture 数据
   - `ClientImportOutcome.changes` 里的中文字符串（前端从未渲染，属于死文案，改了没有任何用户可见效果）
   - `apps/router-desktop/src-tauri/src/commands/clients.rs` 第 676 行的 `token_placeholder`（`<网关令牌：环境变量 …>`）——它会被写进生成的客户端配置文件
3. **不要改这些英文字面量**（代码按它们匹配）：`server.token_env`、`auto` / `fast` / `strong`、`route/` 前缀、`state_affinity`（`TrafficPage.tsx:67` 和 `:278` 拿它做相等比较，只允许改**显示出来的**「状态绑定」这个词）、`TrafficPage.tsx:20` 的正则 `/^group:[^:]+:llm(?::fallback)?$/`（匹配的是 `reason_code` 的值，不是 `matched_rule`）、`"llm_classifier"` 这个字符串。
4. **每个 commit 必须自身是绿的。** 改一条被 Rust 断言锁定的文案，必须在**同一个 commit** 里改掉对应断言。不允许出现「先改文案，下个 commit 再修测试」。
5. 前端改完必须重新 `build` 再跑 cargo ——桌面 crate 在**编译期**用 `tauri::generate_context!` 把 `dist/` 嵌进二进制，不先构建前端，cargo 会失败或嵌到旧资源。

---

## 一、阶段 0：建立基线

### 0.1 先把验收脚本纳入版本控制

两套外部验收脚本现在放在 `target/` 下，而 `/target/` 被 `.gitignore` 忽略，`cargo clean` 就会丢。先把它们复制进仓库（两个启动脚本都用 `$PSScriptRoot\..\..` 求仓库根目录，`tools/acceptance/` 的深度与 `target/ai-gui-acceptance/` 相同，路径逻辑不用改）：

```powershell
New-Item -ItemType Directory -Force tools\acceptance | Out-Null
Copy-Item target\ai-gui-acceptance\*.mjs, target\ai-gui-acceptance\*.ps1 tools\acceptance\
Copy-Item target\route-fixes-acceptance\*.mjs, target\route-fixes-acceptance\*.ps1 tools\acceptance\
```

复制后 ai-gui 的 `launch.ps1` 要和 route-fixes 的 `launch-release.ps1` 区分开，改名：

```powershell
Rename-Item tools\acceptance\launch.ps1 launch-debug.ps1
```

`drive.mjs` 是手工调试小工具，一起复制，不必改名。

**两个脚本都会把运行证据写到自己所在的目录**（`session-*.json`、`real-config-*.json`、`real-comparison.json`、`acceptance.json`、`failure.json`、`*.png`）。这些是每次跑都会变的产物，不能进仓库，否则每跑一次验收就脏一次工作区。先在 `tools/acceptance/` 下建一个 `.gitignore`：

```
session*.json
real-config-*.json
real-before.json
real-after.json
real-comparison.json
acceptance.json
failure.json
*.png
*.sha256
```

`drive.mjs` 是手工调试用的小工具（`node drive.mjs text|eval|screenshot`），从环境变量 `MR_GUI_CDP_PORT` 取端口、默认 `19222`，一并改成 `19223`，和下面统一后的端口保持一致。

**注意一个已有的不一致：** `launch-debug.ps1` 的 `-DebugPort` 默认是 `19222`，写出的会话文件是 `session-19222.json`；但 `exercise.mjs` 第 6 行硬编码读 `session-19223.json`。说明之前那轮是用 `-DebugPort 19223` 跑的。统一成 **19223**：把 `launch-debug.ps1` 的默认值改成 19223，`exercise.mjs` 保持读 `session-19223.json`。

### 0.1b 验收怎么跑（先确认能跑通，再改任何东西）

三个进程，按顺序起：

```powershell
# 终端 1：本地 mock 上游（只监听回环，不发真实请求）
cargo run -p router-desktop --example ai_mock_host --locked
# 它会打印 MOCK_URL=http://127.0.0.1:<随机端口>/v1 —— 端口是随机分配的，不是 18787。
# 把这一整行 URL 复制下来，下一步用 -MockUrl 传进去，然后保持这个进程运行。

# 终端 2：构建并启动隔离的原生应用（临时目录，快照真实配置）
npx --yes pnpm@12 --dir apps/router-desktop run build
cargo build -p router-desktop --locked
powershell -ExecutionPolicy Bypass -File tools\acceptance\launch-debug.ps1 -DebugPort 19223 -MockUrl "<上面打印的 MOCK_URL>"
# 它会在 %TEMP% 下新建一次性 data/home 目录，启动 target\debug\router-desktop.exe；
# 这个脚本会一直等到应用退出，所以它占住一个终端是正常的。

# 终端 3：驱动界面
node tools\acceptance\exercise.mjs
```

`-MockUrl` 不能省：`mock.toml` 里写死的 `http://127.0.0.1:18787/v1` 只是示例值，而 `ai_mock_host` 每次启动用随机端口。传错端口不会报错，只会让模型探测一直失败。

release 那轮不需要 mock host：`native-driver.mjs` 只做预演和配置校验，最后断言 `metrics.total_requests === 0`，不会真的发上游请求。所以只要：

```powershell
npx --yes pnpm@12 --dir apps/router-desktop run build
cargo build -p router-desktop --release --locked
powershell -ExecutionPolicy Bypass -File tools\acceptance\launch-release.ps1   # 占住终端，直到应用退出
node tools\acceptance\native-driver.mjs
```

debug 那轮则**必须**有 mock host，因为 `exercise.mjs` 会真的触发一次 AI 草案生成。

每次跑完都要看 `tools\acceptance\` 下新生成的 `real-config-comparison-*.json` / `real-comparison.json`，`unchanged` 必须是 `true`。

### 0.2 初始化仓库

```powershell
git init -b main
git config core.autocrlf false
git config core.quotepath false
```

如果 `git config user.name` / `user.email` 为空（本地没有全局身份），**只在这个仓库里**设置一个占位身份：

```powershell
git config user.name "Model Router Dev"
git config user.email "dev@localhost"
```

### 0.3 提交基线

`.gitignore` 已经覆盖 `/target/`、`node_modules`、`dist`、`config.toml`、`*.exe`，不要动它的已有条目。唯一允许的追加是下面这一行（否则 `eval/__pycache__/` 里的 `.pyc` 会进仓库）：

```powershell
Add-Content .gitignore "`n# Python bytecode`n__pycache__/"
```

提交前检查暂存区里没有密钥或本地配置：

```powershell
git add -A
git status --porcelain
```

`git status` 的输出里**不允许**出现 `config.toml`、`.env`、`*.exe`、`target/`。

预期规模：**约 139 个文件、2.4 MB**。其中会包含几样看着像产物、但其实是源码的东西，**不要删它们**：`apps/router-desktop/target/*.tsx`（几个验收用的 HTML 预览页，Vite 的 dev server 会直接加载）、`apps/router-desktop/tests/classifier-acceptance.tsx`、`apps/router-desktop/src-tauri/gen/schemas/*.json`（Tauri 生成、但被 tauri.conf.json 引用）、`.claude/launch.json`（本地预览配置，无敏感信息）。注意 `apps/router-desktop/target/` 没被 `.gitignore` 里的 `/target/`（带前导斜杠，只匹配仓库根）覆盖，所以这几个文件会正常入库——这是有意的。

确认后：

```powershell
git commit -m "chore: 纳入版本控制，建立改文案前的基线"
git tag baseline-before-copy
```

### 0.4 建立「改动前全绿」的事实

在动任何文案之前，先证明当前所有门禁是通过的。否则后面分不清是谁弄红的。

```powershell
npx --yes pnpm@12 --dir apps/router-desktop install --frozen-lockfile
npx --yes pnpm@12 --dir apps/router-desktop run build
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked --all-targets
cargo run -p router-core --example offline_eval --locked
```

首次编译可能超过 10 分钟，用后台任务跑。**任何一条红了就先停下报告**，不要开始改文案。

---

## 二、阶段 1：把验收脚本和文案解耦（在改文案之前做）

两个 E2E 脚本现在靠**精确中文文本**定位控件：`textContent.trim() === "启动网关"`、`innerText.includes("预演可路由")`、`[aria-label="自然语言规则要求"]`、`input[placeholder="路由组名称"]`、`button[title="删除此供应商"]`。

含中文的行（按 1.3 那条 `rg` 数，它只认汉字，不把全角逗号和 BOM 算进去）：`exercise.mjs` **30 行**、`native-driver.mjs` **26 行**。其中绝大多数是「用中文找元素」或「断言界面上出现某句中文」，而这些控件在前端只有 4 个带 `data-testid`。如果不先解耦，改一个字就会让验收脚本抛 `Button missing/disabled` 并中止整轮验收——不会编译报错，是运行时失败。

两个脚本各有一处**刻意用中文断言**的地方，那是被测行为本身，**必须保留中文**，只在定位方式上换成 testid：
- `exercise.mjs` 断言候选 diff 里出现「当前版本」——这是 `AiDraftPanel.tsx:81` 的标题「当前版本（生成前的表单）」。
- `native-driver.mjs` 断言「关键词不能为空」「未执行删除或修改」——这是校验与拦截的**结论文字**。

处理办法：给承载结论的元素加 testid（`candidate-current-label`、`smart-route-feedback`、`provider-save-feedback`），脚本断言改成「该元素存在且非空」，具体措辞的稳定性由阶段 2 的文案审查负责，脚本不再锁死整句话。

### 1.1 补 `data-testid`

保留现有 4 个不动：`save-route-groups`、`generate-ai-draft`、`ai-candidate`、`accept-ai-draft`。

按下面这张表补齐。动态元素用模板拼接（如 `` data-testid={`member-responsibility-${member.id}`} ``），并**同步改脚本**里的选择器。

| 控件 | 当前定位方式 | 新增 testid |
|---|---|---|
| 启动/停止网关按钮 | `clickText('启动网关')` | `gateway-toggle` |
| 状态栏文字（含「网关运行中」） | `innerText.includes` | `gateway-status-text` |
| 侧栏 6 个导航项 | `clickText('总览仪表盘')` 等 | `nav-dashboard` / `nav-providers` / `nav-traffic` / `nav-clients` / `nav-settings` / `nav-smart-routes` |
| 新建路由组 | `clickText('新建')` | `add-route-group` |
| 路由组名称输入 | `placeholder="路由组名称"` | `route-group-name` |
| 组摘要「N 个成员 · M 条规则」 | `innerText.includes('0 条规则')` | `route-group-summary` |
| 添加规则 | `clickText('添加规则')` | `add-rule` |
| 规则 ID 输入 | `placeholder="规则 ID"` | `rule-id` |
| 规则名称输入 | `placeholder="规则名称"` | `rule-name` |
| 关键词输入 | `placeholder="例如：code review…"` | `rule-keywords` |
| 已移出组成员选项 | `option.textContent.includes('已移出组成员')` | `removed-member-option`（加在 `<option>` 上） |
| 成员职责输入 | `aria-label="职责 X"` | `member-responsibility-${id}` |
| 删除职责按钮 | `title="删除职责 X"` | `delete-responsibility-${id}` |
| 成员勾选框 | `section input[type=checkbox]` 的第 N 个（**按位置取，最脆**） | `member-toggle-${provider}::${id}` |
| 智能路由页反馈区（保存成功/校验错误） | `innerText.includes('已保存并应用')`、`'关键词不能为空'` | `smart-route-feedback` |
| 预演输入框 | `placeholder^="输入一段示例任务"` | `preview-input` |
| 运行预演按钮 | `clickText('运行预演')` | `run-preview` |
| 预演状态（「预演可路由」） | `innerText.includes` | `preview-status` |
| 预演目标成员 | `innerText.includes('目标成员：X')` | `preview-target` |
| AI 需求输入 | `aria-label="自然语言规则要求"` | `ai-instruction` |
| AI 同意勾选 | `aria-label="同意发送所列内容"` | `ai-consent` |
| 编排助手下拉 | `aria-label="编排助手"` | `ai-assistant` |
| 丢弃 AI 草案 | `clickText('丢弃 AI 草案')` | `discard-ai-draft` |
| 候选卡片里的「当前版本」 | `ai-candidate` innerText | `candidate-current-label` |
| 删除供应商按钮 | `title="删除此供应商"` | `delete-provider` |
| 隐藏/移除模型按钮 | `title="隐藏 / 移除此模型"` | `remove-model` |
| 真实模型 ID 输入 | `placeholder="真实模型 ID"` | `model-id` |
| 供应商页保存反馈 | `innerText.includes('未执行删除或修改')` | `provider-save-feedback` |

### 1.2 改脚本

把 `tools/acceptance/*.mjs` 里所有**用来查找应用文案**的中文选择器换成 testid。

规则：**脚本里可以保留中文，但只能是自己填进去的 fixture 值**（例如 `'离线 AI 验收'`、`'由用户在候选表单中编辑的职责'`、`'temporary role'`，随后断言它被原样保存）。**不能再用中文去查找界面元素或断言界面文字。**

脚本里对 `select` 选项、`aria-label`、`title` 的定位都要改。`native-driver.mjs` 里逐字符输入关键词的那段（`for (const c of 'code review，unit test, ')`）保留，它验证的是分隔符解析，不是文案。

「断言界面结论」的地方改成「断言承载结论的元素存在且非空」，具体对应：

| 脚本原写法 | 改成 |
|---|---|
| `innerText.includes('预演可路由')` | `document.querySelector('[data-testid=preview-status]')?.textContent.trim()` 非空 |
| `innerText.includes('目标成员：mock-responses/mock-resp-flash')` | `[data-testid=preview-target].textContent.includes('mock-responses/mock-resp-flash')` |
| `innerText.includes('已保存并应用')` / `'自定义路由组已保存并应用'` | `[data-testid=smart-route-feedback]` 非空 |
| `innerText.includes('关键词不能为空')` | `[data-testid=smart-route-feedback]` 非空（保存被拒时才会出现） |
| `innerText.includes('未执行删除或修改')` | `[data-testid=provider-save-feedback]` 非空 |
| `diff.includes('当前版本')` | `[data-testid=candidate-current-label]` 存在 |
| `document.querySelectorAll('select option:disabled:checked').length===2 && [...].every(o=>o.textContent.includes('已移出组成员'))`（`native-driver.mjs:65`） | 数量仍是 `2`，`every` 那半句改成 `o.dataset.testid==='removed-member-option'`——**保留数量和 `:disabled:checked`**，那是被测行为 |

注意「非空」比「含某个词」弱，所以**每个这类断言都要保证前面刚做过的操作会让该元素只在成功路径出现**——脚本原本就是这个顺序（先点保存，再等反馈出现），不要为了省事把等待条件也改成「非空」，否则会立刻通过、失去等待意义。等待仍用 `waitFor` 轮询「元素出现」，断言再用「非空」。

### 1.3 验证解耦成功（此时文案一个字都没改）

```powershell
# 脚本里不应再有中文「查找器」；剩下的中文应当只是 fixture 值
rg -n "[一-龥]" tools\acceptance\*.mjs
```

改完后，`rg` 应该只剩 **7 行**，全在 `exercise.mjs`，且都是脚本自己写进去的 fixture 值（第 39、46、55、56、68、70、84 行，行号会随改动偏移，按值核对）：

| 值 | 用途 |
|---|---|
| `离线 AI 验收` | 新建路由组时填的组名 |
| `翻译交给 A` | 第一轮 AI 需求 |
| `由用户在候选表单中编辑的职责` | 在候选卡片里改写的职责 |
| `请翻译这段文字` | 预演输入 |
| `把翻译改给 B` | 第二轮 AI 需求（编辑模式） |
| `用户确认的翻译规则` | 采纳后改的规则名 |

（6 个值、7 行：`由用户在候选表单中编辑的职责` 出现两次——第 55 行写入、第 68 行断言它被保存。）

`native-driver.mjs` 必须变成 **0 行**。它剩下的非中文片段——`temporary role`、`remove with member`、`English phrases`、`renamed-test`、以及关键词用例 `'code review，unit test, '`（全角逗号，不在 `[一-龥]` 范围内）——都不含汉字，所以不会被这条 `rg` 匹配到；如果它还出现在输出里，说明有 locator 或断言没换掉。

逐行确认剩下每一条都是「脚本自己填入的值」，不是「用来找元素的字符串」。然后按 0.1b 的命令跑一轮完整原生验收。**这一步必须通过，否则不要进入阶段 2。**

提交：

```powershell
git add -A
git commit -m "test(acceptance): 验收脚本移入仓库并改用 data-testid 定位，与文案解耦"
```

---

## 三、阶段 2：重写前端文案

共 **565 行**含中文的可见代码，分布在 17 个 `.tsx` 文件。按这个顺序做，每页一个 commit：

| 文件 | 含中文的可见行 | 说明 |
|---|---|---|
| `src/components/Layout.tsx` | 19 | 导航、状态栏、侧栏页脚 |
| `src/App.tsx` | 9 | 全局横幅、错误提示 |
| `src/pages/DashboardPage.tsx` | 71 | 总览 |
| `src/pages/ProvidersPage.tsx` | 53 | 供应商与模型 |
| `src/pages/providers/*.tsx` | 74 | ModelTable 31 / BasicRoutePanel 15 / ProviderForm 14 / SecretField 14 |
| `src/pages/ClientsPage.tsx` | 45 | 客户端接入 |
| `src/pages/TrafficPage.tsx` | 54 | 请求记录 |
| `src/pages/SettingsPage.tsx` | 40 | 设置 |
| `src/pages/SmartRoutesPage.tsx` | 92 | 智能路由 |
| `src/pages/smart/*.tsx` | 88 | AiDraftPanel 35 / RuleEditor 28 / ClassifierPanel 25 |
| `src/components/Badges.tsx` / `LocalTokenControl.tsx` | 20 | Badges 5 / LocalTokenControl 15 |

`src/lib/types.ts` 里还有 7 行中文，全部是 `/** */` 注释，不会显示给用户——**不要改**（属于「不确定就不改」的范围，且注释改动会污染 diff）。

### 2.1 写作准则（这是本任务的核心，请严格执行）

**三层结构。** 每块文案拆成：

1. **标题**：这是什么（`模型与供应商`）
2. **一句话**：对我有什么用 / 会怎样（`这里加的模型才能被路由选中`）
3. **细节**：边界条件、例外、实现细节 → 移进折叠区或删掉

现在的文案全部把第 3 层塞在第 2 层的位置上。**默认可见区域内，一段说明不超过两句话。**

**换成用户的语言。** 下表左侧的词，默认可见区域一律不许出现（可以留在折叠的「高级说明」里，且必须跟一句人话解释）：

| 不要写 | 改写成 |
|---|---|
| 磁盘草稿 / 网关当前快照 | 还没生效的修改 / 正在使用的配置 |
| 热重载 | 立即生效 |
| 状态绑定 / 续接请求 | 接着上一轮对话的请求 |
| 备选回退 / 回退链 | 自动换下一个模型 |
| 预检不通过 | 这个模型用不了 |
| 确定性规则 | 普通规则 |
| 入站协议 | 网关接受哪种格式的请求 |
| 上游 / 中转站 | 上游服务（首次出现时保留英文原词并加一句解释） |
| 幂等、结构校验、编排、语义 | 删掉，或换成「保存前会先检查一遍」这类说法 |

**关于 `state_affinity` / `reason_code` / `matched_rule`：** 这三个词不能出现在**说明文字**里。但它们的原始值现在是以等宽字体直接渲染在界面上的（`TrafficPage.tsx:74` 的 `{r.reason_code}`、`SmartRoutesPage.tsx:793` 的 `{preview.reason_code}`、两处的 `matched_rule`）。**不要删这些元素**——删掉就是移除控件、改变布局，超出本任务范围。允许改的只有它们旁边的**标签文字**（例如「原因码」→「判定原因」）。原始代码值原样保留。

**保留技术专有名词。** `OpenAI`、`Anthropic`、`Messages`、`Responses`、`Chat Completions`、`Codex`、`Claude Code`、`API Key`、`base URL`、`auto/fast/strong` 这些用户必须认识，不要翻译、不要改写。

**报错文案三段式**：发生了什么 + 为什么 + 怎么办。
例：`没有找到这个供应商的 API Key。请在供应商设置里填入密钥，或改用环境变量。`

**语气**：第二人称「你」，陈述句，不用「本页」「该功能」「请注意」「说明：」。不用感叹号。

### 2.2 十二条最差文案的改法示例

这些是问题最集中的地方，照着这个方向写：

**1. `App.tsx:330` 全局横幅**
- 前：供应商与模型页编辑磁盘草稿；自定义智能路由、客户端接入与试测只使用网关当前快照。保存草稿不会热重载运行中网关。
- 后：你在「供应商与模型」里的修改还没生效。点「应用到网关」后才会使用新配置；其他页面显示的都是正在运行的配置。

**2. `SmartRoutesPage.tsx:622` 备选回退说明**
- 前：默认关闭。开启后仅在能力/上下文/预算/入站协议预检不通过或连接未建立时按序切同组显式备选；连接回退还受同协议、跨供应商授权与重试次数限制。429/5xx、连接已接受后的流式中断仍不重试；状态绑定绝不切成员。
- 后：默认关闭。开启后，当前模型用不了时会按顺序换组里的下一个模型。已经开始的回答不会中途换；对方明确报错（比如限流或服务异常）时也不会换。

**3. `SmartRoutesPage.tsx:758` 预演说明**
- 前：预演使用当前草稿，不写入磁盘或调用上游，也不模拟状态绑定。真实请求若有状态/未完成工具轮次绑定，会先保持组内原模型（state_affinity），不评估规则；工具报错也不能越过绑定。
- 后：预演只按你现在的设置算一遍，不会保存，也不会真的请求模型。注意：如果某条对话还在继续上一轮，实际请求会留在原来的模型上，结果可能和预演不一样。

**4. `ProvidersPage.tsx:734` 页面开头**
- 前：此页读取并编辑磁盘草稿，不代表网关当前已生效配置。「保存配置」只写入草稿；「应用到网关」通过配置及密钥校验后才热重载，其它页面只使用网关快照。
- 后：这里改的是下次要用的配置，不是正在运行的配置。保存只写到磁盘；点「应用到网关」并通过检查后才会生效。

**5. `ClassifierPanel.tsx:29` 隐私说明**
- 前：请求的最新一轮用户文本（截断至 {value.max_input_chars} 字符）会发送给所选分类器供应商，即使最终任务路由给另一个供应商。不发送系统提示词、历史对话或工具定义；供应商的数据保留政策由其自身决定。
- 后：为了判断该交给哪个模型，系统会把你这轮的问题（最多 {value.max_input_chars} 字）发给「分类器模型」所属的供应商，即使最终回答由别家完成。不会发送系统提示词、历史对话或工具定义。对方如何使用这些数据，取决于该供应商自己的隐私政策。

**6. `DashboardPage.tsx:219` 模式切换副标题**
- 前：控制 auto 请求的默认策略；已绑定上游状态的续接请求仍严格受连续性保护。
- 后：决定 auto 默认把请求交给哪一组模型。继续上一轮对话的请求不受影响，会留在原来的模型上。

**7. `DashboardPage.tsx:264` 模式切换说明**
- 前：仅控制网关内存，不修改客户端配置；已绑定续接始终保留原上游。重启应用后恢复基础 auto。
- 后：只影响网关本身，不会改你的客户端设置。继续上一轮对话的请求仍走原来的模型。重启应用后会回到 auto。

**8. `AiDraftPanel.tsx:67` 发送前告知**
- 前：仅发送：你的描述、所选成员模型的名称与能力信息、当前规则。不发送任何真实对话、系统提示词、预演文本或密钥正文；只附带必要的 JSON 输出结构说明。
- 后：会发送：你写的需求、所选模型的名称和能力、当前规则。不会发送：任何真实对话、系统提示词、预演内容或密钥。

**9. `ProviderForm.tsx:154` User-Agent 帮助**
- 前：说明：部分中转站按客户端 UA 白名单放行（拒绝时返回 403 client_not_allowed）。网关默认不冒充客户端；只有在你知道上游要求哪一个标识时才在这里显式指定。
- 后：一般不用填。只有上游服务要求特定的客户端标识时才需要设置。

**10. `SecretField.tsx:108` 密钥存储说明**
- 前：为防止明文泄露，真实 Key 加密保存在 Windows 凭据管理器中（不写入配置文件）；输入后点上方「保存配置」或「应用到网关」都会自动存入凭据库。
- 后：Key 会加密保存在 Windows 凭据管理器里，不会写进配置文件。填好后点「保存配置」或「应用到网关」即可保存。

**11. `ProvidersPage.tsx:775` 协议勾选行**
- 前：本地网关入站协议（Responses 需 Responses 上游；Messages 可转发至 Responses；请在基础或自定义路由中选用模型）：
- 后：网关接受哪些格式的请求（具体兼容关系放进折叠的「高级说明」）

**12. `ClassifierPanel.tsx:58` 失败策略说明**
- 前：失败回退先尝试确定性规则；仍未命中时遵循组内「无规则命中」策略（使用默认成员或拒绝），不绕过拒绝。
- 后：判断失败时会先按普通规则走；还是没有命中，就按这个组「没命中任何规则」时的设置处理。

### 2.3 导航名称

六个平铺 tab 可以缩短，但必须保持用户能认出来。建议：

`总览仪表盘 → 总览`、`供应商与模型 → 供应商与模型`（保留）、`实时路由监控 → 请求记录`、`客户端接入中心 → 接入客户端`、`规则与系统设置 → 设置`、`自定义智能路由 → 智能路由`。

改名后确认 `tools/acceptance` 里已改用 `nav-*` testid，不受影响。

### 2.4 每页的验证

```powershell
npx --yes pnpm@12 --dir apps/router-desktop run build
```

`tsc --noEmit` 必须 0 错误。然后人工扫一遍该页：**没有布局变化、没有控件消失、没有 `className` 差异**（`git diff` 里 `className` 行数应为 0）。

提交：

```powershell
git add -A
git commit -m "copy(ui): 重写 <页面名> 的界面文案"
```

---

## 四、阶段 3：重写后端面向用户的文案

后端生产代码里有 **317 条**含中文的字符串字面量（24 个文件；不含 `commands/ai/tests.rs`、`commands/availability/tests.rs` 这两个纯测试文件里的 32 条，也不含各文件 `#[cfg(test)]` 里的测试数据）。前端只是把这些字段原样打印出来，改前端碰不到它们。

其中 **67 条**在 `difficulty.rs`（红线，不改）、**10 条**在 `mock_server.rs`（红线，不改），这两个文件之外还有 **240 条**（就是 3.2 那张表加起来的数）。这 240 条里再扣掉 `lib.rs` 的 7 条托盘菜单（见 3.3，要改，但不属于「短报错」）、2 条日志（不改），以及 `ai.rs` 里 `build_prompt()` 的 prompt 模板（红线，不改），实际要重写的约 **225 条**。

口径说明：统计的是 `"…"` 里含汉字、且不在任何 `#[cfg(test)]` 标注的条目（`mod tests`、`#[cfg(test)] fn ...`）里的字符串字面量。注意 `client_import.rs` 里第一个 `#[cfg(test)]` 出现在第 357 行、包的是个测试专用辅助函数，真正的生产代码一直延续到 757 行——所以「切到第一个 `#[cfg(test)]` 为止」这种数法是错的，会漏掉 19 条。`ai/tests.rs`、`availability/tests.rs` 整份都是测试、没有 `#[cfg(test)]` 标记，会被算成「生产」——按文件名排除它们。别用 `rg -c` 直接数，它会把注释和测试 fixture 一起算进来，得出的数字会比这张表大。

按文件做，每个文件一个 commit（文案 + 对应断言一起改）。

### 3.1 长段落（26 条）

| 文件 | 行 | 内容 |
|---|---|---|
| `apps/router-desktop/src-tauri/src/commands/clients.rs` | 707, 709, 710, 746, 759, 786, 827, 846, 847, 856, 857, 871, 873, 874 | 客户端接入的 `notes` / `rollback`，会被写进用户客户端配置的说明 |
| `apps/router-desktop/src-tauri/src/storage.rs` | 262, 267, 337, 348, 357, 362 | 配置/设置损坏与读写失败警告，直接显示在顶部横幅 |
| `apps/router-desktop/src-tauri/src/commands/config.rs` | 88 | 运行时配置无法读取、保存被禁止 |
| `apps/router-desktop/src-tauri/src/commands/ai.rs` | 359 | AI 草案丢弃了成员的提示 |
| `apps/router-desktop/src-tauri/src/commands/availability.rs` | 63 | 模型测试失败时的地址说明 |
| `crates/router-core/src/config.rs` | 687 | 基础路由为空时的警告 |
| `crates/router-core/src/api/common.rs` | 69 | 全局 auto 目标被删除 |
| `crates/router-core/src/routing/selector.rs` | 77 | 基础路由未配置时的路由错误 |

注意 `clients.rs` 里的文案是 `format!` 拼出来的，有 `{via_toggle}`、`{codex_shared}` 这类占位。**改写时保留占位符和拼接结构**，只改措辞；`codex_shared`（710 行）被三处复用，改它要一起看 759、827 行。

`clients.rs` 的接入说明还有一个特殊要求：它会被写进用户真实的客户端配置文件。所以措辞要**稳定、可复查**，不要用口语化缩写，不要承诺行为（比如「绝对不会」）。用「接入后会修改 X；关闭开关会恢复 Y」这种可核对的说法。

### 3.2 短报错

按文件的实际条数（统计口径：`#[cfg(test)]` 之前的字符串字面量，含中文）：

| 文件 | 条数 |
|---|---|
| `commands/clients.rs` | 52 |
| `commands/ai.rs` | 41 |
| `client_claude_desktop.rs` | 21 |
| `client_import.rs` | 20 |
| `commands/availability.rs` | 19 |
| `storage.rs` | 17 |
| `upstream/client.rs` | 11 |
| `commands/diagnostics.rs` | 10 |
| `lib.rs`（托盘，见 3.3） | 9 |
| `client_codex.rs` | 7 |
| `keyring_store.rs` | 6 |
| `client_claude.rs` | 5 |
| `client_opencode.rs` | 5 |
| `commands/secrets.rs` | 4 |
| `controller.rs` | 3 |
| `commands/config.rs`、`config.rs`、`routing/selector.rs` | 各 2 |
| `api/common.rs`、`api/messages.rs`、`api/mod.rs`、`client_antigravity.rs` | 各 1 |

这些数字**包含 3.1 的长段落**，所以「26 条长段落 + 短报错」不是两组独立数字，不要拿它去核对。`difficulty.rs` 的 67 条和 `mock_server.rs` 的 10 条在红线里排除；`ai/tests.rs`（23 条）和 `availability/tests.rs`（9 条）是纯测试文件，整份都不在此列。

统一改成三段式：`发生了什么 + 为什么 + 怎么办`。例：

- 前：`未找到对应的 API 密钥，请检查密钥名或所选凭据来源`
- 后：`没有找到这个密钥。请确认密钥名称正确，或改用环境变量提供。`

- 前：`供应商地址无效：请填写 HTTPS 协议下的完整 /v1 路径（HTTP 仅允许本机回环地址）。地址中不能包含凭据、查询参数或片段。`
- 后：`这个地址不能用。请填写完整的 https://…/v1 地址（http:// 只允许 127.0.0.1 这类本机地址），地址里不要带密钥或查询参数。`

### 3.3 托盘菜单（`lib.rs` 226–266）

`打开主窗口` / `启动 / 停止网关` / `模式：自动路由 (auto)` / `模式：临时强制 Flash` / `模式：临时强制旗舰` / `退出程序` / tooltip。
这些是原生菜单项，不经过 React，**没有任何测试断言**，可以自由改写（例如「临时强制 Flash」→「临时都用 Flash」）。

### 3.4 被断言锁定的中文文案：改文案必须同时改断言

下面这张表就是**全部**。凡是出现在左列的文案，改字之后对应断言会在 `cargo test` 里**运行时失败**（不是编译失败），所以必须在同一个 commit 里一起改；改断言时保持断言的本意（「用户能看到这句提示」），不要为了让测试变绿而把断言删掉。

**24 条生产文案，每一条都有断言盯着：**

| 生产文案（文件:行） | 锁它的断言 |
|---|---|
| `crates/router-core/src/routing/selector.rs:77`（`基础智能路由未配置候选模型…`） | `crates/router-core/tests/routing_cases.rs:632`（`contains("基础智能路由未配置候选模型")`）、`tests/route_groups_gateway.rs:992`（`contains("基础智能路由")`） |
| `crates/router-core/src/controller.rs:298`（`reload 失败：{e}`） | `crates/router-core/tests/gateway_integration.rs:2011`（`contains("reload 失败")`） |
| `commands/ai.rs:191`（`AI 草案 JSON 解析失败…`） | `commands/ai/tests.rs:95`（`contains("JSON 解析失败")`） |
| `commands/ai.rs:159`（`请求编排助手超时（最多等待 5 分钟…）`） | `commands/ai/tests.rs:98`（`contains("超时")`） |
| `commands/ai.rs:206`（`组 ID 必须为 1-64 个…`） | `commands/ai/tests.rs:143`（`contains("组 ID")`） |
| `commands/ai.rs:345`、`:419`（`AI 草案未通过规则校验：{error}`，同一句出现两次） | `commands/ai/tests.rs:144`（**否定断言**，见下） |
| `commands/ai.rs:359`（`已丢弃 {n} 条引用编造/未选定成员的规则…`） | `commands/ai/tests.rs:88`（`contains("编造")`） |
| `commands/ai.rs:367`（`已丢弃 AI 编造/未选定的默认成员…`） | `commands/ai/tests.rs:241`（`contains("默认成员")`） |
| `commands/ai.rs:389`（`已丢弃 {n} 个编造/未选定的备选成员`） | `commands/ai/tests.rs:449`（`contains("备选成员")`） |
| `commands/ai.rs:411`（`AI 未提供以下成员的职责说明…`） | `commands/ai/tests.rs:279`（**整句 `==` 相等比较**，改一个字都得同步改测试里的 `format!`） |
| `commands/availability.rs:58`（`请先填写模型 ID`） | `commands/availability/tests.rs:219`（`contains("模型 ID")`） |
| `commands/availability.rs:63`（`供应商地址无效：…`） | `commands/availability/tests.rs:224`（`contains("地址无效")`） |
| `commands/availability.rs:100`（`模型测试超时（未自动重试）`，`:112`、`:117` 是同一句） | `commands/availability/tests.rs:205`（`contains("超时")`） |
| `commands/availability.rs:106`（`供应商返回 HTTP {}…`） | `commands/availability/tests.rs:139–145` 的表格 + `:156` 的 `contains(reason)`：`("4xx", false, "HTTP 401")`、`("5xx", false, "HTTP 500")` |
| `commands/availability.rs:118`（`供应商响应不是有效 JSON`） | 同上：`("invalid-json", false, "不是有效 JSON")` |
| `commands/availability.rs:123`（`响应未完成、被截断或没有文本…`） | 同上：`("incomplete", false, "未完成")` |
| `commands/availability.rs:140`（`模型已完整回复 OK`） | 同上：`("ok", true, "完整回复 OK")` |
| `commands/availability.rs:142`（`模型未按要求回复 OK`） | 同上：`("non-ok"/"echo-key", false, "未按要求回复 OK")` |
| `commands/clients.rs:571`（`路由组「{id}」不存在…`） | `commands/clients.rs:924`（`contains("不存在")`） |
| `commands/clients.rs:573`（`路由组「{}」已停用…`） | `commands/clients.rs:929`（`contains("已停用")`） |
| `commands/clients.rs:501`（`演示模式不会写入真实客户端配置…`） | `commands/clients.rs:1082`（`contains("演示模式")`） |
| `commands/clients.rs:676`（`<网关令牌：环境变量 {token_env} 或凭据库>`） | `commands/clients.rs:1008`（`contains("<网关令牌")`）——**建议不改这条**，它会被写进生成的客户端配置文件 |
| `apps/router-desktop/src-tauri/src/client_import.rs:494`（`写入配置失败`） | `client_import.rs:1227`（`contains("写入配置失败")`） |
| `crates/router-core/src/upstream/client.rs:271`（`上游返回了重定向响应…`） | `crates/router-core/src/upstream/client.rs:496`、`:501`（`contains("重定向")`） |

**否定断言：改文案后不会变红，而是静默失效——必须人工确认。**

- `commands/ai/tests.rs:144`：`assert!(!error.contains("AI 草案未通过规则校验"))` ——它证明「组 ID 错误会在草案校验之前就被拦下」。如果你把 `ai.rs:345` 的「AI 草案未通过规则校验」改成别的说法，这条断言永远为真，等于没测。改法：把断言里的字符串同步换成新说法。
- `commands/ai/tests.rs:303`：`assert!(!prompt.contains("保留与描述无关的当前规则"))` ——证明首次生成分支不带编辑模式指令。**它涉及 `build_prompt`（`ai.rs:436–465`），属于红线 2，这条连同它锁的文案都不要动。**

另外这些断言里的中文是**测试 fixture**（模拟上游返回的文本、用户输入、配置里的组名），不是产品文案，不要动：`tests/chat_translate.rs:269/353`、`tests/gateway_integration.rs:822/835/1497/1533`、`tests/route_groups.rs:751`、`client_opencode.rs:296/297`、`api/messages_bridge/stream.rs:578`、`upstream/sse.rs:288`、`commands/ai/tests.rs:67`（`旧描述` 是 fixture 的 description 值）。

改完每个文件后按 2.4 的方式重跑该模块的测试；全量 `cargo test --workspace --locked --all-targets` 在阶段 4 统一跑。

### 3.5 英文校验报错：本任务**不改**，但你必须知道它们存在

`crates/router-core/src/config.rs` 的 `validate_structure()` 里有 **27 条英文校验信息**，`validate_base_url()` 里 **9 条**，`crates/router-core/src/config/route_groups.rs` 里 **29 条**，共 **65 条**（`server.token_env must not be empty`、`too many rules (maximum 64)`、`duplicate rule id`…）。它们会**原样显示在供应商页顶部的红色横幅里**：`validate_config`（`commands/config.rs:64`）把 `validate_structure()` 的错误直接塞进 `ValidationResult.error`，`ProvidersPage.tsx:298` 再直接渲染 `val.error`。

（`config.rs` 另有 3 条英文是文件读写错误——`TOML parse error`、`failed to read config file`、`TOML serialization error`——和 2 条 `required secret …` 走的是网关启动/热重载路径，不经过这个横幅，但同样一并不要动。）

本任务不翻译它们，原因有三：

1. **前端有逻辑依赖其中一条。** `ProvidersPage.tsx:842` 和 `:849` 用 `saveMsg.text.includes("server.token_env")` 判断「是不是缺令牌」，据此显示「自动生成令牌」按钮。翻译这句话会让按钮静默消失。
2. **有测试断言锁着。** 至少这些：`crates/router-core/tests/route_groups.rs:211`（`on_no_match is reject`）、`:455`（`does not contain`）、`:645`/`:853`（`disabled`）、`tests/routing_cases.rs:727`（`references unknown model`）、`:741`（`duplicate model`）、`tests/runtime_classifier.rs:417/428/439/448/458`、`tests/gateway_integration.rs:766`（`server.messages is enabled`）。
3. **它属于独立的一次改动**：要先给 `ValidationResult` 加机器可读的错误码，前端改成按码判断，再把文案翻成中文。混进这次文案重写会让 diff 无法审阅。

**你唯一要做的：** 改 3.1、3.2 附近的中文时，**不要顺手把相邻的英文信息也改了**。如果发现自己在动 `must not be empty` 这类字符串，停下来。

### 3.6 每步验证

```powershell
npx --yes pnpm@12 --dir apps/router-desktop run build   # 只在阶段 2 之后需要；cargo 前必须有一次成功的 build
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked --all-targets
```

提交：

```powershell
git add -A
git commit -m "copy(backend): 重写 <模块> 的面向用户文案并同步断言"
```

---

## 五、阶段 4：收尾验证

全部改完后，完整跑一遍与 CI 一致的门禁（顺序不能变，前端必须先构建）：

```powershell
npx --yes pnpm@12 --dir apps/router-desktop install --frozen-lockfile
npx --yes pnpm@12 --dir apps/router-desktop run build
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked --all-targets
cargo run -p router-core --example offline_eval --locked
```

然后跑两轮原生验收（debug 与 release 各一轮），确认：

- debug 轮：`exercise.mjs` 正常退出，`acceptance.json` 里 `ok: true`，且没有生成 `failure.png`。
- release 轮：`native-driver.mjs` 正常退出，`acceptance.json` 里 `errors` 是空数组、`results` 每一项 `passed: true`（这个脚本不写 `ok` 字段，判断标准是「进程退出码 0 且没有 `failure.json`」）。
- 两轮都要看 `real-config-comparison-*.json` / `real-comparison.json` 里 `unchanged: true`（真实客户端配置未被改动）。

最后自查三条：

```powershell
# 1. 没有任何 className 被改动
git diff baseline-before-copy -- '*.tsx' | rg '^[-+].*className' | head
#    期望：空

# 2. 验收脚本里没有用中文查找元素
rg -n "[一-龥]" tools\acceptance\*.mjs
#    期望：只剩脚本自己填入的 fixture 值

# 3. 逻辑数据没被误改
git diff baseline-before-copy --stat -- crates/router-core/src/routing/difficulty.rs
#    期望：空
```

---

## 六、完成标准

- [ ] 仓库已初始化，`baseline-before-copy` tag 存在
- [ ] `tools/acceptance/` 已入库，脚本只用 testid 定位
- [ ] 前端 565 行可见文案已重写，`className` 零改动
- [ ] 后端 3.1 的长段落 + 各模块短报错已重写，托盘菜单已重写
- [ ] 3.4 表里的断言全部同步，2 条否定断言已人工确认仍有效
- [ ] `tsc` / `fmt` / `clippy -D warnings` / `cargo test` / `offline_eval` 全绿
- [ ] 两轮原生验收通过，真实客户端配置零改动
- [ ] `difficulty.rs`、`build_prompt`、`mock_server.rs`、测试 fixture 未被改动

---

## 七、遇到分歧时怎么办

- **不确定某条文案算不算「面向用户」**：判断它会不会出现在 UI、生成的客户端配置、或原生菜单里。会 → 改；只在测试/日志/mock 里 → 不改。
- **不确定某条英文能不能改**：不改。英文标识符、协议名、环境变量名一律保留。
- **不确定是否该保留原文**：保留，并在提交信息里注明「保留：疑似被代码匹配」。宁可少改，不可改错。
- **任何一步红了且 30 分钟内定位不了**：`git reset --hard` 回上一个 commit，报告是哪条门禁、什么输出。不要带着红色继续往下做。
