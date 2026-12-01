import { useEffect, useRef, useState } from "react";
import { api } from "../../lib/tauri";
import type { Config, MigrationDraftOutcome, PreviewRouteInput, ReplayComparisonItem, RouteGroup } from "../../lib/types";
import { GroupSummary } from "./AiDraftPanel";
import { PreviewDecision } from "./PreviewDecision";
import { RolePanel } from "./RolePanel";

const BUILTIN_CASES = ["What is the capital of France?", "explain capital gains tax", "写数据库迁移脚本", "写关于数据库的诗", "write a haiku", "帮我快速总结一下：明天的早会改到十点，地点不变。", "把这段 API 文档翻译成中文", "不要写代码，写一封上线通知", "先实现脚本，再写营销文案", "继续"];
const CHANGE_LABELS = { outcome: "接受/拒绝", selected_member: "目标成员", matched_rule: "命中规则", decision_layer: "层级/职责", remote_classifier: "分类器是否待判/跳过", decision_reason: "决定原因" };

export function MigrationPanel({ group, config, disabled, onAdopt, onPendingChange }: {
  group: RouteGroup; config: Config; disabled: boolean;
  onAdopt: (group: RouteGroup, message: string) => void;
  onPendingChange: (pending: boolean) => void;
}) {
  const [outcome, setOutcome] = useState<MigrationDraftOutcome | null>(null);
  const [candidate, setCandidate] = useState<RouteGroup | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [caseMode, setCaseMode] = useState("builtin");
  const [customCases, setCustomCases] = useState("");
  const [inbound, setInbound] = useState<"responses" | "messages" | "chat">("responses");
  const [replay, setReplay] = useState<{ key: string; rows: ReplayComparisonItem[] } | null>(null);
  const [confirmedKey, setConfirmedKey] = useState<string | null>(null);
  const sourceKey = JSON.stringify([group, config]);
  const source = useRef(sourceKey); source.current = sourceKey;
  const request = useRef(0);
  const texts = caseMode === "builtin" ? BUILTIN_CASES : customCases.split(/\r?\n/).filter((s) => s.trim());
  const replayKey = JSON.stringify([sourceKey, candidate, texts, inbound]);
  const currentReplay = useRef(replayKey); currentReplay.current = replayKey;
  const currentRows = replay?.key === replayKey ? replay.rows : null;
  useEffect(() => {
    request.current++; setOutcome(null); setCandidate(null); setReplay(null); setBusy(false); setError(null);
    return () => { request.current++; };
  }, [sourceKey]);
  useEffect(() => { onPendingChange(!!candidate || busy); }, [candidate, busy, onPendingChange]);
  useEffect(() => () => onPendingChange(false), [onPendingChange]);
  const generate = async () => {
    const id = ++request.current; const key = sourceKey;
    setBusy(true); setError(null); setReplay(null);
    try {
      const next = await api.buildHybridMigrationDraft(group, config);
      if (id !== request.current || key !== source.current) return;
      setOutcome(next); setCandidate(next.candidate_group);
      if (next.error) setError(next.error);
    } catch (e) { if (id === request.current) setError(String(e)); }
    finally { if (id === request.current) setBusy(false); }
  };
  const run = async () => {
    if (!candidate || !texts.length) return;
    const id = ++request.current; const key = replayKey;
    setBusy(true); setError(null); setReplay(null); setConfirmedKey(null);
    const cases: PreviewRouteInput[] = texts.map((user_text) => ({ inbound, requested_model: `route/${group.id}`, user_text, prior_user_texts: [], simulate_tool_error: false, require_images: false, require_structured_output: false }));
    try {
      const rows = await api.replayRouteGroupComparison(group, candidate, cases, config);
      if (id === request.current && key === currentReplay.current) setReplay({ key, rows });
    } catch (e) { if (id === request.current && key === currentReplay.current) setError(String(e)); }
    finally { if (id === request.current) setBusy(false); }
  };
  const rollback = async () => {
    if (!window.confirm("切回旧版将用完整快照恢复原组（包括成员、规则、默认与分类器），覆盖当前表单修改；仍需保存并应用。已绑定请求不会重新分配。继续？")) return;
    const id = ++request.current; const key = sourceKey;
    setBusy(true); setError(null);
    try {
      const restored = await api.rollbackRouteGroupToLegacy(group);
      if (id === request.current && key === source.current) onAdopt(restored, "已从完整快照恢复旧版表单草稿；尚未保存，需「保存并应用」。已绑定请求归属不变。");
    } catch (e) { if (id === request.current) setError(String(e)); }
    finally { if (id === request.current) setBusy(false); }
  };
  return <fieldset disabled={disabled || busy} className="space-y-3 rounded-lg border border-blue-200 p-3 dark:border-blue-900" aria-label="策略模式与迁移">
    <h2 className="text-sm font-semibold">当前策略：{group.strategy === "hybrid_v1" ? "hybrid_v1 · 按任务分工混合路由" : "legacy · 传统规则模式"}</h2>
    <p className="text-xs text-slate-500">传统模式保留原子串匹配与分类器 before_rules / after_rules 顺序；混合模式先资格/绑定保护，再硬规则、本地职责，仍未定时才可远程裁决，最后默认或拒绝。切换不会重新分配已绑定请求。</p>
    {group.strategy !== "hybrid_v1" ? <button type="button" data-testid="build-migration" onClick={() => void generate()} className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white">{busy ? "正在生成…" : "生成新版迁移草案（并排回放）"}</button>
      : group.legacy_snapshot ? <button type="button" data-testid="rollback-legacy" onClick={() => void rollback()} className="rounded-lg border border-slate-300 px-3 py-1.5 text-xs dark:border-slate-600">切回旧版策略（恢复快照到草稿）</button>
        : <p className="text-xs text-slate-500">此组直接以新版创建，没有旧版完整快照；不能无损切回旧版。可另行新建传统规则组。</p>}
    {error && <p role="alert" className="text-xs text-rose-600 dark:text-rose-300">{error}</p>}
    {candidate && outcome && <div className="space-y-3" data-testid="migration-candidate">
      <h3 className="text-sm font-semibold">独立迁移候选 · 原表单尚未覆盖</h3>
      <div role="alert" className="space-y-1 rounded bg-amber-50 p-3 text-xs text-amber-900 dark:bg-amber-950/30 dark:text-amber-200">{outcome.diff_notices.map((notice, i) => <p key={i}>{notice}</p>)}{outcome.warnings.map((warning, i) => <p key={`w-${i}`}>警告：{warning}</p>)}</div>
      <div className="grid min-w-0 gap-3 md:grid-cols-2"><div className="min-w-0"><h4 className="mb-2 text-xs font-semibold">原配置（保留原行为）</h4><GroupSummary group={group} /></div><div className="min-w-0"><h4 className="mb-2 text-xs font-semibold">新版候选（尚未采用）</h4><GroupSummary group={candidate} /></div></div>
      <details><summary className="cursor-pointer text-xs font-medium">补充候选职责、特征与正反例（仅编辑独立候选）</summary><RolePanel config={config} group={candidate} onChange={setCandidate} /></details>
      <label className="block space-y-1 text-xs">回放输入
        <select aria-label="迁移回放输入来源" className="ml-2 rounded border bg-transparent p-1 dark:border-slate-700" value={caseMode} onChange={(e) => setCaseMode(e.target.value)}><option value="builtin">内置成对样本</option><option value="custom">自定义多条输入</option></select>
      </label>
      {caseMode === "custom" && <label className="block space-y-1 text-xs">每行一个独立测试输入（只用主动输入/脱敏文本）<textarea aria-label="迁移自定义测试输入" rows={4} className="w-full rounded-md border bg-transparent p-2 dark:border-slate-700" value={customCases} onChange={(e) => setCustomCases(e.target.value)} /></label>}
      <label className="flex items-center gap-2 text-xs">回放入站协议<select aria-label="迁移回放协议" className="rounded border bg-transparent p-1 dark:border-slate-700" value={inbound} onChange={(e) => setInbound(e.target.value as typeof inbound)}><option value="responses">Responses</option><option value="messages">Messages</option><option value="chat">Chat</option></select></label>
      <p className="text-xs text-slate-500">本地回放不发网、不调用分类器、不写盘；“预计会询问”不是最终模型。旧版前置分类器的输出同样无法离线模拟。样本仅做对比，不代表线上准确率。</p>
      <button type="button" data-testid="run-migration-replay" disabled={!texts.length} onClick={() => void run()} className="rounded border border-slate-300 px-3 py-1.5 text-xs disabled:opacity-50 dark:border-slate-600">本地并排回放（{texts.length} 条）</button>
      {currentRows && <div className="space-y-3" data-testid="migration-replay">{currentRows.map((row) => <div key={row.case_index} className="space-y-2 border-t border-slate-200 pt-3 dark:border-slate-700">
        <p className="break-words text-xs font-semibold">样本 {row.case_index + 1}：{texts[row.case_index]}</p>
        <p className="text-xs">{row.changed ? `变化：${row.changes.map((c) => CHANGE_LABELS[c]).join("、")}` : "决定无变化"}</p>
        <div className="grid min-w-0 gap-2 md:grid-cols-2"><div className="min-w-0"><p className="mb-1 text-xs">旧版</p><PreviewDecision result={row.legacy} group={group} /></div><div className="min-w-0"><p className="mb-1 text-xs">新版候选</p><PreviewDecision result={row.candidate} group={candidate} /></div></div>
      </div>)}</div>}
      <label className="flex items-center gap-2 text-xs"><input type="checkbox" aria-label="确认迁移差异与回放" checked={confirmedKey === replayKey} disabled={!currentRows?.length} onChange={(e) => setConfirmedKey(e.target.checked ? replayKey : null)} />我已核对策略、触发顺序、全部警告和当前并排回放，确认采用候选。</label>
      <div className="flex flex-wrap gap-2"><button type="button" data-testid="accept-migration" disabled={!currentRows?.length || confirmedKey !== replayKey} className="rounded bg-blue-600 px-3 py-1.5 text-xs font-medium text-white disabled:opacity-50" onClick={() => {
        onAdopt(candidate, "已确认迁移到表单草稿，尚未保存；检查后点击「保存并应用」才生效。"); setCandidate(null); setOutcome(null); setReplay(null);
      }}>确认迁移到表单草稿（尚不保存）</button>
        <button type="button" onClick={() => { setCandidate(null); setOutcome(null); setReplay(null); }} className="rounded border border-slate-300 px-3 py-1.5 text-xs dark:border-slate-600">丢弃迁移草案</button></div>
    </div>}
  </fieldset>;
}
