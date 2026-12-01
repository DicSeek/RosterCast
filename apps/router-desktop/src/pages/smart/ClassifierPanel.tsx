import type { ClassifierFallback, ClassifierMode, ModelConfig, RouteClassifierConfig } from "../../lib/types";

const inputClass = "w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 text-xs dark:border-slate-700 dark:bg-slate-950";

export function ClassifierPanel({ value, models, hasDeterministicRules, hybrid = false, strictBudget, onChange }: {
  hybrid?: boolean;
  strictBudget?: number | null;
  value: RouteClassifierConfig | null | undefined;
  models: ModelConfig[];
  hasDeterministicRules: boolean;
  onChange: (value: RouteClassifierConfig | null) => void;
}) {
  const enabled = value?.enabled ?? false;
  const textModels = models.filter((model) => model.capabilities.text);
  const patch = (next: Partial<RouteClassifierConfig>) => {
    if (value) onChange({ ...value, ...next });
  };
  return <section aria-label="运行时 LLM 语义分类器" className="space-y-3 rounded-lg border border-slate-200 p-3 dark:border-slate-700">
    <label className="flex items-center gap-2 text-sm font-semibold">
      <input type="checkbox" aria-label="启用运行时 LLM 分类器" checked={enabled}
        onChange={(event) => onChange(event.target.checked ? {
          enabled: true, model: { provider: "", id: "" }, mode: "after_rules",
          timeout_ms: 3000, max_input_chars: 2000, on_error: "fallback_to_rules_or_default",
          include_member_responsibilities: true,
        } : null)} />
      运行时 LLM 语义分类器（可选，默认关闭）
    </label>
    <p className="text-xs text-slate-500">关闭会清空分类器配置，解除模型引用。{hybrid ? "只有本地硬规则和本地职责均返回 Undecided（未决）才可能询问；允许分类器主动弃权，绝不强迫猜测。资格/绑定失败或本地已经选定时不会询问。" : "未开启时只运行确定性规则；传统模式保留以下触发顺序。"}</p>
    {hybrid && <p className="text-xs text-slate-500">严格请求成本上限{strictBudget != null ? `已开启（$${strictBudget}）` : "开启时"}：必须同时容纳分类费用上界与剩余业务费用，无法可靠覆盖上界、预算不足或缺定价时自动跳过分类器，遵循未命中策略，不把分类成本藏在上限之外。</p>
    {enabled && value && <>
      <div role="note" aria-label="分类器隐私与计费提示" className="space-y-2 rounded-lg border border-amber-300 bg-amber-50 p-3 text-xs text-amber-900 dark:border-amber-800 dark:bg-amber-950/40 dark:text-amber-200">
        <p className="font-semibold">隐私与额外费用：每次触发分类会额外产生一次上游调用的延迟与费用，失败不重试。</p>
        <p>请求的最新一轮用户文本（截断至 {value.max_input_chars} 字符）会发送给所选分类器供应商，即使最终任务路由给另一个供应商。对话内容只发送最新用户文本，不发送系统消息、历史、工具定义/结果、状态令牌或职责正反例；可按下方开关附职责与规则名配置。供应商的数据保留与使用政策由其自身决定。</p>
      </div>
      <div className="grid gap-3 text-xs sm:grid-cols-2">
        <label className="space-y-1 sm:col-span-2">分类器模型（已配置的文本模型）
          <select aria-label="分类器模型" className={inputClass} value={JSON.stringify(value.model)} onChange={(event) => patch({ model: JSON.parse(event.target.value) })}>
            <option value={JSON.stringify({ provider: "", id: "" })}>请选择分类器模型</option>
            {!textModels.some((model) => model.provider === value.model.provider && model.id === value.model.id) && value.model.id && <option value={JSON.stringify(value.model)}>不可用：{value.model.provider} / {value.model.id}（请重选）</option>}
            {textModels.map((model) => <option key={JSON.stringify([model.provider, model.id])} value={JSON.stringify({ provider: model.provider, id: model.id })}>{model.provider} / {model.id}</option>)}
          </select>
        </label>
        {hybrid ? <p>触发时机：仅本地未决时（hybrid_v1 固定在硬规则与职责之后）。</p> : <label className="space-y-1">触发时机
          <select aria-label="分类器触发时机" className={inputClass} value={value.mode} onChange={(event) => patch({ mode: event.target.value as ClassifierMode })}>
            <option value="after_rules">规则之后触发（推荐）— 先执行本地免费、零延迟的确定性规则，仅在规则未命中时调用 LLM 分类器</option>
            <option value="before_rules">规则之前触发 — 每条未绑定的新请求都会先调用 LLM 分类器，仅在分类器失败或未决定时再回退确定性规则</option>
          </select>
        </label>}
        <label className="space-y-1">失败策略
          <select aria-label="分类器失败策略" className={inputClass} value={value.on_error} onChange={(event) => patch({ on_error: event.target.value as ClassifierFallback })}>
            <option value="fallback_to_rules_or_default">回退确定性规则或无命中策略</option>
            <option value="reject">严格拒绝</option>
          </select>
        </label>
        <label className="space-y-1">超时（500–15000 ms，默认 3000）
          <input aria-label="分类器超时" type="number" min={500} max={15000} step={1} className={inputClass} value={Number.isNaN(value.timeout_ms) ? "" : value.timeout_ms} onChange={(event) => patch({ timeout_ms: event.target.valueAsNumber })} />
        </label>
        <label className="space-y-1">最大发送字符数（200–8000，默认 2000）
          <input aria-label="分类器最大发送字符数" type="number" min={200} max={8000} step={1} className={inputClass} value={Number.isNaN(value.max_input_chars) ? "" : value.max_input_chars} onChange={(event) => patch({ max_input_chars: event.target.valueAsNumber })} />
        </label>
      </div>
      {!hybrid && hasDeterministicRules && value.mode === "before_rules" && (
        <div role="alert" className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-amber-400 bg-amber-50 p-3 text-xs text-amber-950 dark:border-amber-700 dark:bg-amber-950/50 dark:text-amber-100">
          <div className="min-w-0 flex-1">
            <p className="font-semibold">建议将分类器改为规则之后触发</p>
            <p className="mt-1">当前路由组已配置确定性规则。除状态亲和性与预算保护等硬性保护提前处理外，每条未绑定的新请求都会先调用 LLM 分类器，增加额外延迟与费用，并绕过确定性规则优先匹配。改为规则之后触发后，仅在规则未命中时才调用分类器。</p>
          </div>
          <button type="button" aria-label="改为规则之后触发" onClick={() => patch({ mode: "after_rules" })}
            className="shrink-0 rounded-md border border-amber-500 bg-amber-100 px-3 py-1.5 font-semibold text-amber-950 hover:bg-amber-200 dark:border-amber-600 dark:bg-amber-900 dark:text-amber-100 dark:hover:bg-amber-800">
            改为规则之后触发
          </button>
        </div>
      )}
      <p className="text-xs text-slate-500">{hybrid ? "主动弃权遵循未命中策略；调用失败按 on_error 回到未命中策略或严格拒绝，不重试，不越组。" : "失败回退先尝试确定性规则；仍未命中时遵循组内「无规则命中」策略（使用默认成员或拒绝），不绕过拒绝。"}离线预演不调用分类器；首次验证请只用指定测试文本，不发送真实对话。</p>
      <label className="flex items-center gap-2 text-xs"><input aria-label="发送成员职责与规则名" type="checkbox" checked={value.include_member_responsibilities} onChange={(event) => patch({ include_member_responsibilities: event.target.checked })} />把成员职责与规则名发给分类器（默认开启）</label>
    </>}
  </section>;
}
