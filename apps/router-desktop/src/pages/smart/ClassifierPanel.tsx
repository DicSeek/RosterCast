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
          include_member_responsibilities: true, recent_history_turns: 0, max_history_chars: 400,
        } : null)} />
      拿不准时让小模型帮忙分拣（可选，默认关闭）
    </label>
    <p className="text-xs text-stone-500 dark:text-stone-400">本地规则和分工都判不出来时，才花极少费用问一次你选的小模型“这题该交给谁”；默认关闭，完全免费。</p>
    {enabled && value && <>
      <div role="note" aria-label="分类器隐私与计费提示" className="rounded-xl border border-amber-500/20 bg-amber-500/8 px-3.5 py-2.5 text-xs text-amber-800 dark:text-amber-200">
        <span className="font-medium">提醒：</span>
        {(value.recent_history_turns ?? 0) > 0
          ? <>会把你当前这一句话（最多 {value.max_input_chars} 字）及最近 {value.recent_history_turns} 轮用户历史（合计最多 {value.max_history_chars ?? 400} 字）发给选中的小模型，不会发密钥或工具内容；每次帮忙分拣会多算一次小模型费用，失败不重试。</>
          : <>只会把你当前这一句话（最多 {value.max_input_chars} 字）发给选中的小模型，不会发历史对话或密钥；每次帮忙分拣会多算一次小模型费用，失败不重试。</>}
        {strictBudget != null && <span className="ml-1">已设预算上限（${strictBudget}），超预算会自动跳过。</span>}
      </div>
      <div className="grid gap-3 text-xs sm:grid-cols-2">
        <label className="space-y-1 sm:col-span-2"><span className="text-stone-500 dark:text-stone-400">请哪个小模型帮忙分拣</span>
          <select aria-label="分类器模型" className={inputClass} value={JSON.stringify(value.model)} onChange={(event) => patch({ model: JSON.parse(event.target.value) })}>
            <option value={JSON.stringify({ provider: "", id: "" })}>选一个便宜又快的模型（如 Flash / Mini）</option>
            {!textModels.some((model) => model.provider === value.model.provider && model.id === value.model.id) && value.model.id && <option value={JSON.stringify(value.model)}>不可用：{value.model.provider} / {value.model.id}（请重选）</option>}
            {textModels.map((model) => <option key={JSON.stringify([model.provider, model.id])} value={JSON.stringify({ provider: model.provider, id: model.id })}>{model.provider} / {model.id}</option>)}
          </select>
        </label>
        <label className="space-y-1"><span className="text-stone-500 dark:text-stone-400">小模型超时或出错时</span>
          <select aria-label="分类器失败策略" className={inputClass} value={value.on_error} onChange={(event) => patch({ on_error: event.target.value as ClassifierFallback })}>
            <option value="fallback_to_rules_or_default">交给默认兜底模型</option>
            <option value="reject">直接拒绝</option>
          </select>
        </label>
        <label className="space-y-1"><span className="text-stone-500 dark:text-stone-400">最多等几毫秒（默认 3000）</span>
          <input aria-label="分类器超时" type="number" min={500} max={15000} step={1} className={inputClass} value={Number.isNaN(value.timeout_ms) ? "" : value.timeout_ms} onChange={(event) => patch({ timeout_ms: event.target.valueAsNumber })} />
        </label>
        <label className="space-y-1"><span className="text-stone-500 dark:text-stone-400">最多发多少字给它看（默认 2000）</span>
          <input aria-label="分类器最大发送字符数" type="number" min={200} max={8000} step={1} className={inputClass} value={Number.isNaN(value.max_input_chars) ? "" : value.max_input_chars} onChange={(event) => patch({ max_input_chars: event.target.valueAsNumber })} />
        </label>
        <label className="space-y-1"><span className="text-stone-500 dark:text-stone-400">附带最近几轮用户历史（默认 0，不发历史）</span>
          <select aria-label="分类器历史轮数" className={inputClass} value={value.recent_history_turns ?? 0} onChange={(event) => patch({ recent_history_turns: Number(event.target.value) })}>
            <option value={0}>0 轮（仅发当前句，隐私最严）</option>
            <option value={1}>1 轮（适合指代/续写）</option>
            <option value={2}>2 轮（推荐：兼顾话题切换）</option>
            <option value={3}>3 轮</option>
            <option value={4}>4 轮</option>
          </select>
        </label>
        {(value.recent_history_turns ?? 0) > 0 && <label className="space-y-1"><span className="text-stone-500 dark:text-stone-400">历史合计最多字数（默认 400）</span>
          <input aria-label="分类器历史最大字符数" type="number" min={100} max={2000} step={50} className={inputClass} value={Number.isNaN(value.max_history_chars ?? 400) ? "" : (value.max_history_chars ?? 400)} onChange={(event) => patch({ max_history_chars: event.target.valueAsNumber })} />
        </label>}
        <label className="flex items-center gap-2 self-end pb-1.5 text-stone-600 dark:text-stone-300"><input aria-label="发送成员职责与规则名" type="checkbox" checked={value.include_member_responsibilities} onChange={(event) => patch({ include_member_responsibilities: event.target.checked })} />把各模型的分工说明也告诉它</label>
      </div>
    </>}
  </section>;
}
