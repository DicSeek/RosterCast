import { decisionLabel, decisionLayerLabel, routingReasonLabel, usedMemberFallback } from "../../lib/routingReason";
import type { PreviewRouteResult, RouteGroup } from "../../lib/types";

/** Shared by group preview, migration replay, regressions and dashboard. No request text. */
export function PreviewDecision({ result: r, group }: { result: PreviewRouteResult; group?: RouteGroup }) {
  const pending = r.pending_remote_classifier === true;
  const noMatch = r.decision_layer === "no_match" || /:unrecognized_default(?::fallback)?$/.test(r.reason_code);
  return <div className={`min-w-0 space-y-2 rounded-lg border p-3 text-xs ${pending ? "border-amber-300 bg-amber-50 dark:border-amber-800 dark:bg-amber-950/30" : r.ok ? "border-emerald-200 bg-emerald-50 dark:border-emerald-900 dark:bg-emerald-950/30" : "border-rose-200 bg-rose-50 dark:border-rose-900 dark:bg-rose-950/30"}`}>
    <p className="font-semibold" role={pending ? "status" : undefined}>
      {pending ? `本地未决，真实请求将询问分类器（${group?.classifier ? `${group.classifier.model.provider} / ${group.classifier.model.id}` : "已配置的分类模型"}）`
        : noMatch ? (r.ok ? "未识别，使用默认" : "未识别，未命中策略拒绝或默认成员不可用")
          : r.ok ? "本地预演可路由" : "预演被拒绝"}
    </p>
    {pending ? <p>尚无最终模型；此次未发网、未调用分类器。</p> : <p>目标成员：{r.ok ? `${r.selected_provider ?? "—"} / ${r.selected_model ?? "—"}` : "未发送业务请求"}</p>}
    <p>决策层级：{decisionLayerLabel(r.decision_layer)}</p>
    <p>命中规则：{r.matched_rule ?? "无"}；职责：{r.matched_role ? `${group?.roles?.find((role) => role.id === r.matched_role)?.name ?? r.matched_role} [${r.matched_role}]` : "无"}</p>
    <p>{routingReasonLabel(r.reason_code)}</p>
    {r.decision_reason && <p>决定原因：{decisionLabel(r.decision_reason)}</p>}
    {r.local_undecided_reason && <p>本地未决：{decisionLabel(r.local_undecided_reason)}</p>}
    {!!r.evidence_summary?.length && <div><p className="font-medium">本地证据拆解</p><ul className="list-inside list-disc space-y-1">{r.evidence_summary.map((tag, i) => <li key={i}>{decisionLabel(tag)}</li>)}</ul></div>}
    {r.classifier_skip_reason && <p>{decisionLabel(r.classifier_skip_reason)}</p>}
    {r.classifier_notice && <p className="text-amber-800 dark:text-amber-200">{r.classifier_notice}</p>}
    {!pending && r.classifier_invoked === false && <p>未调用分类器</p>}
    {!!r.shadowed_rules?.length && <p role="alert" className="font-medium text-amber-800 dark:text-amber-200">被优先硬规则覆盖：{r.shadowed_rules.join("、")}；即使目标冲突也按从上到下优先级执行。</p>}
    {usedMemberFallback(r) && <p className="font-medium text-amber-800 dark:text-amber-200">已触发组内显式授权备选</p>}
    {r.routing_duration_us != null && <p>本地选路耗时：{r.routing_duration_us} μs</p>}
    {r.error_message && <p className="break-words text-rose-700 dark:text-rose-300">{r.error_message}</p>}
    <p className="break-all font-mono text-[11px] text-slate-500">{r.reason_code}</p>
  </div>;
}
