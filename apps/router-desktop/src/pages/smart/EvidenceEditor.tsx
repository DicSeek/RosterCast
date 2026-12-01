import { useEffect, useRef, useState } from "react";
import { Trash2 } from "lucide-react";
import type { RoleActionObjectPattern } from "../../lib/types";

const inputClass = "w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 text-xs outline-none focus:border-blue-500 dark:border-slate-700 dark:bg-slate-950";

/** Preserve separators while typing; external candidate/group replacement resets text. */
export function StringListInput({ label, value = [], onChange, placeholder }: {
  label: string; value?: string[]; onChange: (items: string[]) => void; placeholder?: string;
}) {
  const signature = JSON.stringify(value);
  const published = useRef(signature);
  const [text, setText] = useState(() => value.join("\n"));
  useEffect(() => {
    if (signature !== published.current) {
      setText(value.join("\n"));
      published.current = signature;
    }
  }, [signature, value]);
  return <label className="block min-w-0 space-y-1 text-xs">
    <span>{label}（每行一项）</span>
    <textarea aria-label={label} rows={2} className={inputClass} value={text} placeholder={placeholder}
      onChange={(e) => {
        setText(e.target.value);
        const items = e.target.value.split(/\r?\n/).map((s) => s.trim()).filter(Boolean);
        published.current = JSON.stringify(items);
        onChange(items);
      }} />
  </label>;
}

export function ActionObjectEditor({ value, onChange, label = "动作与对象" }: {
  value: RoleActionObjectPattern; onChange: (value: RoleActionObjectPattern) => void; label?: string;
}) {
  return <div className="grid min-w-0 gap-2 sm:grid-cols-2" aria-label={label}>
    <StringListInput label={`${label}：动作`} value={value.actions} onChange={(actions) => onChange({ ...value, actions })} placeholder="实现\n编写" />
    <StringListInput label={`${label}：对象`} value={value.objects} onChange={(objects) => onChange({ ...value, objects })} placeholder="迁移脚本\n爬虫" />
    <label className="space-y-1 text-xs">最大间隔（0–64 字符）
      <input aria-label={`${label}：最大间隔`} type="number" min={0} max={64} step={1} className={inputClass}
        value={Number.isNaN(value.max_gap_chars) ? "" : value.max_gap_chars}
        onChange={(e) => onChange({ ...value, max_gap_chars: e.target.valueAsNumber })} />
    </label>
    <label className="flex items-center gap-2 text-xs"><input type="checkbox" checked={value.allow_object_before_action}
      onChange={(e) => onChange({ ...value, allow_object_before_action: e.target.checked })} />允许对象在动作之前</label>
  </div>;
}

export const blankPattern = (): RoleActionObjectPattern => ({ actions: [], objects: [], max_gap_chars: 16, allow_object_before_action: false });

export function PatternListEditor({ value, onChange }: { value: RoleActionObjectPattern[]; onChange: (value: RoleActionObjectPattern[]) => void }) {
  return <div className="space-y-2">
    {value.map((pattern, i) => <div key={i} className="space-y-2 rounded-lg border border-slate-200 p-2 dark:border-slate-700">
      <div className="flex items-center justify-between text-xs"><span>动作与交付物组合 {i + 1}</span><button type="button" title="删除动作对象组合" onClick={() => onChange(value.filter((_, j) => j !== i))}><Trash2 className="h-3.5 w-3.5 text-rose-600" /></button></div>
      <ActionObjectEditor value={pattern} label={`组合 ${i + 1}`} onChange={(next) => onChange(value.map((p, j) => j === i ? next : p))} />
    </div>)}
    <button type="button" disabled={value.length >= 64} className="text-xs text-blue-600 dark:text-blue-400 disabled:opacity-50" onClick={() => onChange([...value, blankPattern()])}>+ 添加动作与交付物组合</button>
  </div>;
}
