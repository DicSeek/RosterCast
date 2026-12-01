import { useEffect, useRef, useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import { api } from "../../lib/tauri";
import type { Config, RoleBuiltinTemplate, RoleLocalEvidence, RouteExampleCheck, RouteGroup, RouteRoleConfig } from "../../lib/types";
import { FallbackMemberEditor, RouteMemberSelect } from "./RuleEditor";
import { PatternListEditor, StringListInput } from "./EvidenceEditor";
import { PreviewDecision } from "./PreviewDecision";

const inputClass = "mac-input";
export const templateNames: Record<RoleBuiltinTemplate, string> = {
  engineering_analysis: "写代码 / 排错 / 技术分析", writing_translation: "写作 / 翻译 / 总结", general_light: "简单问答 / 日常闲聊",
};
const templateAccent: Record<string, { border: string; badge: string; label: string }> = {
  engineering_analysis: { border: "border-l-[#6366f1]", badge: "from-[#6366f1] to-[#3b82f6]", label: "工程" },
  writing_translation: { border: "border-l-[#f97316]", badge: "from-[#fb923c] to-[#f43f5e]", label: "写作" },
  general_light: { border: "border-l-[#10b981]", badge: "from-[#34d399] to-[#059669]", label: "轻量" },
  custom: { border: "border-l-[#f59e0b]", badge: "from-[#fbbf24] to-[#f97316]", label: "自定" },
};

export function RolePanel({ group, config, onChange }: { group: RouteGroup; config: Config; onChange: (group: RouteGroup) => void }) {
  const roles = group.roles ?? [];
  const signature = JSON.stringify([group, config]);
  const current = useRef(signature);
  current.current = signature;
  const sequence = useRef(0);
  const [checking, setChecking] = useState(false);
  const [result, setResult] = useState<{ key: string; rows: RouteExampleCheck[] } | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => { sequence.current++; setChecking(false); setError(null); return () => { sequence.current++; }; }, [signature]);
  const patch = (i: number, role: RouteRoleConfig) => onChange({ ...group, roles: roles.map((r, j) => i === j ? role : r) });
  const add = () => {
    let id = "custom-role";
    let i = 2;
    while (roles.some((r) => r.id === id)) id = `custom-role-${i++}`;
    onChange({ ...group, roles: [...roles, { id, name: "自定义职责", description: "", target: group.members[0] ?? group.default_member, evidence: { light_task_mode: false }, positive_examples: [], negative_examples: [] }] });
  };
  const check = async () => {
    const id = ++sequence.current;
    const key = signature;
    setChecking(true); setError(null);
    try {
      const rows = await api.checkRouteGroupExamples(group, config);
      if (id === sequence.current && key === current.current) setResult({ key, rows });
    } catch (e) { if (id === sequence.current) setError(String(e)); }
    finally { if (id === sequence.current) setChecking(false); }
  };
  const hasExamples = roles.some((r) => r.positive_examples?.length || r.negative_examples?.length);
  return <section aria-label="成员职责与本地特征" className="space-y-3.5">
    <div className="flex flex-wrap items-center justify-between gap-2">
      <div>
        <h2 className="text-[14px] font-semibold">按任务分工</h2>
        <p className="mt-0.5 text-xs text-stone-500 dark:text-stone-400">告诉软件哪类活交给哪个模型干，提问时本地毫秒级自动识别。</p>
      </div>
      <button type="button" onClick={add} className="mac-btn-secondary !py-1 !text-xs"><Plus className="h-3.5 w-3.5" />添加分工</button>
    </div>
    {roles.map((role, i) => {
      const evidence = role.evidence;
      const setEvidence = (next: Partial<RoleLocalEvidence>) => patch(i, { ...role, evidence: { ...evidence, ...next } });
      const advCount = (evidence.deliverables?.length ?? 0) + (evidence.actions?.length ?? 0) + (evidence.action_object_patterns?.length ?? 0) + (evidence.independent_signals?.length ?? 0) + (evidence.exclusions?.length ?? 0) + (evidence.light_task_mode ? 1 : 0);
      const posCount = role.positive_examples?.length ?? 0;
      const negCount = role.negative_examples?.length ?? 0;
      const accent = templateAccent[evidence.builtin_template ?? "custom"] ?? templateAccent.custom;
      return <div key={i} className={`mac-inset space-y-3 border-l-[3.5px] ${accent.border} p-4`}>
        <div className="flex flex-wrap items-center justify-between gap-2.5 text-xs">
          <div className={`flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-gradient-to-br ${accent.badge} text-[11px] font-semibold text-white shadow-sm`}>
            {accent.label}
          </div>
          <div className="grid flex-1 gap-3 sm:grid-cols-3">
            <label className="space-y-1"><span className="text-slate-500 dark:text-slate-400">分工名称</span><input aria-label={`职责名称 ${i + 1}`} className={inputClass} value={role.name} onChange={(e) => patch(i, { ...role, name: e.target.value })} /></label>
            <label className="space-y-1"><span className="text-slate-500 dark:text-slate-400">交给哪个模型</span><RouteMemberSelect value={role.target} members={group.members} models={config.models} onChange={(target) => patch(i, { ...role, target, fallback_members: role.fallback_members?.filter((m) => m.provider !== target.provider || m.id !== target.id) })} /></label>
            <label className="space-y-1"><span className="text-slate-500 dark:text-slate-400">擅长哪类任务</span>
              <select aria-label={`职责模板 ${i + 1}`} className={inputClass} value={evidence.builtin_template ?? ""} onChange={(e) => setEvidence({ builtin_template: (e.target.value || null) as RoleBuiltinTemplate | null })}>
                <option value="">自定义（自己填关键词）</option>
                {Object.entries(templateNames).map(([id, name]) => <option key={id} value={id}>{name}</option>)}
              </select>
            </label>
          </div>
          <button type="button" title={`删除职责 ${role.id}`} onClick={() => onChange({ ...group, roles: roles.filter((_, j) => j !== i) })} className="self-end rounded-lg p-1.5 text-slate-400 transition-colors hover:bg-rose-500/10 hover:text-rose-500"><Trash2 className="h-4 w-4" /></button>
        </div>
        <label className="block space-y-1 text-xs"><span className="text-slate-500 dark:text-slate-400">一句话说明（选填）</span>
          <input className={inputClass} value={role.description ?? ""} onChange={(e) => patch(i, { ...role, description: e.target.value })} placeholder="例如：负责写代码、排查报错与架构分析" />
        </label>
        <details className="rounded-lg border border-black/[0.06] bg-white/70 px-3 py-2 text-xs dark:border-white/[0.07] dark:bg-black/20">
          <summary className="cursor-pointer select-none font-medium text-stone-600 dark:text-stone-300">
            高级：自定义关键词（一般不用改 · <code className="font-mono text-[11px]">{role.id}</code>{advCount > 0 ? ` · ${advCount} 项` : ""}）
          </summary>
          <div className="mt-3 space-y-3">
            <label className="block max-w-xs space-y-1"><span className="text-slate-500">分工 ID</span><input aria-label={`职责 ID ${i + 1}`} className={`font-mono ${inputClass}`} value={role.id} onChange={(e) => patch(i, { ...role, id: e.target.value })} /></label>
            {group.allow_member_fallback && <FallbackMemberEditor primary={role.target} value={role.fallback_members ?? []} members={group.members} models={config.models} label={`职责 ${role.id} 备选成员`} onChange={(fallback_members) => patch(i, { ...role, fallback_members })} />}
            <div className="grid gap-2.5 sm:grid-cols-2">
              <StringListInput label={`职责 ${i + 1} 交付物`} value={evidence.deliverables} onChange={(deliverables) => setEvidence({ deliverables })} placeholder="迁移脚本" />
              <StringListInput label={`职责 ${i + 1} 配套动作`} value={evidence.actions} onChange={(actions) => setEvidence({ actions })} placeholder="实现" />
              <StringListInput label={`职责 ${i + 1} 独立领域信号`} value={evidence.independent_signals} onChange={(independent_signals) => setEvidence({ independent_signals })} placeholder="辅助信号词" />
              <StringListInput label={`职责 ${i + 1} 排除条件`} value={evidence.exclusions} onChange={(exclusions) => setEvidence({ exclusions })} />
            </div>
            <PatternListEditor value={evidence.action_object_patterns ?? []} onChange={(action_object_patterns) => setEvidence({ action_object_patterns })} />
            <label className="flex items-center gap-2 text-slate-600 dark:text-slate-300"><input type="checkbox" checked={evidence.light_task_mode} onChange={(e) => setEvidence({ light_task_mode: e.target.checked })} />仅在明确属于日常轻任务时命中</label>
          </div>
        </details>
        <details className="rounded-lg border border-black/[0.06] bg-white/70 px-3 py-2 text-xs dark:border-white/[0.07] dark:bg-black/20">
          <summary className="cursor-pointer select-none font-medium text-stone-600 dark:text-stone-300">
            测试例句（检查配得准不准 · {posCount} 正例 / {negCount} 反例）
          </summary>
          <div className="mt-3 grid gap-2.5 sm:grid-cols-2">
            <StringListInput label={`职责 ${i + 1} 正例`} value={role.positive_examples} onChange={(positive_examples) => patch(i, { ...role, positive_examples })} placeholder="写数据库迁移脚本" />
            <StringListInput label={`职责 ${i + 1} 反例`} value={role.negative_examples} onChange={(negative_examples) => patch(i, { ...role, negative_examples })} placeholder="写关于数据库的诗" />
          </div>
        </details>
      </div>;
    })}
    {!roles.length && <p className="rounded-xl border border-dashed border-black/[0.1] p-6 text-center text-xs text-slate-400 dark:border-white/[0.12]">还没有添加分工，点击右上角「添加分工」开始配置。</p>}
    {hasExamples && <div className="flex flex-wrap items-center gap-2.5">
      <button type="button" data-testid="check-route-examples" disabled={checking} onClick={() => void check()} className="mac-btn-secondary !py-1 !text-xs">{checking ? "检验中…" : "验证测试样例"}</button>
      <span className="text-[11px] text-slate-400">纯本地检验，不发网络请求。</span>
    </div>}
    {error && <p role="alert" className="text-xs text-rose-600 dark:text-rose-300">{error}</p>}
    {result?.key === signature && <div className="space-y-2" data-testid="example-results">{result.rows.map((r, i) => <details key={i} className="rounded border border-slate-200 p-2 text-xs dark:border-slate-700"><summary>{r.role_id} · {r.expectation === "positive" ? "正例" : "反例"} {r.example_index + 1}：{r.passed === true ? "通过" : r.passed === false ? "未通过" : "未决 / 受保护拦截，不能算通过"}</summary><div className="mt-2"><PreviewDecision result={r.preview} group={group} /></div></details>)}</div>}
  </section>;
}
