import type { ClassifierFallback, ModelConfig, RouteClassifierConfig } from "../../lib/types";

const inputClass = "w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 text-xs dark:border-slate-700 dark:bg-slate-950";

export function ClassifierPanel({ value, models, strictBudget, onChange }: {
  strictBudget?: number | null;
  value: RouteClassifierConfig | null | undefined;
  models: ModelConfig[];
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
          enabled: true, model: { provider: "", id: "" },
          timeout_ms: 3000, max_input_chars: 2000, on_error: "fallback_to_rules_or_default",
          include_member_responsibilities: true,
        } : null)} />
      运行时 LLM 语义分类器（可选，默认关闭）
    </label>
    <p className="text-xs text-slate-500">默认本地零费用优先。开启后仅在本地硬规则和本地职责均返回 Undecided（未决）时才询问一次；允许分类器主动弃权，绝不强迫猜测。</p>
    {enabled && value && <>
      <p className="text-xs text-slate-500">严格请求成本上限{strictBudget != null ? `已开启（$${strictBudget}）` : "开启时"}：必须同时容纳分类费用上界与剩余业务费用，否则自动跳过分类器并遵循未命中策略。</p>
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
        <p className="self-center text-slate-500">触发时机：仅本地未决时（固定在硬规则与本地职责之后）。</p>
        <label className="space-y-1">失败策略
          <select aria-label="分类器失败策略" className={inputClass} value={value.on_error} onChange={(event) => patch({ on_error: event.target.value as ClassifierFallback })}>
            <option value="fallback_to_rules_or_default">回退未命中策略（默认成员或拒绝）</option>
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
      <p className="text-xs text-slate-500">主动弃权遵循未命中策略；调用失败按 on_error 回到未命中策略或严格拒绝，不重试，不越组。离线预演不调用分类器；首次验证请只用指定测试文本，不发送真实对话。</p>
      <label className="flex items-center gap-2 text-xs"><input aria-label="发送成员职责与规则名" type="checkbox" checked={value.include_member_responsibilities} onChange={(event) => patch({ include_member_responsibilities: event.target.checked })} />把成员职责与规则名发给分类器（默认开启）</label>
    </>}
  </section>;
}
