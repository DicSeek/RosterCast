import { useEffect, useRef, useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import { api } from "../../lib/tauri";
import type { Config, RoleBuiltinTemplate, RoleLocalEvidence, RouteExampleCheck, RouteGroup, RouteRoleConfig } from "../../lib/types";
import { FallbackMemberEditor, RouteMemberSelect } from "./RuleEditor";
import { PatternListEditor, StringListInput } from "./EvidenceEditor";
import { PreviewDecision } from "./PreviewDecision";

const inputClass = "w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 text-xs outline-none focus:border-blue-500 dark:border-slate-700 dark:bg-slate-950";
export const templateNames: Record<RoleBuiltinTemplate, string> = {
  engineering_analysis: "工程与研究分析", writing_translation: "写作、翻译与摘要", general_light: "明确的通用轻任务",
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
  return <section aria-label="成员职责与本地特征" className="space-y-3 border-t border-slate-100 pt-4 dark:border-slate-800">
    <div className="flex flex-wrap items-center justify-between gap-2">
      <div>
        <h2 className="text-sm font-semibold">成员职责分工（本地零延迟匹配）</h2>
        <p className="mt-0.5 text-[11px] text-slate-500">选定成员并绑定内置模板即可生效；复杂特征词表与正反例已折叠进高级选项。</p>
      </div>
      <button type="button" onClick={add} className="inline-flex items-center gap-1 rounded-lg border border-slate-200 px-2.5 py-1.5 text-xs hover:bg-slate-50 dark:border-slate-700 dark:hover:bg-slate-800"><Plus className="h-3.5 w-3.5" />添加职责</button>
    </div>
    {roles.map((role, i) => {
      const evidence = role.evidence;
      const setEvidence = (next: Partial<RoleLocalEvidence>) => patch(i, { ...role, evidence: { ...evidence, ...next } });
      const advCount = (evidence.deliverables?.length ?? 0) + (evidence.actions?.length ?? 0) + (evidence.action_object_patterns?.length ?? 0) + (evidence.independent_signals?.length ?? 0) + (evidence.exclusions?.length ?? 0) + (evidence.light_task_mode ? 1 : 0);
      const posCount = role.positive_examples?.length ?? 0;
      const negCount = role.negative_examples?.length ?? 0;
      return <div key={i} className="space-y-3 rounded-lg border border-slate-200 p-3 dark:border-slate-700">
        <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
          <div className="grid flex-1 gap-2 sm:grid-cols-3">
            <label className="space-y-1">名称<input aria-label={`职责名称 ${i + 1}`} className={inputClass} value={role.name} onChange={(e) => patch(i, { ...role, name: e.target.value })} /></label>
            <label className="space-y-1">绑定成员<RouteMemberSelect value={role.target} members={group.members} models={config.models} onChange={(target) => patch(i, { ...role, target, fallback_members: role.fallback_members?.filter((m) => m.provider !== target.provider || m.id !== target.id) })} /></label>
            <label className="space-y-1">内置识别模板
              <select aria-label={`职责模板 ${i + 1}`} className={inputClass} value={evidence.builtin_template ?? ""} onChange={(e) => setEvidence({ builtin_template: (e.target.value || null) as RoleBuiltinTemplate | null })}>
                <option value="">无模板（自定义特征或未定）</option>
                {Object.entries(templateNames).map(([id, name]) => <option key={id} value={id}>{name}</option>)}
              </select>
            </label>
          </div>
          <button type="button" title={`删除职责 ${role.id}`} onClick={() => onChange({ ...group, roles: roles.filter((_, j) => j !== i) })} className="self-end rounded p-1.5 text-rose-600 hover:bg-rose-50 dark:hover:bg-rose-950/40"><Trash2 className="h-4 w-4" /></button>
        </div>
        <label className="block space-y-1 text-xs">职责说明（选填；开启远程分类器时发给分类器）
          <input className={inputClass} value={role.description ?? ""} onChange={(e) => patch(i, { ...role, description: e.target.value })} placeholder="例如：负责后端工程代码编写与故障诊断" />
        </label>
        <details className="rounded-md border border-slate-100 bg-slate-50/60 p-2.5 text-xs dark:border-slate-800 dark:bg-slate-950/40">
          <summary className="cursor-pointer select-none font-medium text-slate-600 dark:text-slate-300">
            高级本地特征与标识（ID: <code className="font-mono">{role.id}</code>{advCount > 0 ? ` · 已自定义 ${advCount} 项` : ""}）
          </summary>
          <div className="mt-3 space-y-3">
            <label className="block max-w-xs space-y-1">职责 ID<input aria-label={`职责 ID ${i + 1}`} className={`font-mono ${inputClass}`} value={role.id} onChange={(e) => patch(i, { ...role, id: e.target.value })} /></label>
            {group.allow_member_fallback && <FallbackMemberEditor primary={role.target} value={role.fallback_members ?? []} members={group.members} models={config.models} label={`职责 ${role.id} 备选成员`} onChange={(fallback_members) => patch(i, { ...role, fallback_members })} />}
            <div className="grid gap-2 sm:grid-cols-2">
              <StringListInput label={`职责 ${i + 1} 交付物`} value={evidence.deliverables} onChange={(deliverables) => setEvidence({ deliverables })} placeholder="迁移脚本" />
              <StringListInput label={`职责 ${i + 1} 配套动作`} value={evidence.actions} onChange={(actions) => setEvidence({ actions })} placeholder="实现" />
              <StringListInput label={`职责 ${i + 1} 独立领域信号`} value={evidence.independent_signals} onChange={(independent_signals) => setEvidence({ independent_signals })} placeholder="辅助判断，不能只凭题材分流" />
              <StringListInput label={`职责 ${i + 1} 排除条件`} value={evidence.exclusions} onChange={(exclusions) => setEvidence({ exclusions })} />
            </div>
            <PatternListEditor value={evidence.action_object_patterns ?? []} onChange={(action_object_patterns) => setEvidence({ action_object_patterns })} />
            <label className="flex items-center gap-2"><input type="checkbox" checked={evidence.light_task_mode} onChange={(e) => setEvidence({ light_task_mode: e.target.checked })} />明确轻任务模式（仍需肯定证据，不把未识别视为简单）</label>
          </div>
        </details>
        <details className="rounded-md border border-slate-100 bg-slate-50/60 p-2.5 text-xs dark:border-slate-800 dark:bg-slate-950/40">
          <summary className="cursor-pointer select-none font-medium text-slate-600 dark:text-slate-300">
            回归测试样例（{posCount} 正例 / {negCount} 反例）
          </summary>
          <div className="mt-3 grid gap-2 sm:grid-cols-2">
            <StringListInput label={`职责 ${i + 1} 正例`} value={role.positive_examples} onChange={(positive_examples) => patch(i, { ...role, positive_examples })} placeholder="写数据库迁移脚本" />
            <StringListInput label={`职责 ${i + 1} 反例`} value={role.negative_examples} onChange={(negative_examples) => patch(i, { ...role, negative_examples })} placeholder="写关于数据库的诗" />
          </div>
        </details>
      </div>;
    })}
    {!roles.length && <p className="rounded-lg border border-dashed border-slate-200 p-4 text-center text-xs text-slate-400 dark:border-slate-700">尚未配置职责；可点击右上角添加，或用上方 AI 助手生成草案。</p>}
    {hasExamples && <div className="flex flex-wrap items-center gap-2">
      <button type="button" data-testid="check-route-examples" disabled={checking} onClick={() => void check()} className="rounded-lg border border-slate-300 px-3 py-1.5 text-xs font-medium disabled:opacity-50 dark:border-slate-600">{checking ? "本地检验中…" : "运行样例回归检验"}</button>
      <span className="text-[11px] text-slate-500">仅验证本地匹配结果，不发外网、不改权重。</span>
    </div>}
    {error && <p role="alert" className="text-xs text-rose-600 dark:text-rose-300">{error}</p>}
    {result?.key === signature && <div className="space-y-2" data-testid="example-results">{result.rows.map((r, i) => <details key={i} className="rounded border border-slate-200 p-2 text-xs dark:border-slate-700"><summary>{r.role_id} · {r.expectation === "positive" ? "正例" : "反例"} {r.example_index + 1}：{r.passed === true ? "通过" : r.passed === false ? "未通过" : "未决 / 受保护拦截，不能算通过"}</summary><div className="mt-2"><PreviewDecision result={r.preview} group={group} /></div></details>)}</div>}
  </section>;
}
