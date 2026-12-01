import { ArrowRight, Coins, Sparkles, TrendingDown } from "lucide-react";
import { formatUsd } from "./Badges";
import type { MetricsSummary, RequestTelemetry } from "../lib/types";

interface SavingsBillCardProps {
  metrics: MetricsSummary;
  requests: RequestTelemetry[];
  compact?: boolean;
  onGoPricing?: () => void;
}

export function SavingsBillCard({
  metrics,
  requests,
  compact = false,
  onGoPricing,
}: SavingsBillCardProps) {
  const tierTotal = metrics.flash_requests + metrics.flagship_requests;
  const flashReqPct =
    tierTotal > 0 ? Math.round((metrics.flash_requests / tierTotal) * 100) : 0;

  let flashTokens = 0;
  let flagshipTokens = 0;
  for (const r of requests) {
    const tokens = (r.usage.input_tokens ?? 0) + (r.usage.output_tokens ?? 0);
    if (r.target_tier === "flash") flashTokens += tokens;
    else if (r.target_tier === "flagship") flagshipTokens += tokens;
  }
  const totalTierTokens = flashTokens + flagshipTokens;
  const flashTokenPct =
    totalTierTokens > 0 ? Math.round((flashTokens / totalTierTokens) * 100) : 0;

  const hasDollarBill =
    metrics.comparable_requests > 0 && metrics.baseline_flagship_cost_usd > 0;
  const actualRatioPct = hasDollarBill
    ? Math.min(
        100,
        Math.max(
          2,
          Math.round(
            (metrics.comparable_actual_cost_usd /
              metrics.baseline_flagship_cost_usd) *
              100,
          ),
        ),
      )
    : 100 - flashReqPct;

  return (
    <div className={`mac-card ${compact ? "p-4" : "p-5"}`}>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-2.5">
          <span className="flex h-8 w-8 items-center justify-center rounded-xl bg-gradient-to-br from-emerald-400 to-teal-600 text-white shadow-sm">
            <Coins className="h-4 w-4" />
          </span>
          <div>
            <h2 className="text-[14px] font-semibold">
              省钱账单（对比全走旗舰）
            </h2>
            <p className="text-[11px] text-stone-500 dark:text-stone-400">
              {hasDollarBill
                ? `基于本次 ${metrics.comparable_requests} 条已定价请求核算，实时对比全走旗舰基线。`
                : "当前模型尚未填写美元单价，先为你统计替旗舰分流掉的请求次数与 Token 占比。"}
            </p>
          </div>
        </div>

        <div className="flex items-center gap-2">
          {hasDollarBill ? (
            <div className="flex items-baseline gap-2 rounded-full border border-emerald-500/25 bg-emerald-500/10 px-3.5 py-1.5 tabular-nums">
              <TrendingDown className="h-3.5 w-3.5 text-emerald-600 dark:text-emerald-400" />
              <span className="text-xs font-medium text-emerald-700 dark:text-emerald-300">
                净省
              </span>
              <span className="text-base font-bold text-emerald-700 dark:text-emerald-300">
                {formatUsd(metrics.estimated_savings_usd)}
              </span>
              {metrics.estimated_savings_pct !== null && (
                <span className="text-xs font-semibold text-emerald-600 dark:text-emerald-400">
                  （省 {metrics.estimated_savings_pct.toFixed(1)}%）
                </span>
              )}
            </div>
          ) : (
            onGoPricing && (
              <button
                type="button"
                onClick={onGoPricing}
                className="mac-btn-secondary !py-1.5 !text-xs"
              >
                去补模型单价，解锁美元账单
                <ArrowRight className="h-3.5 w-3.5" />
              </button>
            )
          )}
        </div>
      </div>

      {hasDollarBill ? (
        <div className="mt-4 space-y-2.5">
          <div>
            <div className="mb-1 flex items-center justify-between text-xs tabular-nums">
              <span className="text-stone-500 dark:text-stone-400">
                如果全部走旗舰模型（基线）
              </span>
              <span className="font-mono font-semibold text-stone-700 dark:text-stone-200">
                {formatUsd(metrics.baseline_flagship_cost_usd)}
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
                {formatUsd(metrics.comparable_actual_cost_usd)}
              </span>
            </div>
            <div className="h-2.5 w-full overflow-hidden rounded-full bg-black/[0.06] dark:bg-white/[0.08]">
              <div
                className="h-full rounded-full bg-gradient-to-r from-emerald-400 to-teal-500 transition-all duration-300"
                style={{ width: `${actualRatioPct}%` }}
              />
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-x-5 gap-y-1 pt-1 text-[11px] tabular-nums text-stone-500 dark:text-stone-400">
            <span>
              轻量档挡掉 <strong className="text-stone-700 dark:text-stone-200">{metrics.flash_requests}</strong> 次旗舰调用（{flashReqPct}%）
            </span>
            {totalTierTokens > 0 && (
              <span>
                轻量档分担 <strong className="text-stone-700 dark:text-stone-200">{flashTokens.toLocaleString()}</strong> Token（{flashTokenPct}%）
              </span>
            )}
            {metrics.no_pricing_requests > 0 && (
              <span className="text-amber-600 dark:text-amber-400">
                另有 {metrics.no_pricing_requests} 条请求未填单价
              </span>
            )}
          </div>
        </div>
      ) : (
        <div className="mt-4 grid grid-cols-1 gap-3 sm:grid-cols-3">
          <div className="rounded-xl border border-black/[0.05] bg-black/[0.02] px-3.5 py-2.5 dark:border-white/[0.06] dark:bg-white/[0.03]">
            <div className="text-[11px] text-stone-500 dark:text-stone-400">
              替旗舰挡掉请求
            </div>
            <div className="mt-1 flex items-baseline gap-1.5 tabular-nums">
              <span className="text-lg font-semibold text-emerald-600 dark:text-emerald-400">
                {metrics.flash_requests} 次
              </span>
              <span className="text-[11px] text-stone-500">
                （占 {flashReqPct}%）
              </span>
            </div>
          </div>

          <div className="rounded-xl border border-black/[0.05] bg-black/[0.02] px-3.5 py-2.5 dark:border-white/[0.06] dark:bg-white/[0.03]">
            <div className="text-[11px] text-stone-500 dark:text-stone-400">
              轻量档分担 Token
            </div>
            <div className="mt-1 flex items-baseline gap-1.5 tabular-nums">
              <span className="text-lg font-semibold text-teal-600 dark:text-teal-400">
                {flashTokens.toLocaleString()}
              </span>
              <span className="text-[11px] text-stone-500">
                （占 {flashTokenPct}%）
              </span>
            </div>
          </div>

          <div className="rounded-xl border border-black/[0.05] bg-black/[0.02] px-3.5 py-2.5 dark:border-white/[0.06] dark:bg-white/[0.03]">
            <div className="flex items-center gap-1 text-[11px] text-stone-500 dark:text-stone-400">
              <Sparkles className="h-3 w-3 text-orange-500" />
              旗舰模型专注高难任务
            </div>
            <div className="mt-1 flex items-baseline gap-1.5 tabular-nums">
              <span className="text-lg font-semibold text-orange-600 dark:text-orange-400">
                {metrics.flagship_requests} 次
              </span>
              <span className="text-[11px] text-stone-500">
                （{flagshipTokens.toLocaleString()} Token）
              </span>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}