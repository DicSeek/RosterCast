import { useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  FlaskConical,
  Gauge,
  Play,
  Sparkles,
  Zap,
} from "lucide-react";
import { formatUsd, TierBadge } from "../components/Badges";
import { SavingsBillCard } from "../components/SavingsBillCard";
import { api } from "../lib/tauri";
import { detectRoutingPreset } from "../lib/routingPresets";
import { routingReasonLabel } from "../lib/routingReason";
import type {
  Config,
  GatewayStatus,
  MetricsSummary,
  MockDemoStatus,
  PreviewRouteResult,
  Protocol,
  RequestTelemetry,
  RuntimeModeOverride,
  SavingsLedgerSnapshot,
} from "../lib/types";

interface DashboardPageProps {
  config: Config | null;
  status: GatewayStatus;
  metrics: MetricsSummary;
  ledger: SavingsLedgerSnapshot | null;
  requests: RequestTelemetry[];
  mockStatus: MockDemoStatus;
  onChangeMode: (mode: RuntimeModeOverride) => Promise<void>;
  onChangeAutoTarget: (target: string) => Promise<void>;
  onStartMock: () => Promise<void>;
  onStopMock: () => Promise<void>;
  onGoPricing: () => void;
  onGoSettings: () => void;
  onResetLedger: () => Promise<void>;
  mockBusy: boolean;
}

const PRESETS = [
  {
    label: "润色文字 (简单 → Flash)",
    text: "请帮我润色下面这段发布说明，使语气更专业：\n本次更新修复了配置校验问题，服务启动更稳定。",
    toolErr: false,
  },
  {
    label: "跨模块排错 (复杂 → 旗舰)",
    text: "Diagnose this intermittent race condition across the session store and worker pool and design a safe refactor.",
    toolErr: false,
  },
  {
    label: "工具失败重规划 (→ 旗舰)",
    text: "格式化这段输出",
    toolErr: true,
  },
  {
    label: "模糊短指令 (→ 旗舰)",
    text: "继续",
    toolErr: false,
  },
];

export function DashboardPage({
  config,
  status,
  metrics,
  ledger,
  requests,
  mockStatus,
  onChangeMode,
  onChangeAutoTarget,
  onStartMock,
  onStopMock,
  onGoPricing,
  onGoSettings,
  onResetLedger,
  mockBusy,
}: DashboardPageProps) {
  const [protocol, setProtocol] = useState<Protocol>("responses");
  const [requestedModel, setRequestedModel] = useState("auto");
  const [userText, setUserText] = useState(PRESETS[0].text);
  const [simulateToolError, setSimulateToolError] = useState(false);
  const [requireImages, setRequireImages] = useState(false);
  const [requireStructured, setRequireStructured] = useState(false);
  const [preview, setPreview] = useState<PreviewRouteResult | null>(null);
  const [previewBusy, setPreviewBusy] = useState(false);
  const [controlBusy, setControlBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const previewSequence = useRef(0);
  const autoTarget = status.auto_route_target ?? "auto";
  const groups = config?.route_groups ?? [];
  const activeGroup = groups.find((group) => `route/${group.id}` === autoTarget && group.enabled);
  const previewTarget = requestedModel === "auto" ? autoTarget : requestedModel;
  const previewGroup = groups.find((group) => `route/${group.id}` === previewTarget);

  useEffect(() => {
    previewSequence.current += 1;
    setPreview(null);
    setPreviewBusy(false);
    return () => { previewSequence.current += 1; };
  }, [config, autoTarget, status.mode_override, requestedModel, protocol, userText, simulateToolError, requireImages, requireStructured]);

  const changeControl = async (change: () => Promise<void>) => {
    setControlBusy(true);
    setError(null);
    try { await change(); }
    catch (error) { setError(error instanceof Error ? error.message : String(error)); }
    finally { setControlBusy(false); }
  };

  const tierTotal = metrics.flash_requests + metrics.flagship_requests;
  const flashPct =
    tierTotal > 0 ? Math.round((metrics.flash_requests / tierTotal) * 100) : 0;
  const flagshipPct = tierTotal > 0 ? 100 - flashPct : 0;

  const handleRunPreview = async () => {
    const sequence = ++previewSequence.current;
    setPreviewBusy(true);
    setError(null);
    try {
      const res = await api.previewRouteDecision({
        protocol,
        requested_model: requestedModel,
        user_text: userText,
        prior_user_texts: [],
        simulate_tool_error: simulateToolError,
        require_images: requireImages,
        require_structured_output: requireStructured,
      });
      if (sequence === previewSequence.current) setPreview(res);
    } catch (error) {
      if (sequence === previewSequence.current) setError(error instanceof Error ? error.message : String(error));
    } finally {
      if (sequence === previewSequence.current) setPreviewBusy(false);
    }
  };

  return (
    <div className="mx-auto max-w-6xl space-y-5">
      {error && <div role="alert" className="rounded-2xl border border-rose-500/25 bg-rose-500/10 p-3.5 text-xs text-rose-800 dark:text-rose-200">{error}</div>}
      {/* Top Status & Offline Demo Card */}
      <div className="mac-card flex flex-wrap items-center justify-between gap-4 px-5 py-4">
        <div className="space-y-1.5">
          <div className="flex items-center gap-2 text-[14px] font-semibold">
            <Gauge className="h-4 w-4 text-[#007aff] dark:text-[#0a84ff]" />
            <span>本机服务状态</span>
          </div>
          <div className="flex flex-wrap items-center gap-3 text-xs text-slate-500 dark:text-slate-400">
            <span>
              监听：
              <code className="rounded-md bg-black/[0.04] px-1.5 py-0.5 font-mono text-slate-800 dark:bg-white/[0.07] dark:text-slate-200">
                {status.listen_addr ?? status.configured_listen}
              </code>
            </span>
            <span>
              Responses：
              <strong
                className={
                  status.responses_enabled
                    ? "text-emerald-600 dark:text-emerald-400"
                    : "text-slate-400"
                }
              >
                {status.responses_enabled ? "已开启" : "已关闭"}
              </strong>
            </span>
            <span>
              Messages：
              <strong
                className={
                  status.messages_enabled
                    ? "text-emerald-600 dark:text-emerald-400"
                    : "text-slate-400"
                }
              >
                {status.messages_enabled ? "已开启" : "已关闭"}
              </strong>
            </span>
            {status.uptime_secs !== null && (
              <span className="tabular-nums">运行 {status.uptime_secs}s</span>
            )}
          </div>
          {status.last_error && (
            <div className="mt-1 rounded-lg bg-rose-500/10 px-2.5 py-1 text-xs text-rose-700 dark:text-rose-300">
              最近错误：{status.last_error}
            </div>
          )}
        </div>

        <div className="flex items-center gap-2">
          {mockStatus.active ? (
            <div className="flex items-center gap-3">
              <div className="text-right text-xs">
                <div className="font-medium text-purple-700 dark:text-purple-300">
                  演示模式运行中
                </div>
                <div className="font-mono text-[11px] text-slate-500">
                  令牌：{mockStatus.demo_token_hint}
                </div>
              </div>
              <button
                type="button"
                disabled={mockBusy}
                onClick={onStopMock}
                className="rounded-full border border-purple-500/30 bg-purple-500/10 px-3.5 py-1.5 text-xs font-medium text-purple-700 hover:bg-purple-500/20 dark:text-purple-200"
              >
                退出演示
              </button>
            </div>
          ) : (
            <button
              type="button"
              disabled={mockBusy}
              onClick={onStartMock}
              className="mac-btn-secondary"
            >
              <FlaskConical className="h-3.5 w-3.5 text-purple-600 dark:text-purple-400" />
              {mockBusy ? "启动中..." : "离线演示模式"}
            </button>
          )}
        </div>
      </div>

      {/* Runtime Mode Override */}
      <div className="mac-card p-5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h2 className="text-[14px] font-semibold">默认分流模式</h2>
            <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
              决定客户端请求 <code className="font-mono">auto</code> 时走哪套策略，立即生效且不改客户端配置。
            </p>
          </div>
          <label className="flex flex-wrap items-center gap-2 text-xs">
            <span className="text-slate-500 dark:text-slate-400">目标</span>
            <select aria-label="全局 auto 路由目标" value={autoTarget} disabled={controlBusy || !config}
              onChange={(event) => void changeControl(() => onChangeAutoTarget(event.target.value))}
              className="mac-input !w-auto">
              <option value="auto">基础自动分流（auto）</option>
              {autoTarget !== "auto" && !activeGroup && <option value={autoTarget}>目标已停用：{autoTarget}</option>}
              {groups.filter((group) => group.enabled).map((group) => <option key={group.id} value={`route/${group.id}`}>{group.name}（route/{group.id}）</option>)}
            </select>
          </label>
          {autoTarget === "auto" && <div className="inline-flex flex-wrap rounded-xl bg-black/[0.05] p-1 dark:bg-white/[0.07]">
            {(
              [
                { id: "auto", label: "自动分流" },
                { id: "force_flash", label: "强制轻量" },
                { id: "force_flagship", label: "强制旗舰" },
              ] as { id: RuntimeModeOverride; label: string }[]
            ).map((opt) => {
              const active = status.mode_override === opt.id;
              return (
                <button
                  key={opt.id}
                  type="button"
                  disabled={controlBusy}
                  onClick={() => void changeControl(() => onChangeMode(opt.id))}
                  className={`rounded-lg px-3 py-1.5 text-xs font-medium transition-all ${
                    active
                      ? opt.id === "auto"
                        ? "bg-white text-[#007aff] shadow-sm dark:bg-[#3a3a3c] dark:text-[#64d2ff]"
                        : "bg-amber-500 text-white shadow-sm"
                      : "text-slate-600 hover:text-[#1d1d1f] dark:text-slate-300 dark:hover:text-white"
                  }`}
                >
                  {opt.label}
                </button>
              );
            })}
          </div>}
        </div>
        {activeGroup && (
          <div className="mt-3 text-xs text-slate-500 dark:text-slate-400">
            当前生效：<strong>{activeGroup.name}</strong>（<code className="font-mono">route/{activeGroup.id}</code>）{activeGroup.classifier?.enabled ? " · 已开启远程分类器" : " · 纯本地分流"}
          </div>
        )}

        {autoTarget === "auto" && config && (
          <div className="mt-3 flex flex-wrap items-center justify-between gap-2 border-t border-black/[0.05] pt-2.5 text-xs text-stone-500 dark:border-white/[0.07] dark:text-stone-400">
            <span>
              当前场景预设：
              <strong className="ml-1 text-stone-800 dark:text-stone-100">
                {detectRoutingPreset(config.routing)?.name ?? "自定义高级组合"}
              </strong>
              <span className="ml-2 text-[11px] text-stone-400 dark:text-stone-500">
                {detectRoutingPreset(config.routing)?.summary ??
                  "已在设置页开启自定义分流或实验性选项"}
              </span>
            </span>
            <button
              type="button"
              onClick={onGoSettings}
              className="text-[11px] font-medium text-[#ff6b4a] hover:underline dark:text-[#fb923c]"
            >
              切换场景预设 →
            </button>
          </div>
        )}

        {autoTarget === "auto" && status.mode_override !== "auto" && (
          <div className="mt-3 flex items-center gap-2 rounded-xl border border-amber-500/25 bg-amber-500/10 px-3.5 py-2 text-xs text-amber-800 dark:text-amber-200">
            <AlertTriangle className="h-4 w-4 shrink-0" />
            <span>
              当前为<strong>{status.mode_override === "force_flash" ? "临时强制轻量" : "临时强制旗舰"}</strong>模式，调试完记得切回「自动分流」。
            </span>
          </div>
        )}
      </div>

      {/* Metrics Cards */}
      <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4">
        <div className="mac-card p-5">
          <div className="flex items-center justify-between">
            <span className="text-xs font-medium text-stone-500 dark:text-stone-400">
              本次总请求
            </span>
            <span className="flex h-7 w-7 items-center justify-center rounded-lg bg-gradient-to-br from-[#38bdf8] to-[#2563eb] text-white shadow-sm">
              <Gauge className="h-3.5 w-3.5" />
            </span>
          </div>
          <div className="mt-2 text-2xl font-semibold tracking-tight tabular-nums">
            {metrics.total_requests}
          </div>
          <div className="mt-2 flex gap-3 text-[11px] tabular-nums text-stone-500 dark:text-stone-400">
            <span>成功 {metrics.completed_requests}</span>
            <span>拦截 {metrics.rejected_requests}</span>
            <span>失败 {metrics.failed_requests}</span>
          </div>
        </div>

        <div className="mac-card p-5">
          <div className="flex items-center justify-between">
            <span className="text-xs font-medium text-stone-500 dark:text-stone-400">
              轻量 vs 旗舰占比
            </span>
            <span className="flex h-7 w-7 items-center justify-center rounded-lg bg-gradient-to-br from-[#ff7e5f] to-[#f43f5e] text-white shadow-sm">
              <Zap className="h-3.5 w-3.5" />
            </span>
          </div>
          <div className="mt-2 flex items-baseline justify-between tabular-nums">
            <span className="text-lg font-semibold text-emerald-600 dark:text-emerald-400">
              轻量 {flashPct}%
            </span>
            <span className="text-sm font-semibold text-orange-600 dark:text-orange-400">
              旗舰 {flagshipPct}%
            </span>
          </div>
          <div className="mt-2.5 flex h-2 w-full overflow-hidden rounded-full bg-black/[0.06] dark:bg-white/[0.08]">
            <div
              className="bg-gradient-to-r from-emerald-400 to-teal-500 transition-all"
              style={{ width: `${flashPct}%` }}
            />
            <div
              className="bg-gradient-to-r from-orange-400 to-rose-500 transition-all"
              style={{ width: `${flagshipPct}%` }}
            />
          </div>
          <div className="mt-2 flex justify-between text-[11px] tabular-nums text-stone-500 dark:text-stone-400">
            <span>轻量 {metrics.flash_requests} 次</span>
            <span>旗舰 {metrics.flagship_requests} 次</span>
          </div>
        </div>

        <div className="mac-card p-5">
          <div className="flex items-center justify-between">
            <span className="text-xs font-medium text-stone-500 dark:text-stone-400">
              累计 Token
            </span>
            <span className="flex h-7 w-7 items-center justify-center rounded-lg bg-gradient-to-br from-[#a855f7] to-[#6366f1] text-white shadow-sm">
              <Sparkles className="h-3.5 w-3.5" />
            </span>
          </div>
          <div className="mt-2 text-2xl font-semibold tracking-tight tabular-nums">
            {(
              metrics.total_input_tokens + metrics.total_output_tokens
            ).toLocaleString()}
          </div>
          <div className="mt-2 flex gap-3 text-[11px] tabular-nums text-stone-500 dark:text-stone-400">
            <span>输入 {metrics.total_input_tokens.toLocaleString()}</span>
            <span>输出 {metrics.total_output_tokens.toLocaleString()}</span>
          </div>
        </div>

        <div className="mac-card p-5">
          <div className="flex items-center justify-between">
            <span className="text-xs font-medium text-stone-500 dark:text-stone-400">
              估算节省（对比全旗舰）
            </span>
            <span className="flex h-7 w-7 items-center justify-center rounded-lg bg-gradient-to-br from-[#34d399] to-[#059669] text-white shadow-sm">
              <FlaskConical className="h-3.5 w-3.5" />
            </span>
          </div>
          <div className="mt-2 flex items-baseline gap-2 tabular-nums">
            <span className="text-2xl font-semibold tracking-tight text-emerald-600 dark:text-emerald-400">
              {metrics.comparable_requests > 0
                ? formatUsd(metrics.estimated_savings_usd)
                : "—"}
            </span>
            {metrics.estimated_savings_pct !== null && (
              <span className="rounded-full bg-emerald-500/12 px-2 py-0.5 text-xs font-medium text-emerald-700 dark:text-emerald-300">
                省 {metrics.estimated_savings_pct.toFixed(1)}%
              </span>
            )}
          </div>
          <div className="mt-2 text-[11px] tabular-nums text-slate-500 dark:text-slate-400">
            实测费用 {formatUsd(metrics.total_actual_cost_usd)}
            {metrics.cost_has_unknowns && (
              <span className="ml-1.5 text-amber-600 dark:text-amber-400">
                （部分未定价）
              </span>
            )}
          </div>
        </div>
      </div>

      {/* Visual 7-Day Savings & Speedup Ledger */}
      <SavingsBillCard
        metrics={metrics}
        ledger={ledger}
        requests={requests}
        mockActive={mockStatus.active}
        onGoPricing={onGoPricing}
        onResetLedger={onResetLedger}
      />

      {/* Quick Route Decision Previewer */}
      <div className="mac-card p-5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h2 className="flex items-center gap-2 text-[14px] font-semibold">
              <Sparkles className="h-4 w-4 text-orange-500" />
              试试会分给谁
            </h2>
            <p className="mt-0.5 text-xs text-stone-500 dark:text-stone-400">
              随便输入一句提问，马上看软件会派给哪个模型（纯本地测试，不花钱）。
            </p>
          </div>
          <div className="flex flex-wrap gap-1.5">
            {PRESETS.map((p) => (
              <button
                key={p.label}
                type="button"
                onClick={() => {
                  setUserText(p.text);
                  setSimulateToolError(p.toolErr);
                }}
                className="rounded-full border border-black/[0.08] bg-black/[0.02] px-2.5 py-1 text-[11px] font-medium text-slate-600 transition-colors hover:bg-black/[0.05] dark:border-white/[0.1] dark:bg-white/[0.04] dark:text-slate-300 dark:hover:bg-white/[0.08]"
              >
                {p.label}
              </button>
            ))}
          </div>
        </div>

        {previewGroup && <div className="mt-3 rounded-xl bg-[#007aff]/[0.06] px-3.5 py-2.5 text-xs text-[#007aff] dark:bg-[#0a84ff]/12 dark:text-[#64d2ff]">
          试测目标：<strong>{previewGroup.name}</strong>（<code className="font-mono">route/{previewGroup.id}</code>） · {previewGroup.members.length} 个模型 · {previewGroup.roles?.length ?? 0} 项分工
        </div>}
        <div className="mt-4 grid grid-cols-1 gap-4 lg:grid-cols-3">
          <div className="space-y-3 lg:col-span-2">
            <textarea
              rows={3}
              value={userText}
              onChange={(e) => setUserText(e.target.value)}
              placeholder="输入一句提问试试..."
              className="mac-input p-3 text-[13px]"
            />
            <div className="flex flex-wrap items-center gap-3.5 text-xs">
              <label className="flex items-center gap-1.5">
                <span className="text-slate-500">协议</span>
                <select
                  value={protocol}
                  onChange={(e) => setProtocol(e.target.value as Protocol)}
                  className="mac-input !w-auto !py-1 !text-xs"
                >
                  <option value="responses">Responses</option>
                  <option value="messages">Messages</option>
                </select>
              </label>

              <label className="flex items-center gap-1.5">
                <span className="text-slate-500">目标</span>
                <select aria-label="请求模型名" value={requestedModel} onChange={(e) => setRequestedModel(e.target.value)}
                  className="mac-input !w-auto !py-1 !text-xs">
                  <option value="auto">auto · 跟随默认模式</option>
                  <option value="fast">fast · 轻量模型</option>
                  <option value="strong">strong · 旗舰模型</option>
                  {requestedModel.startsWith("route/") && !groups.some((group) => `route/${group.id}` === requestedModel) && <option value={requestedModel}>{requestedModel}（已删除）</option>}
                  {groups.map((group) => <option key={group.id} value={`route/${group.id}`}>{group.name}（route/{group.id}）{group.enabled ? "" : " · 已停用"}</option>)}
                </select>
              </label>

              <label className="flex cursor-pointer items-center gap-1.5">
                <input
                  type="checkbox"
                  checked={simulateToolError}
                  onChange={(e) => setSimulateToolError(e.target.checked)}
                />
                <span>工具报错</span>
              </label>

              <label className="flex cursor-pointer items-center gap-1.5">
                <input
                  type="checkbox"
                  checked={requireImages}
                  onChange={(e) => setRequireImages(e.target.checked)}
                />
                <span>含图片</span>
              </label>

              <label className="flex cursor-pointer items-center gap-1.5">
                <input
                  type="checkbox"
                  checked={requireStructured}
                  onChange={(e) => setRequireStructured(e.target.checked)}
                />
                <span>结构化输出</span>
              </label>

              <button
                type="button"
                disabled={previewBusy}
                onClick={handleRunPreview}
                className="mac-btn-primary ml-auto"
              >
                <Play className="h-3.5 w-3.5" />
                试测
              </button>
            </div>
          </div>

          <div className="mac-inset flex flex-col justify-center p-4">
            {!preview ? (
              <div className="text-center text-xs text-slate-400">
                点击「立即试测」查看分档结果与原因码
              </div>
            ) : preview.ok ? (
              <div className="space-y-2 text-xs">
                {preview.route_group && <div>命中组：<strong>{groups.find((group) => group.id === preview.route_group)?.name ?? preview.route_group}</strong> <code>route/{preview.route_group}</code></div>}
                {preview.matched_rule && <div>命中规则：<strong>{groups.find((group) => group.id === preview.route_group)?.hard_rules?.find((rule) => rule.id === preview.matched_rule)?.name ?? preview.matched_rule}</strong> <code>{preview.matched_rule}</code></div>}
                {preview.classifier_notice && <p className="text-amber-700 dark:text-amber-300">{preview.classifier_notice}</p>}
                <div className="flex items-center justify-between">
                  <span className="text-slate-500">命中档位</span>
                  <TierBadge tier={preview.target_tier} />
                </div>
                <div className="flex items-center justify-between">
                  <span className="text-slate-500">选中模型</span>
                  <span className="font-mono font-semibold">
                    {preview.selected_model}
                  </span>
                </div>
                <div className="flex items-center justify-between">
                  <span className="text-slate-500">供应商</span>
                  <span className="font-mono">{preview.selected_provider}</span>
                </div>
                <div className="flex items-center justify-between gap-3">
                  <span className="shrink-0 text-slate-500">原因码</span>
                  <span className="inline-flex items-center gap-1 rounded bg-slate-200 px-1.5 py-0.5 font-mono text-[11px] dark:bg-slate-800">
                    <Zap className="h-3 w-3 shrink-0 text-amber-500" />
                    <span>
                      {routingReasonLabel(preview.reason_code)}{" "}
                      <code className="font-mono text-[10px]">({preview.reason_code})</code>
                    </span>
                  </span>
                </div>
                <div className="flex items-center justify-between">
                  <span className="text-slate-500">估算上限费用</span>
                  <span className="font-mono tabular-nums">
                    {formatUsd(preview.estimated_cost_usd)}
                  </span>
                </div>
              </div>
            ) : (
              <div className="space-y-1.5 text-xs text-rose-600 dark:text-rose-400">
                <div className="font-semibold">
                  路由拒绝：{routingReasonLabel(preview.reason_code)} ({preview.reason_code})
                </div>
                <div>{preview.error_message}</div>
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
