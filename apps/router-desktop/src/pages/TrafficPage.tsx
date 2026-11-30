import { memo, useMemo, useState } from "react";
import { Pause, Play, Search, ShieldCheck, Trash2, X } from "lucide-react";
import {
  formatTime,
  formatUsd,
  ProtocolBadge,
  StatusBadge,
  TierBadge,
} from "../components/Badges";
import type { Protocol, RequestTelemetry, Tier } from "../lib/types";
import { routingReasonLabel } from "../lib/routingReason";

interface TrafficPageProps {
  requests: RequestTelemetry[];
  paused: boolean;
  onTogglePause: () => void;
  onClear: () => Promise<void>;
}

function classifierLabel(item: RequestTelemetry): string | null {
  const classified = item.matched_rule === "llm_classifier" || /^group:[^:]+:llm(?::fallback)?$/.test(item.reason_code);
  return classified ? `LLM 分类器${item.reason_code.endsWith(":fallback") ? " · 已触发组内备选回退" : ""}` : null;
}

/** 一次最多渲染的行数；超出部分不做 DOM，避免每次遥测更新整表重排。 */
const MAX_RENDERED_ROWS = 200;

interface TrafficRowProps {
  item: RequestTelemetry;
  selected: boolean;
  onSelect: (item: RequestTelemetry) => void;
}

const TrafficRow = memo(function TrafficRow({
  item: r,
  selected,
  onSelect,
}: TrafficRowProps) {
  return (
    <tr
      onClick={() => onSelect(r)}
      className={`cursor-pointer transition-colors hover:bg-slate-50 dark:hover:bg-slate-800/60 ${
        selected ? "bg-blue-50/70 dark:bg-blue-950/30" : ""
      }`}
    >
      <td className="whitespace-nowrap px-3 py-2 font-mono tabular-nums text-slate-500">
        {formatTime(r.timestamp_ms)}
      </td>
      <td className="whitespace-nowrap px-3 py-2 font-mono text-[11px] text-slate-600 dark:text-slate-300">
        {r.request_id}
      </td>
      <td className="px-3 py-2">
        <ProtocolBadge protocol={r.protocol} />
      </td>
      <td className="px-3 py-2 font-mono text-slate-600 dark:text-slate-300">
        {r.requested_model}
      </td>
      <td className="px-3 py-2">
        <div className="flex items-center gap-1.5">
          <TierBadge tier={r.target_tier} />
          <span className="font-mono text-[11px]">{r.actual_model ?? "—"}</span>
        </div>
      </td>
      <td className="px-3 py-2">
        {r.route_group ? (
          <div className="max-w-[150px] truncate text-[11px]">
            <div className="font-medium text-blue-700 dark:text-blue-300">{r.route_group}</div>
            <div className="font-mono text-slate-500">{r.matched_rule ?? (r.reason_code === "state_affinity" ? "状态绑定" : "无命中")}</div>
          </div>
        ) : (
          <span className="text-slate-400">—</span>
        )}
      </td>
      <td className="px-3 py-2 font-mono text-[11px] text-slate-500">
        <span className="font-sans">{routingReasonLabel(r.reason_code)}</span>
        <span className="ml-1">({r.reason_code})</span>
        {classifierLabel(r) && <div className="font-sans font-semibold text-blue-700 dark:text-blue-300">{classifierLabel(r)}</div>}
        {r.reason_code.split(":")[3] === "fallback" && <div className="font-sans font-semibold text-amber-700 dark:text-amber-300">已触发组内备选回退</div>}
      </td>
      <td className="whitespace-nowrap px-3 py-2 text-right font-mono tabular-nums">
        {r.ttft_ms !== null ? `${r.ttft_ms}ms` : "—"}
      </td>
      <td className="whitespace-nowrap px-3 py-2 text-right font-mono tabular-nums">
        {r.duration_ms}ms
      </td>
      <td className="whitespace-nowrap px-3 py-2 text-right font-mono tabular-nums">
        {r.usage.input_tokens ?? "?"} / {r.usage.output_tokens ?? "?"}
      </td>
      <td className="whitespace-nowrap px-3 py-2 text-right font-mono tabular-nums">
        {r.actual_cost_usd !== null
          ? formatUsd(r.actual_cost_usd)
          : formatUsd(r.estimated_cost_usd)}
      </td>
      <td className="px-3 py-2">
        <StatusBadge status={r.status} />
      </td>
    </tr>
  );
});

export function TrafficPage({
  requests,
  paused,
  onTogglePause,
  onClear,
}: TrafficPageProps) {
  const [search, setSearch] = useState("");
  const [protoFilter, setProtoFilter] = useState<"all" | Protocol>("all");
  const [tierFilter, setTierFilter] = useState<"all" | Tier>("all");
  const [statusFilter, setStatusFilter] = useState<string>("all");
  const [selected, setSelected] = useState<RequestTelemetry | null>(null);

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    return requests.filter((r) => {
      if (protoFilter !== "all" && r.protocol !== protoFilter) return false;
      if (tierFilter !== "all" && r.target_tier !== tierFilter) return false;
      if (statusFilter !== "all" && r.status !== statusFilter) return false;
      if (q) {
        const hay = `${r.request_id} ${r.requested_model} ${r.actual_model ?? ""} ${r.reason_code} ${r.provider ?? ""} ${r.route_group ?? ""} ${r.matched_rule ?? ""}`.toLowerCase();
        if (!hay.includes(q)) return false;
      }
      return true;
    });
  }, [requests, protoFilter, tierFilter, statusFilter, search]);

  return (
    <div className="flex h-full gap-4">
      <div className="flex min-w-0 flex-1 flex-col rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900">
        {/* Filter Toolbar */}
        <div className="flex flex-wrap items-center gap-2 border-b border-slate-200 p-3 dark:border-slate-800">
          <div className="relative flex-1 min-w-[200px]">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-4 w-4 text-slate-400" />
            <input
              type="text"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="搜索请求 ID、模型名、原因码..."
              className="w-full rounded-lg border border-slate-200 bg-slate-50 py-1.5 pl-8 pr-3 text-xs outline-none focus:border-blue-500 dark:border-slate-700 dark:bg-slate-950"
            />
          </div>

          <select
            value={protoFilter}
            onChange={(e) =>
              setProtoFilter(e.target.value as "all" | Protocol)
            }
            className="rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs dark:border-slate-700 dark:bg-slate-800"
          >
            <option value="all">全部协议</option>
            <option value="responses">Responses</option>
            <option value="messages">Messages</option>
          </select>

          <select
            value={tierFilter}
            onChange={(e) => setTierFilter(e.target.value as "all" | Tier)}
            className="rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs dark:border-slate-700 dark:bg-slate-800"
          >
            <option value="all">全部档位</option>
            <option value="flash">Flash</option>
            <option value="flagship">旗舰</option>
          </select>

          <select
            value={statusFilter}
            onChange={(e) => setStatusFilter(e.target.value)}
            className="rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs dark:border-slate-700 dark:bg-slate-800"
          >
            <option value="all">全部状态</option>
            <option value="completed">成功</option>
            <option value="rejected">已拦截</option>
            <option value="cancelled">已取消</option>
          </select>

          <button
            type="button"
            onClick={onTogglePause}
            className={`inline-flex items-center gap-1 rounded-lg border px-2.5 py-1.5 text-xs font-medium ${
              paused
                ? "border-amber-300 bg-amber-50 text-amber-700 dark:border-amber-700 dark:bg-amber-950/50 dark:text-amber-300"
                : "border-slate-200 text-slate-600 hover:bg-slate-50 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
            }`}
          >
            {paused ? (
              <>
                <Play className="h-3.5 w-3.5" />
                恢复实时更新
              </>
            ) : (
              <>
                <Pause className="h-3.5 w-3.5" />
                暂停滚动
              </>
            )}
          </button>

          <button
            type="button"
            onClick={onClear}
            className="inline-flex items-center gap-1 rounded-lg border border-slate-200 px-2.5 py-1.5 text-xs font-medium text-slate-600 hover:bg-slate-50 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
          >
            <Trash2 className="h-3.5 w-3.5" />
            清空视图
          </button>
        </div>

        {/* Table */}
        <div className="flex-1 overflow-auto">
          {filtered.length === 0 ? (
            <div className="flex h-64 flex-col items-center justify-center text-xs text-slate-400">
              <p>暂无匹配的脱敏请求记录</p>
              <p className="mt-1">
                可在仪表盘开启「离线模拟模式」并发送测试请求，此处将实时滚动显示。
              </p>
            </div>
          ) : (
            <table className="w-full border-collapse text-left text-xs">
              <thead className="sticky top-0 bg-slate-50 text-[11px] font-semibold text-slate-500 dark:bg-slate-800/80 dark:text-slate-400">
                <tr>
                  <th className="px-3 py-2.5">时间</th>
                  <th className="px-3 py-2.5">请求 ID</th>
                  <th className="px-3 py-2.5">协议</th>
                  <th className="px-3 py-2.5">请求别名</th>
                  <th className="px-3 py-2.5">命中模型 / 档位</th>
                  <th className="px-3 py-2.5">路由组 / 规则</th>
                  <th className="px-3 py-2.5">原因码</th>
                  <th className="px-3 py-2.5 text-right">TTFT</th>
                  <th className="px-3 py-2.5 text-right">耗时</th>
                  <th className="px-3 py-2.5 text-right">Token (入/出)</th>
                  <th className="px-3 py-2.5 text-right">费用</th>
                  <th className="px-3 py-2.5">状态</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-slate-100 dark:divide-slate-800">
                {filtered.slice(0, MAX_RENDERED_ROWS).map((r) => (
                  <TrafficRow
                    key={r.request_id}
                    item={r}
                    selected={selected?.request_id === r.request_id}
                    onSelect={setSelected}
                  />
                ))}
              </tbody>
            </table>
          )}
          {filtered.length > MAX_RENDERED_ROWS && (
            <p className="border-t border-slate-200 px-3 py-2 text-[11px] text-slate-400 dark:border-slate-800">
              仅显示最近 {MAX_RENDERED_ROWS} 条匹配记录（共 {filtered.length} 条），
              完整记录可在「导出诊断报告」中获取。
            </p>
          )}
        </div>
      </div>

      {/* Sanitized Detail Drawer */}
      {selected && (
        <aside className="flex w-80 shrink-0 flex-col rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
          <div className="flex items-center justify-between border-b border-slate-200 pb-3 dark:border-slate-800">
            <h3 className="text-sm font-semibold">脱敏请求详情</h3>
            <button
              type="button"
              onClick={() => setSelected(null)}
              className="rounded p-1 text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800"
            >
              <X className="h-4 w-4" />
            </button>
          </div>

          <div className="mt-3 flex-1 space-y-2.5 overflow-y-auto text-xs">
            {[
              ["请求 ID", selected.request_id],
              ["协议", selected.protocol],
              ["请求模型名", selected.requested_model],
              ["解析别名", selected.route_group ? "自定义路由组" : selected.alias],
              ["目标档位", selected.target_tier ?? "无"],
              ["命中模型", selected.actual_model ?? "无"],
              ["上游供应商", selected.provider ?? "无"],
              ["路由组", selected.route_group ?? "无"],
              ["命中规则", selected.matched_rule ?? (selected.reason_code === "state_affinity" ? "无（状态绑定优先）" : "无")],
              ["原因", `${routingReasonLabel(selected.reason_code)} (${selected.reason_code})`],
              ["LLM 分类器", classifierLabel(selected) ?? "未命中分类器"],
              ["组内备选回退", selected.reason_code.split(":")[3] === "fallback" ? "已触发（预检或连接未接受）" : "未触发"],
              ["尝试次数", String(selected.attempts)],
              ["状态", selected.status],
              ["错误码", selected.error_code ?? "无"],
              [
                "首字延迟 (TTFT)",
                selected.ttft_ms !== null ? `${selected.ttft_ms} ms` : "—",
              ],
              ["总耗时", `${selected.duration_ms} ms`],
              [
                "输入 / 输出 Token",
                `${selected.usage.input_tokens ?? "未知"} / ${selected.usage.output_tokens ?? "未知"}`,
              ],
              ["估算费用", formatUsd(selected.estimated_cost_usd)],
              ["实测费用", formatUsd(selected.actual_cost_usd)],
              ["全旗舰基线", formatUsd(selected.baseline_flagship_cost_usd)],
              ["计费状态", selected.cost_status],
            ].map(([k, v]) => (
              <div key={k} className="flex items-start justify-between gap-2">
                <span className="text-slate-500 dark:text-slate-400">{k}</span>
                <span className="break-all text-right font-mono tabular-nums font-medium">
                  {v}
                </span>
              </div>
            ))}
          </div>

          <div className="mt-3 flex items-start gap-2 rounded-lg bg-slate-50 p-2.5 text-[11px] text-slate-500 dark:bg-slate-800/70 dark:text-slate-400">
            <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0 text-emerald-500" />
            <span>
              本视图严格脱敏，绝不采集或展示原始提示词、源码内容、工具参数或密钥。
            </span>
          </div>
        </aside>
      )}
    </div>
  );
}
