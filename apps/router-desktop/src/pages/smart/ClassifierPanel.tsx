import type { ClassifierFallback, ModelConfig, RouteClassifierConfig } from "../../lib/types";

const inputClass = "mac-input";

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
  return <section aria-label="运行时 LLM 语义分类器" className="mac-inset space-y-3 p-4">
    <label className="flex cursor-pointer items-center gap-2.5 text-[14px] font-semibold">
      <input type="checkbox" aria-label="启用运行时 LLM 分类器" checked={enabled}
        onChange={(event) => onChange(event.target.checked ? {
          enabled: true, model: { provider: "", id: "" },
          timeout_ms: 3000, max_input_chars: 2000, on_error: "fallback_to_rules_or_default",
          include_member_responsibilities: true,
        } : null)} />
      远程语义分类器（可选，默认关闭）
    </label>
    <p className="text-xs text-slate-500 dark:text-slate-400">本地规则和分工都无法判定时，才询问一次所选模型；默认关闭，零额外调用费用。</p>
    {enabled && value && <>
      <div role="note" aria-label="分类器隐私与计费提示" className="rounded-xl border border-amber-500/20 bg-amber-500/8 px-3.5 py-2.5 text-xs text-amber-800 dark:text-amber-200">
        <span className="font-medium">费用与隐私：</span>
        仅发送当前这一条用户提问（截断至 {value.max_input_chars} 字符），不含历史消息与密钥；触发时会产生一次额外调用，失败不重试。
        {strictBudget != null && <span className="ml-1">已开启预算上限（${strictBudget}），超预算时自动跳过。</span>}
      </div>
      <div className="grid gap-3 text-xs sm:grid-cols-2">
        <label className="space-y-1 sm:col-span-2"><span className="text-slate-500 dark:text-slate-400">分类模型</span>
          <select aria-label="分类器模型" className={inputClass} value={JSON.stringify(value.model)} onChange={(event) => patch({ model: JSON.parse(event.target.value) })}>
            <option value={JSON.stringify({ provider: "", id: "" })}>请选择一个便宜且快速的模型</option>
            {!textModels.some((model) => model.provider === value.model.provider && model.id === value.model.id) && value.model.id && <option value={JSON.stringify(value.model)}>不可用：{value.model.provider} / {value.model.id}（请重选）</option>}
            {textModels.map((model) => <option key={JSON.stringify([model.provider, model.id])} value={JSON.stringify({ provider: model.provider, id: model.id })}>{model.provider} / {model.id}</option>)}
          </select>
        </label>
        <label className="space-y-1"><span className="text-slate-500 dark:text-slate-400">分类失败时</span>
          <select aria-label="分类器失败策略" className={inputClass} value={value.on_error} onChange={(event) => patch({ on_error: event.target.value as ClassifierFallback })}>
            <option value="fallback_to_rules_or_default">按未命中策略处理</option>
            <option value="reject">直接拒绝请求</option>
          </select>
        </label>
        <label className="space-y-1"><span className="text-slate-500 dark:text-slate-400">超时上限（ms，默认 3000）</span>
          <input aria-label="分类器超时" type="number" min={500} max={15000} step={1} className={inputClass} value={Number.isNaN(value.timeout_ms) ? "" : value.timeout_ms} onChange={(event) => patch({ timeout_ms: event.target.valueAsNumber })} />
        </label>
        <label className="space-y-1"><span className="text-slate-500 dark:text-slate-400">最大发送字数（默认 2000）</span>
          <input aria-label="分类器最大发送字符数" type="number" min={200} max={8000} step={1} className={inputClass} value={Number.isNaN(value.max_input_chars) ? "" : value.max_input_chars} onChange={(event) => patch({ max_input_chars: event.target.valueAsNumber })} />
        </label>
        <label className="flex items-center gap-2 self-end pb-1.5 text-slate-600 dark:text-slate-300"><input aria-label="发送成员职责与规则名" type="checkbox" checked={value.include_member_responsibilities} onChange={(event) => patch({ include_member_responsibilities: event.target.checked })} />附带分工说明供参考</label>
      </div>
    </>}
  </section>;
}
