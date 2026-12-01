import type { Config, ModelConfig, RouteGroup, RouteRule } from "../../lib/types";

const inputClass = "w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-2 text-xs dark:border-slate-700 dark:bg-slate-950";

export function ruleSummary(rule: RouteRule, index: number): string {
  const conditions = rule.conditions.map((condition) => {
    switch (condition.type) {
      case "keywords": return `关键词：${condition.keywords.join("、")}`;
      case "action_object": return `动作 ${condition.pattern.actions.join("/")} + 交付物 ${condition.pattern.objects.join("/")}（间隔 ≤${condition.pattern.max_gap_chars}，${condition.pattern.allow_object_before_action ? "允许对象在前" : "动作在前"}）`;
      case "difficulty": return `难度：${condition.difficulty === "simple" ? "简单 (simple)" : "复杂 (complex)"}，不是职责`;
      case "has_images": return "含图片";
      case "input_length": return `字符长度 ${condition.min ?? "不限"}–${condition.max ?? "不限"}`;
      case "tool_error": return "工具报错";
      case "structured_output": return "结构化输出";
    }
  });
  return `优先级 ${index + 1} · ${rule.name} [${rule.id}] · ${rule.match_mode === "any" ? "任一" : "全部"}条件：${conditions.join("；")} → ${rule.target.provider}/${rule.target.id}`;
}

export function GroupSummary({ group }: { group: RouteGroup }) {
  const hybrid = group.strategy === "hybrid_v1";
  const rules = hybrid ? group.hard_rules ?? [] : group.rules;
  return <div className="space-y-2 break-words text-xs">
    <p className="font-semibold">策略：{hybrid ? "hybrid_v1 · 按任务分工混合路由" : "legacy · 传统规则"}</p>
    <h5 className="font-semibold">{hybrid ? "用户硬规则" : "有序规则"}</h5>
    {rules.map((rule, index) => <p key={rule.id}>{ruleSummary(rule, index)} · 备选：{rule.fallback_members?.map((m) => `${m.provider}/${m.id}`).join(" → ") || "无"}</p>)}
    {!rules.length && <p>无{hybrid ? "硬" : ""}规则</p>}
    {hybrid && <><h5 className="font-semibold">职责与本地特征（与硬规则分开）</h5>
      {(group.roles ?? []).map((role) => <div key={role.id} className="space-y-1 border-l-2 border-blue-200 pl-2 dark:border-blue-800">
        <p>{role.name} [{role.id}] → {role.target.provider}/{role.target.id}</p><p>说明：{role.description || "无"}</p>
        <p>职责备选：{role.fallback_members?.map((m) => `${m.provider}/${m.id}`).join(" → ") || "无"}</p>
        <pre className="whitespace-pre-wrap break-all font-sans">本地特征：{JSON.stringify(role.evidence, null, 2)}</pre>
        <p>正例：{role.positive_examples?.join("；") || "未填写"}</p><p>反例：{role.negative_examples?.join("；") || "未填写"}</p>
      </div>)}
      {!group.roles?.length && <p>无职责；本地未决时依赖可选远程或未命中策略。</p>}
    </>}
    <h5 className="font-semibold">未命中与故障转移</h5>
    <p>默认成员：{group.default_member.provider}/{group.default_member.id}</p>
    <p>默认备选：{group.default_fallbacks?.map((m) => `${m.provider}/${m.id}`).join(" → ") || "无"} · 组内回退：{group.allow_member_fallback ? "已开启" : "关闭（严格）"}</p>
    <p>未命中策略：{group.on_no_match === "default" ? "使用默认成员" : "拒绝请求"}</p>
    {!hybrid && (group.member_responsibilities ?? []).map((role) => <p key={JSON.stringify(role.member)}>{role.member.provider}/{role.member.id}：{role.responsibility}</p>)}
    <p>远程分类器：{group.classifier ? `${group.classifier.enabled ? "开启" : "关闭"} · ${group.classifier.model.provider}/${group.classifier.model.id} · ${hybrid ? "仅本地未决时" : group.classifier.mode} · 失败=${group.classifier.on_error}` : "关闭"}</p>
  </div>;
}

export function AiDraftPanel({ config, base, candidate, instruction, onInstruction, assistant, onAssistant, busy, waitWarning, consent, onConsent, warnings, onGenerate, onAccept, onDiscard }: {
  config: Config;
  base: RouteGroup;
  candidate: RouteGroup | null;
  instruction: string;
  onInstruction: (value: string) => void;
  assistant: ModelConfig | undefined;
  onAssistant: (value: string) => void;
  busy: boolean;
  waitWarning: boolean;
  consent: boolean;
  onConsent: (value: boolean) => void;
  warnings: string[];
  onGenerate: () => void;
  onAccept: () => void;
  onDiscard: () => void;
}) {
  const memberInfo = base.members.map((member) => {
    const model = config.models.find((m) => m.id === member.id && m.provider === member.provider);
    const provider = config.providers.find((item) => item.name === member.provider);
    return { ...member, protocol: provider?.protocol, capabilities: model?.capabilities, context_window: model?.context_window, max_output_tokens: model?.max_output_tokens };
  });
  const hybrid = base.strategy === "hybrid_v1";
  const content = (group: RouteGroup) => ({ ...(hybrid ? { hard_rules: group.hard_rules ?? [], roles: group.roles ?? [] } : { rules: group.rules }), default_member: group.default_member, default_fallbacks: group.default_fallbacks ?? [], on_no_match: group.on_no_match });
  const currentRules = content(base);
  const classifierBoundary = hybrid && base.classifier ? { enabled: base.classifier.enabled, mode: base.classifier.mode, max_input_chars: base.classifier.max_input_chars, timeout_ms: base.classifier.timeout_ms, on_error: base.classifier.on_error } : null;
  const changed = candidate && JSON.stringify(currentRules) !== JSON.stringify(content(candidate));
  return <section className="space-y-3 rounded-lg border border-blue-200 bg-blue-50/40 p-3 dark:border-blue-900 dark:bg-blue-950/20" aria-label="AI 编排助手">
    <h2 className="text-sm font-semibold">AI 生成 / 修改草案</h2>
    <p className="text-xs text-slate-500">AI 只生成草案，不会保存或应用；下方表单可编辑独立候选并离线预演。{hybrid ? "混合模式分开生成硬规则、职责与有限本地特征、成对正反例及未命中策略；不会自动开启远程或回退。" : "传统模式保留有序规则编辑与分类器触发顺序。"}缺少可靠本地证据时应保留未定，不能把未知解释为简单；样例仅做回归，不改变权重。</p>
    <label className="block space-y-1 text-xs">本次自然语言规则要求（确认采用后原文存入 description）
      <textarea aria-label="自然语言规则要求" value={instruction} onChange={(e) => onInstruction(e.target.value)} rows={3} maxLength={16000} placeholder="例如：翻译交给 A；或修改已有规则：把翻译改给 B" className={inputClass} disabled={busy} />
    </label>
    <label className="block space-y-1 text-xs">编排助手（已配置的文本模型）
      <select aria-label="编排助手" className={inputClass} value={assistant ? JSON.stringify({ provider: assistant.provider, id: assistant.id }) : ""} onChange={(e) => onAssistant(e.target.value)} disabled={busy}>
        <option value="">请选择编排助手</option>
        {config.models.filter((m) => m.capabilities.text).map((m) => <option key={JSON.stringify([m.provider, m.id])} value={JSON.stringify({ provider: m.provider, id: m.id })}>{m.provider} / {m.id}</option>)}
      </select>
    </label>
    <div className="space-y-2 rounded border border-amber-200 bg-amber-50 p-3 text-xs dark:border-amber-900 dark:bg-amber-950/20">
      <p className="font-semibold">以下内容将发送给 {assistant ? `${assistant.provider} / ${assistant.id}` : "＜请选择供应商/模型＞"}</p>
      <p>仅发送：你的描述、所选成员模型的名称与能力信息、{hybrid ? "当前硬规则、职责及本地特征、你主动填写的正反例、未命中策略和分类器边界配置" : "当前规则与未命中策略"}。不发送真实流量对话、系统提示词、预演文本或密钥正文；另附必要的 JSON 输出结构说明。注意：配置时 AI 编排会收到下列正反例，运行时分类器不会收到。</p>
      <details open><summary>你的描述</summary><p className="whitespace-pre-wrap break-words">{instruction || "（尚未输入）"}</p></details>
      <details><summary>成员模型与能力信息（{memberInfo.length} 个）</summary><pre className="overflow-auto whitespace-pre-wrap break-all">{JSON.stringify(memberInfo, null, 2)}</pre></details>
      <details><summary>当前规则（修改依据）</summary><pre className="overflow-auto whitespace-pre-wrap break-all">{JSON.stringify(currentRules, null, 2)}</pre></details>
      {hybrid && <details><summary>策略和分类器边界配置</summary><pre className="overflow-auto whitespace-pre-wrap break-all">{JSON.stringify({ strategy: "hybrid_v1", classifier_boundary: classifierBoundary }, null, 2)}</pre></details>}
      <label className="flex items-center gap-2"><input aria-label="同意发送所列内容" type="checkbox" checked={consent} onChange={(e) => onConsent(e.target.checked)} disabled={busy} />我已核对发送内容，同意发送给所选编排助手</label>
      <p>本地日志/诊断不记录描述或 AI 返回原文；供应商的数据保留政策由其自身决定。超时/失败不会自动重试，手动重试可能再次计费。</p>
    </div>
    <button type="button" data-testid="generate-ai-draft" disabled={busy || !!candidate || !consent || !assistant || !instruction.trim() || base.members.length < 2} onClick={onGenerate} className="rounded bg-blue-600 px-3 py-2 text-xs font-semibold text-white disabled:opacity-50">{busy ? "生成中（最多 5 分钟）..." : "AI 生成草案"}</button>
    {busy && waitWarning && <div role="alert" className="rounded-lg border border-amber-400 bg-amber-50 p-3 text-xs font-semibold text-amber-900 dark:border-amber-700 dark:bg-amber-950/40 dark:text-amber-200">已等待超过 2 分钟，编排助手仍在生成中，将继续等待（最多 5 分钟）...</div>}
    {!!warnings.length && <div role="alert" className="space-y-1 rounded border border-amber-300 p-2 text-xs text-amber-800 dark:text-amber-200">{warnings.map((warning, i) => <p key={i}>{warning}</p>)}</div>}
    {candidate && <div className="space-y-3" data-testid="ai-candidate">
      <h3 className="text-sm font-semibold">待确认 AI 草案 · {changed ? "路由分工发生变化" : "路由分工无变化"}</h3>
      <p className="text-xs">当前配置未被覆盖。下方规则表单正在编辑这个候选草案；优先级为从上到下的数组顺序。</p>
      <div className="grid gap-3 sm:grid-cols-2">
        <div className="rounded border border-slate-200 p-3 dark:border-slate-700"><h4 className="mb-2 text-xs font-semibold">当前版本（生成前的表单）</h4><GroupSummary group={base} /></div>
        <div className="rounded border border-blue-300 p-3 dark:border-blue-800"><h4 className="mb-2 text-xs font-semibold">新草案（含表单修改）</h4><GroupSummary group={candidate} /></div>
      </div>
      <p className="text-xs">description 将替换为：{candidate.description}</p>
      <div className="flex flex-wrap gap-2">
        <button type="button" data-testid="accept-ai-draft" onClick={onAccept} className="rounded bg-blue-600 px-3 py-2 text-xs font-semibold text-white">确认采用草案（尚不保存）</button>
        <button type="button" onClick={onDiscard} className="rounded border border-slate-300 px-3 py-2 text-xs dark:border-slate-600">丢弃 AI 草案</button>
      </div>
    </div>}
  </section>;
}
