import { useEffect, useState } from "react";
import {
  ArrowRight,
  CalendarDays,
  Coins,
  Gauge,
  RotateCcw,
  Sparkles,
  TrendingDown,
  Zap,
} from "lucide-react";
import { formatUsd } from "./Badges";
import type {
  DailyLedgerEntry,
  MetricsSummary,
  RequestTelemetry,
  SavingsLedgerSnapshot,
} from "../lib/types";

interface SavingsBillCardProps {
  metrics: MetricsSummary;
  ledger: SavingsLedgerSnapshot | null;
  requests: RequestTelemetry[];
  mockActive?: boolean;
  compact?: boolean;
  onGoPricing?: () => void;
  onResetLedger?: () => Promise<void>;
}

function formatMs(ms: number): string {
  if (ms >= 1000) return `${(ms / 1000).toFixed(2)}s`;
  return `${Math.round(ms)}ms`;
}

function formatWaitSaved(ms: number): string {
  if (ms < 1000) return `${Math.round(ms)} ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)} 秒`;
  const mins = Math.floor(ms / 60_000);
  const secs = Math.round((ms % 60_000) / 1000);
  return secs > 0 ? `${mins} 分 ${secs} 秒` : `${mins} 分钟`;
}

function formatCompactUsd(val: number): string {
  if (val <= 0) return "$0";
  if (val < 0.01) return `$${val.toFixed(4)}`;
  if (val < 1) return `$${val.toFixed(3)}`;
  return `$${val.toFixed(2)}`;
}

function dayTooltip(entry: DailyLedgerEntry): string {
  const parts = [
    `${entry.date}`,
    `请求 ${entry.total_requests} 次（轻量 ${entry.flash_requests} / 旗舰 ${entry.flagship_requests}）`,
  ];
  if (entry.comparable_requests > 0) {
    const prefix = entry.estimated_only_requests > 0 ? "~" : "";
    const pct =
      entry.estimated_savings_pct !== null
        ? `（省 ${entry.estimated_savings_pct.toFixed(1)}%）`
        : "";
    parts.push(
      `净省 ${prefix}${formatUsd(entry.estimated_savings_usd)}${pct}`,
    );
  }
  if (entry.flash_avg_ttft_ms !== null || entry.flagship_avg_ttft_ms !== null) {
    parts.push(
      `首字 TTFT：轻量 ${entry.flash_avg_ttft_ms !== null ? formatMs(entry.flash_avg_ttft_ms) : "—"} vs 旗舰 ${entry.flagship_avg_ttft_ms !== null ? formatMs(entry.flagship_avg_ttft_ms) : "—"}`,
    );
  }
  return parts.join(" · ");
}

export function SavingsBillCard({
  metrics,
  ledger,
  requests,
  mockActive = false,
  compact = false,
  onGoPricing,
  onResetLedger,
}: SavingsBillCardProps) {
  const [scope, setScope] = useState<"7d" | "session">("7d");
  const [userPickedScope, setUserPickedScope] = useState(false);
  const [confirmReset, setConfirmReset] = useState(false);
  const [resetBusy, setResetBusy] = useState(false);

  // 演示模式下若 7 天真实账本为空且本次运行已有演示流量，自动切到「本次运行」方便预览；
  // 一旦用户手动点过切换，则严格尊重用户选择。
  useEffect(() => {
    if (userPickedScope) return;
    if (
      mockActive &&
      (ledger?.totals.total_requests ?? 0) === 0 &&
      metrics.total_requests > 0
    ) {
      setScope("session");
    } else if (!mockActive && scope === "session") {
      setScope("7d");
    }
  }, [mockActive, ledger?.totals.total_requests, metrics.total_requests, userPickedScope, scope]);

  const viewing7d = scope === "7d" && ledger !== null;
  const active: MetricsSummary = viewing7d ? ledger.totals : metrics;

  const tierTotal = active.flash_requests + active.flagship_requests;
  const flashReqPct =
    tierTotal > 0 ? Math.round((active.flash_requests / tierTotal) * 100) : 0;

  let flashTokens = active.flash_tokens;
  let flagshipTokens = active.flagship_tokens;
  // 兼容旧测试或后端尚未填充 tier tokens 的极端场景
  if (!viewing7d && flashTokens === 0 && flagshipTokens === 0 && requests.length > 0) {
    for (const r of requests) {
      const tokens = (r.usage.input_tokens ?? 0) + (r.usage.output_tokens ?? 0);
      if (r.target_tier === "flash") flashTokens += tokens;
      else if (r.target_tier === "flagship") flagshipTokens += tokens;
    }
  }
  const totalTierTokens = flashTokens + flagshipTokens;
  const flashTokenPct =
    totalTierTokens > 0 ? Math.round((flashTokens / totalTierTokens) * 100) : 0;

  const hasDollarBill =
    active.comparable_requests > 0 && active.baseline_flagship_cost_usd > 0;
  const hasEstimatedFallback = active.estimated_only_requests > 0;
  const actualRatioPct = hasDollarBill
    ? Math.min(
        100,
        Math.max(
          2,
          Math.round(
            (active.comparable_actual_cost_usd /
              active.baseline_flagship_cost_usd) *
              100,
          ),
        ),
      )
    : 100 - flashReqPct;

  // TTFT Speedup metrics
  const flashTtft = active.flash_avg_ttft_ms;
  const flagshipTtft = active.flagship_avg_ttft_ms;
  const hasSpeedComparison = flashTtft !== null && flagshipTtft !== null;
  const savedPerFlash = active.ttft_saved_per_flash_ms;
  const speedupRatio = active.ttft_speedup_ratio;
  const totalWaitSaved = active.estimated_total_ttft_saved_ms;
  const maxTtft = hasSpeedComparison
    ? Math.max(flashTtft, flagshipTtft, 1)
    : 1;
  const flashBarPct = hasSpeedComparison
    ? Math.max(6, Math.round((flashTtft / maxTtft) * 100))
    : 0;
  const flagshipBarPct = hasSpeedComparison
    ? Math.max(6, Math.round((flagshipTtft / maxTtft) * 100))
    : 0;

  // 7-day bar chart series
  const daily = ledger?.daily ?? [];
  const chartUsesUsd = daily.some((d) => d.estimated_savings_usd > 0);
  const maxDailyMetric = daily.reduce((acc, d) => {
    const v = chartUsesUsd ? Math.max(0, d.estimated_savings_usd) : d.flash_requests;
    return v > acc ? v : acc;
  }, 0);

  const handleConfirmReset = async () => {
    if (!onResetLedger) return;
    setResetBusy(true);
    try {
      await onResetLedger();
      setConfirmReset(false);
    } finally {
      setResetBusy(false);
    }
  };

  return (
    <div className={`mac-card ${compact ? "p-4" : "p-5"}`}>
      {/* Header */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-2.5">
          <span className="flex h-8 w-8 items-center justify-center rounded-xl bg-gradient-to-br from-emerald-400 to-teal-600 text-white shadow-sm">
            <Coins className="h-4 w-4" />
          </span>
          <div>
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="text-[14px] font-semibold">
                省钱与提速账本
              </h2>
              {viewing7d && ledger.persisted && (
                <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/10 px-2 py-0.5 text-[10px] font-medium text-emerald-700 dark:text-emerald-300">
                  <CalendarDays className="h-3 w-3" />
                  本地持久化 · 重启保留
                </span>
              )}
            </div>
            <p className="text-[11px] text-stone-500 dark:text-stone-400">
              {viewing7d
                ? active.total_requests > 0
                  ? hasDollarBill
                    ? `近 ${ledger.window_days} 天活跃 ${ledger.active_days} 天，基于 ${active.comparable_requests} 条已定价请求核算省钱与首字提速。`
                    : `近 ${ledger.window_days} 天活跃 ${ledger.active_days} 天，共 ${active.total_requests} 条请求；补全模型单价后解锁美元账单。`
                  : `自动按日累计近 ${ledger.window_days} 天省钱金额与首字提速对比，关闭重启不丢数据。`
                : hasDollarBill
                  ? `本次运行 ${active.comparable_requests} 条已定价请求实时核算，对比全走旗舰基线。`
                  : "当前模型尚未填写美元单价，先统计替旗舰分流的请求次数、Token 与首字提速。"}
            </p>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {/* Scope Switcher */}
          <div className="inline-flex rounded-xl bg-black/[0.05] p-0.5 text-[11px] dark:bg-white/[0.08]">
            <button
              type="button"
              onClick={() => {
                setUserPickedScope(true);
                setScope("7d");
                setConfirmReset(false);
              }}
              className={`rounded-lg px-2.5 py-1 font-medium transition-all ${
                scope === "7d"
                  ? "bg-white text-emerald-700 shadow-sm dark:bg-[#3a3532] dark:text-emerald-300"
                  : "text-stone-600 hover:text-stone-900 dark:text-stone-300 dark:hover:text-white"
              }`}
            >
              近 7 天
            </button>
            <button
              type="button"
              onClick={() => {
                setUserPickedScope(true);
                setScope("session");
                setConfirmReset(false);
              }}
              className={`rounded-lg px-2.5 py-1 font-medium transition-all ${
                scope === "session"
                  ? "bg-white text-emerald-700 shadow-sm dark:bg-[#3a3532] dark:text-emerald-300"
                  : "text-stone-600 hover:text-stone-900 dark:text-stone-300 dark:hover:text-white"
              }`}
            >
              本次运行
            </button>
          </div>

          {!compact &&
            viewing7d &&
            ledger.totals.total_requests > 0 &&
            onResetLedger &&
            (confirmReset ? (
              <div className="flex items-center gap-1.5 text-[11px]">
                <button
                  type="button"
                  disabled={resetBusy}
                  onClick={() => void handleConfirmReset()}
                  className="rounded-lg bg-rose-500 px-2.5 py-1 font-medium text-white hover:bg-rose-600 disabled:opacity-50"
                >
                  {resetBusy ? "清空中…" : "确认清空"}
                </button>
                <button
                  type="button"
                  disabled={resetBusy}
                  onClick={() => setConfirmReset(false)}
                  className="rounded-lg px-2 py-1 text-stone-500 hover:bg-black/[0.05] dark:text-stone-300 dark:hover:bg-white/[0.08]"
                >
                  取消
                </button>
              </div>
            ) : (
              <button
                type="button"
                onClick={() => setConfirmReset(true)}
                title="清空持久化 7 天账本"
                className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-[11px] text-stone-400 transition-colors hover:bg-black/[0.04] hover:text-stone-700 dark:hover:bg-white/[0.08] dark:hover:text-stone-200"
              >
                <RotateCcw className="h-3 w-3" />
                清空账本
              </button>
            ))}
        </div>
      </div>

      {mockActive && viewing7d && (
        <div className="mt-3 rounded-xl border border-purple-500/20 bg-purple-500/[0.07] px-3 py-1.5 text-[11px] text-purple-800 dark:text-purple-200">
          当前处于离线演示模式：模拟请求仅计入「本次运行」，不会写入真实 7 天持久化账本。
        </div>
      )}

      {/* Two Value Pillars: Savings + First-Token Speedup */}
      <div
        className={`mt-4 grid grid-cols-1 gap-4 ${compact ? "lg:grid-cols-12" : "lg:grid-cols-12"}`}
      >
        {/* Pillar 1: Cost Savings */}
        <div className="flex flex-col justify-between lg:col-span-7">
          {hasDollarBill ? (
            <div className="space-y-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="text-xs font-medium text-stone-600 dark:text-stone-300">
                  费用对比（全走旗舰 vs 智能分流）
                </span>
                <div className="flex items-baseline gap-1.5 rounded-full border border-emerald-500/25 bg-emerald-500/10 px-3 py-1 tabular-nums">
                  <TrendingDown className="h-3.5 w-3.5 text-emerald-600 dark:text-emerald-400" />
                  <span className="text-[11px] font-medium text-emerald-700 dark:text-emerald-300">
                    净省
                  </span>
                  <span className="text-sm font-bold text-emerald-700 dark:text-emerald-300">
                    {hasEstimatedFallback ? "~" : ""}
                    {formatUsd(active.estimated_savings_usd)}
                  </span>
                  {active.estimated_savings_pct !== null && (
                    <span className="text-[11px] font-semibold text-emerald-600 dark:text-emerald-400">
                      （省 {active.estimated_savings_pct.toFixed(1)}%）
                    </span>
                  )}
                </div>
              </div>

              <div className="space-y-2">
                <div>
                  <div className="mb-1 flex items-center justify-between text-xs tabular-nums">
                    <span className="text-stone-500 dark:text-stone-400">
                      如果全部走旗舰模型（基线）
                    </span>
                    <span className="font-mono font-semibold text-stone-700 dark:text-stone-200">
                      {formatUsd(active.baseline_flagship_cost_usd)}
                    </span>
                  </div>
                  <div className="h-2.5 w-full overflow-hidden rounded-full bg-black/[0.06] dark:bg-white/[0.08]">
                    <div className="h-full w-full rounded-full bg-gradient-to-r from-orange-400/85 to-rose-400/85" />
                  </div>
                </div>

                <div>
                  <div className="mb-1 flex items-center justify-between text-xs tabular-nums">
                    <span className="font-medium text-emerald-700 dark:text-emerald-300">
                      经过 RosterCast 智能分流实付
                    </span>
                    <span className="font-mono font-semibold text-emerald-700 dark:text-emerald-300">
                      {hasEstimatedFallback ? "~" : ""}
                      {formatUsd(active.comparable_actual_cost_usd)}
                    </span>
                  </div>
                  <div className="h-2.5 w-full overflow-hidden rounded-full bg-black/[0.06] dark:bg-white/[0.08]">
                    <div
                      className="h-full rounded-full bg-gradient-to-r from-emerald-400 to-teal-500 transition-all duration-300"
                      style={{ width: `${actualRatioPct}%` }}
                    />
                  </div>
                </div>
              </div>

              <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-[11px] tabular-nums text-stone-500 dark:text-stone-400">
                <span>
                  轻量挡掉{" "}
                  <strong className="text-stone-700 dark:text-stone-200">
                    {active.flash_requests}
                  </strong>{" "}
                  次（{flashReqPct}%）
                </span>
                {totalTierTokens > 0 && (
                  <span>
                    轻量分担{" "}
                    <strong className="text-stone-700 dark:text-stone-200">
                      {flashTokens.toLocaleString()}
                    </strong>{" "}
                    Token（{flashTokenPct}%）
                  </span>
                )}
                {(active.total_cache_read_tokens ?? 0) > 0 && (
                  <span
                    className="text-teal-700 dark:text-teal-300"
                    title={`Prompt Cache 命中 ${(active.total_cache_read_tokens ?? 0).toLocaleString()} Token，缓存写入 ${(active.total_cache_creation_tokens ?? 0).toLocaleString()} Token，已按缓存折扣单价核算`}
                  >
                    缓存命中{" "}
                    <strong>
                      {(active.total_cache_read_tokens ?? 0).toLocaleString()}
                    </strong>{" "}
                    Token
                    {active.total_input_tokens > 0
                      ? `（${Math.round(((active.total_cache_read_tokens ?? 0) / active.total_input_tokens) * 100)}%）`
                      : ""}
                  </span>
                )}
                {hasEstimatedFallback && (
                  <span
                    className="text-sky-700 dark:text-sky-300"
                    title="部分上游流式响应未返回 usage，已用本地 UTF-8 字节兜底估算"
                  >
                    含 {active.estimated_only_requests} 条本地估算 (~)
                  </span>
                )}
                {active.no_pricing_requests > 0 && (
                  <span className="text-amber-600 dark:text-amber-400">
                    另有 {active.no_pricing_requests} 条未填单价
                  </span>
                )}
              </div>
            </div>
          ) : (
            <div className="space-y-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="text-xs font-medium text-stone-600 dark:text-stone-300">
                  轻量分流概况
                </span>
                {onGoPricing && (
                  <button
                    type="button"
                    onClick={onGoPricing}
                    className="mac-btn-secondary !py-1 !text-[11px]"
                  >
                    去补模型单价，解锁美元账单
                    <ArrowRight className="h-3 w-3" />
                  </button>
                )}
              </div>
              <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
                <div className="mac-inset px-3 py-2.5">
                  <div className="text-[11px] text-stone-500 dark:text-stone-400">
                    替旗舰挡掉请求
                  </div>
                  <div className="mt-1 flex items-baseline gap-1.5 tabular-nums">
                    <span className="text-base font-semibold text-emerald-600 dark:text-emerald-400">
                      {active.flash_requests} 次
                    </span>
                    <span className="text-[11px] text-stone-500">
                      （{flashReqPct}%）
                    </span>
                  </div>
                </div>

                <div className="mac-inset px-3 py-2.5">
                  <div className="text-[11px] text-stone-500 dark:text-stone-400">
                    轻量档分担 Token
                  </div>
                  <div className="mt-1 flex items-baseline gap-1.5 tabular-nums">
                    <span className="text-base font-semibold text-teal-600 dark:text-teal-400">
                      {flashTokens.toLocaleString()}
                    </span>
                    <span className="text-[11px] text-stone-500">
                      （{flashTokenPct}%）
                    </span>
                  </div>
                </div>

                <div className="mac-inset px-3 py-2.5">
                  <div className="flex items-center gap-1 text-[11px] text-stone-500 dark:text-stone-400">
                    <Sparkles className="h-3 w-3 text-orange-500" />
                    旗舰专注高难
                  </div>
                  <div className="mt-1 flex items-baseline gap-1.5 tabular-nums">
                    <span className="text-base font-semibold text-orange-600 dark:text-orange-400">
                      {active.flagship_requests} 次
                    </span>
                    <span className="text-[11px] text-stone-500">
                      （{flagshipTokens.toLocaleString()}）
                    </span>
                  </div>
                </div>
              </div>
            </div>
          )}
        </div>

        {/* Pillar 2: TTFT Speedup Comparison */}
        <div className="mac-inset flex flex-col justify-between p-3.5 lg:col-span-5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-1.5 text-xs font-semibold text-stone-700 dark:text-stone-200">
              <Zap className="h-3.5 w-3.5 text-sky-500" />
              <span>首字提速对比（平均 TTFT）</span>
            </div>
            {hasSpeedComparison &&
              savedPerFlash !== null &&
              savedPerFlash > 0 && (
                <span className="inline-flex items-center gap-1 rounded-full bg-sky-500/12 px-2 py-0.5 text-[11px] font-semibold tabular-nums text-sky-700 dark:text-sky-300">
                  {speedupRatio !== null && speedupRatio >= 1.05
                    ? `快 ${speedupRatio.toFixed(1)}x`
                    : `省 ${formatMs(savedPerFlash)}`}
                </span>
              )}
          </div>

          {hasSpeedComparison ? (
            <div className="mt-2.5 space-y-2">
              <div>
                <div className="mb-1 flex items-center justify-between text-[11px] tabular-nums">
                  <span className="font-medium text-emerald-700 dark:text-emerald-300">
                    轻量档（{active.flash_ttft_samples} 次）
                  </span>
                  <span className="font-mono font-semibold text-emerald-700 dark:text-emerald-300">
                    {formatMs(flashTtft)}
                  </span>
                </div>
                <div className="h-2 w-full overflow-hidden rounded-full bg-black/[0.06] dark:bg-white/[0.08]">
                  <div
                    className="h-full rounded-full bg-gradient-to-r from-sky-400 to-emerald-400 transition-all duration-300"
                    style={{ width: `${flashBarPct}%` }}
                  />
                </div>
              </div>

              <div>
                <div className="mb-1 flex items-center justify-between text-[11px] tabular-nums">
                  <span className="text-stone-500 dark:text-stone-400">
                    旗舰档（{active.flagship_ttft_samples} 次）
                  </span>
                  <span className="font-mono font-semibold text-stone-700 dark:text-stone-200">
                    {formatMs(flagshipTtft)}
                  </span>
                </div>
                <div className="h-2 w-full overflow-hidden rounded-full bg-black/[0.06] dark:bg-white/[0.08]">
                  <div
                    className="h-full rounded-full bg-gradient-to-r from-orange-400/85 to-rose-400/85 transition-all duration-300"
                    style={{ width: `${flagshipBarPct}%` }}
                  />
                </div>
              </div>

              <div className="pt-1 text-[11px] tabular-nums text-stone-500 dark:text-stone-400">
                {savedPerFlash !== null &&
                savedPerFlash > 0 &&
                totalWaitSaved !== null ? (
                  <span>
                    平均每次少等{" "}
                    <strong className="text-sky-700 dark:text-sky-300">
                      {formatMs(savedPerFlash)}
                    </strong>
                    ，累计少等{" "}
                    <strong className="text-sky-700 dark:text-sky-300">
                      {formatWaitSaved(totalWaitSaved)}
                    </strong>
                  </span>
                ) : (
                  <span>当前窗口轻量与旗舰首字响应时间接近，持续采样对比中。</span>
                )}
              </div>
            </div>
          ) : flashTtft !== null || flagshipTtft !== null ? (
            <div className="mt-2.5 space-y-1.5 text-[11px] text-stone-500 dark:text-stone-400">
              <div className="flex items-center justify-between tabular-nums">
                <span>
                  {flashTtft !== null
                    ? `已测轻量档平均 TTFT（${active.flash_ttft_samples} 次）`
                    : `已测旗舰档平均 TTFT（${active.flagship_ttft_samples} 次）`}
                </span>
                <span className="font-mono text-xs font-semibold text-stone-700 dark:text-stone-200">
                  {formatMs((flashTtft ?? flagshipTtft)!)}
                </span>
              </div>
              <p className="leading-relaxed text-stone-400 dark:text-stone-500">
                等待另一档位完成至少 1 次流式请求后，自动计算首字提速倍数。
              </p>
            </div>
          ) : (
            <div className="mt-2.5 flex items-center gap-2 text-[11px] leading-relaxed text-stone-400 dark:text-stone-500">
              <Gauge className="h-4 w-4 shrink-0 text-stone-400" />
              <span>
                完成轻量与旗舰流式请求后，自动对比平均首字延迟（TTFT）与累计省下的等待时间。
              </span>
            </div>
          )}
        </div>
      </div>

      {/* 7-Day Trend Bar Chart (Full view on Dashboard) */}
      {!compact && viewing7d && daily.length > 0 && (
        <div className="mt-4 border-t border-black/[0.06] pt-3.5 dark:border-white/[0.08]">
          <div className="mb-2.5 flex flex-wrap items-center justify-between gap-2 text-[11px]">
            <span className="font-medium text-stone-600 dark:text-stone-300">
              {chartUsesUsd
                ? "近 7 天每日净省趋势（USD）"
                : "近 7 天每日轻量分流趋势（次）"}
            </span>
            <span className="tabular-nums text-stone-400 dark:text-stone-500">
              共 {active.total_requests} 次请求 · 悬停柱条查看当日省钱与 TTFT 详情
            </span>
          </div>

          <div className="grid grid-cols-7 gap-2">
            {daily.map((day, idx) => {
              const rawVal = chartUsesUsd
                ? Math.max(0, day.estimated_savings_usd)
                : day.flash_requests;
              const pct =
                maxDailyMetric > 0 && rawVal > 0
                  ? Math.max(10, Math.round((rawVal / maxDailyMetric) * 100))
                  : 0;
              const isToday = idx === daily.length - 1;
              return (
                <div
                  key={day.date}
                  title={dayTooltip(day)}
                  className="group flex flex-col items-center gap-1"
                >
                  <span className="h-3.5 font-mono text-[10px] tabular-nums text-stone-500 dark:text-stone-400">
                    {rawVal > 0
                      ? chartUsesUsd
                        ? formatCompactUsd(rawVal)
                        : `${rawVal}`
                      : ""}
                  </span>
                  <div className="flex h-14 w-full items-end rounded-lg bg-black/[0.03] p-1 dark:bg-white/[0.04]">
                    <div
                      className={`w-full rounded-md transition-all duration-300 ${
                        rawVal > 0
                          ? isToday
                            ? "bg-gradient-to-t from-emerald-500 to-teal-400 shadow-sm"
                            : "bg-gradient-to-t from-emerald-400/75 to-teal-400/75 group-hover:from-emerald-500 group-hover:to-teal-400"
                          : "bg-transparent"
                      }`}
                      style={{ height: rawVal > 0 ? `${pct}%` : "2px" }}
                    />
                  </div>
                  <span
                    className={`font-mono text-[10px] tabular-nums ${
                      isToday
                        ? "font-semibold text-emerald-700 dark:text-emerald-300"
                        : "text-stone-400 dark:text-stone-500"
                    }`}
                  >
                    {isToday ? "今天" : day.label}
                  </span>
                </div>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}
