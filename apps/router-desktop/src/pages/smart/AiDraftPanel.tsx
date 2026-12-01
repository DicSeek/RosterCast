import type { Config, ModelConfig, RouteGroup, RouteRule } from "../../lib/types";

const inputClass = "mac-input";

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
  const rules = group.hard_rules ?? [];
  return <div className="space-y-2 break-words text-xs">
    <h5 className="font-semibold">用户硬规则</h5>
    {rules.map((rule, index) => <p key={rule.id}>{ruleSummary(rule, index)} · 备选：{rule.fallback_members?.map((m) => `${m.provider}/${m.id}`).join(" → ") || "无"}</p>)}
    {!rules.length && <p>无硬规则</p>}
    <h5 className="font-semibold">职责与本地特征（与硬规则分开）</h5>
    {(group.roles ?? []).map((role) => <div key={role.id} className="space-y-1 border-l-2 border-blue-200 pl-2 dark:border-blue-800">
      <p>{role.name} [{role.id}] → {role.target.provider}/{role.target.id}</p><p>说明：{role.description || "无"}</p>
      <p>职责备选：{role.fallback_members?.map((m) => `${m.provider}/${m.id}`).join(" → ") || "无"}</p>
      <pre className="whitespace-pre-wrap break-all font-sans">本地特征：{JSON.stringify(role.evidence, null, 2)}</pre>
      <p>正例：{role.positive_examples?.join("；") || "未填写"}</p><p>反例：{role.negative_examples?.join("；") || "未填写"}</p>
    </div>)}
    {!group.roles?.length && <p>无职责；本地未决时依赖可选远程或未命中策略。</p>}
    <h5 className="font-semibold">未命中与故障转移</h5>
    <p>默认成员：{group.default_member.provider}/{group.default_member.id}</p>
    <p>默认备选：{group.default_fallbacks?.map((m) => `${m.provider}/${m.id}`).join(" → ") || "无"} · 组内回退：{group.allow_member_fallback ? "已开启" : "关闭（严格）"}</p>
    <p>未命中策略：{group.on_no_match === "default" ? "使用默认成员" : "拒绝请求"}</p>
    <p>远程分类器：{group.classifier ? `${group.classifier.enabled ? "开启" : "关闭"} · ${group.classifier.model.provider}/${group.classifier.model.id} · 仅本地未决时 · 失败=${group.classifier.on_error}` : "关闭"}</p>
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
  const content = (group: RouteGroup) => ({ hard_rules: group.hard_rules ?? [], roles: group.roles ?? [], default_member: group.default_member, default_fallbacks: group.default_fallbacks ?? [], on_no_match: group.on_no_match });
  const currentRules = content(base);
  const classifierBoundary = base.classifier ? { enabled: base.classifier.enabled, max_input_chars: base.classifier.max_input_chars, timeout_ms: base.classifier.timeout_ms, on_error: base.classifier.on_error } : null;
  const changed = candidate && JSON.stringify(currentRules) !== JSON.stringify(content(candidate));
  return <section className="rounded-2xl border border-[#ff7a45]/20 bg-[#fff8f4]/80 p-4 space-y-3.5 dark:border-[#fb923c]/25 dark:bg-[#2c221d]/70" aria-label="AI 编排助手">
    <div>
      <h2 className="text-[14px] font-semibold">一句话让 AI 帮你配好</h2>
      <p className="mt-0.5 text-xs text-stone-500 dark:text-stone-400">用大白话说清楚每个模型擅长干嘛，AI 会帮你生成一套分工方案，你点确认才会生效。</p>
    </div>
    <label className="block space-y-1 text-xs"><span className="text-stone-500 dark:text-stone-400">你想怎么分工？</span>
      <textarea aria-label="自然语言规则要求" value={instruction} onChange={(e) => onInstruction(e.target.value)} rows={3} maxLength={16000} placeholder="例如：写代码和排错交给 A，写文案和翻译交给 B，平时简单问答交给便宜的 C" className={inputClass} disabled={busy} />
    </label>
    <label className="block space-y-1 text-xs"><span className="text-stone-500 dark:text-stone-400">请哪个模型帮你写配置</span>
      <select aria-label="编排助手" className={inputClass} value={assistant ? JSON.stringify({ provider: assistant.provider, id: assistant.id }) : ""} onChange={(e) => onAssistant(e.target.value)} disabled={busy}>
        <option value="">选一个聪明点的模型来帮你配置</option>
        {config.models.filter((m) => m.capabilities.text).map((m) => <option key={JSON.stringify([m.provider, m.id])} value={JSON.stringify({ provider: m.provider, id: m.id })}>{m.provider} / {m.id}</option>)}
      </select>
    </label>
    <div className="space-y-2 rounded-xl border border-amber-500/20 bg-amber-500/8 p-3 text-xs dark:bg-amber-500/10">
      <p className="font-medium text-amber-900 dark:text-amber-200">发送给 {assistant ? `${assistant.provider} / ${assistant.id}` : "所选模型"} 的内容（不含密钥与聊天记录）</p>
      <details><summary className="cursor-pointer text-stone-600 dark:text-stone-300">点此展开查看具体发送的内容（{memberInfo.length} 个模型）</summary>
        <div className="mt-2 space-y-2 text-[11px]">
          <p className="whitespace-pre-wrap break-words">{instruction || "（尚未输入）"}</p>
          <pre className="max-h-40 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-black/[0.04] p-2 dark:bg-black/30">{JSON.stringify({ members: memberInfo, current_rules: currentRules, classifier_boundary: classifierBoundary }, null, 2)}</pre>
        </div>
      </details>
      <label className="flex cursor-pointer items-center gap-2 text-amber-900 dark:text-amber-200"><input aria-label="同意发送所列内容" type="checkbox" checked={consent} onChange={(e) => onConsent(e.target.checked)} disabled={busy} />确认无误，让 AI 帮我生成方案</label>
    </div>
    <button type="button" data-testid="generate-ai-draft" disabled={busy || !!candidate || !consent || !assistant || !instruction.trim() || base.members.length < 2} onClick={onGenerate} className="mac-btn-primary">{busy ? "正在生成方案..." : "生成方案给我看看"}</button>
    {busy && waitWarning && <div role="alert" className="rounded-xl border border-amber-400/40 bg-amber-500/10 p-3 text-xs font-medium text-amber-900 dark:text-amber-200">已等待超过 2 分钟，模型仍在生成中…</div>}
    {!!warnings.length && <div role="alert" className="space-y-1 rounded-xl border border-amber-400/40 p-2.5 text-xs text-amber-800 dark:text-amber-200">{warnings.map((warning, i) => <p key={i}>{warning}</p>)}</div>}
    {candidate && <div className="space-y-3" data-testid="ai-candidate">
      <h3 className="text-sm font-semibold">待确认草案 · {changed ? "分工已更新" : "与当前相同"}</h3>
      <div className="grid gap-3 sm:grid-cols-2">
        <div className="mac-inset p-3"><h4 className="mb-2 text-xs font-semibold">当前版本</h4><GroupSummary group={base} /></div>
        <div className="rounded-xl border border-[#007aff]/30 bg-white/80 p-3 dark:bg-black/20"><h4 className="mb-2 text-xs font-semibold text-[#007aff] dark:text-[#64d2ff]">新草案</h4><GroupSummary group={candidate} /></div>
      </div>
      <div className="flex flex-wrap gap-2">
        <button type="button" data-testid="accept-ai-draft" onClick={onAccept} className="mac-btn-primary">采用此草案</button>
        <button type="button" onClick={onDiscard} className="mac-btn-secondary">放弃草案</button>
      </div>
    </div>}
  </section>;
}
