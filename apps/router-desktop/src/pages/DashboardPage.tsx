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
import { api } from "../lib/tauri";
import { routingReasonLabel } from "../lib/routingReason";
import type {
  Config,
  GatewayStatus,
  MetricsSummary,
  MockDemoStatus,
  PreviewRouteResult,
  Protocol,
  RuntimeModeOverride,
} from "../lib/types";

interface DashboardPageProps {
  config: Config | null;
  status: GatewayStatus;
  metrics: MetricsSummary;
  mockStatus: MockDemoStatus;
  onChangeMode: (mode: RuntimeModeOverride) => Promise<void>;
  onChangeAutoTarget: (target: string) => Promise<void>;
  onStartMock: () => Promise<void>;
  onStopMock: () => Promise<void>;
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
  mockStatus,
  onChangeMode,
  onChangeAutoTarget,
  onStartMock,
  onStopMock,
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
      {error && <div role="alert" className="rounded-xl border border-rose-300 bg-rose-50 p-3 text-xs text-rose-800 dark:border-rose-800 dark:bg-rose-950/50 dark:text-rose-200">{error}</div>}
      {/* Top Status & Offline Demo Card */}
      <div className="flex flex-wrap items-center justify-between gap-4 rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
        <div className="space-y-1">
          <div className="flex items-center gap-2 text-sm font-semibold">
            <Gauge className="h-4 w-4 text-blue-600" />
            <span>本机网关状态与协议入口</span>
          </div>
          <div className="flex flex-wrap items-center gap-3 text-xs text-slate-500 dark:text-slate-400">
            <span>
              监听：
              <code className="rounded bg-slate-100 px-1.5 py-0.5 font-mono text-slate-800 dark:bg-slate-800 dark:text-slate-200">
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
                {status.responses_enabled ? "已启用" : "已禁用"}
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
                {status.messages_enabled ? "已启用" : "已禁用"}
              </strong>
            </span>
            {status.uptime_secs !== null && (
              <span className="tabular-nums">运行时长：{status.uptime_secs}s</span>
            )}
          </div>
          {status.last_error && (
            <div className="mt-1 rounded-md bg-rose-500/10 px-2.5 py-1 text-xs text-rose-700 dark:text-rose-300">
              最近错误：{status.last_error}
            </div>
          )}
        </div>

        <div className="flex items-center gap-2">
          {mockStatus.active ? (
            <div className="flex items-center gap-3">
              <div className="text-right text-xs">
                <div className="font-medium text-purple-700 dark:text-purple-300">
                  离线模拟上游已挂载
                </div>
                <div className="font-mono text-[11px] text-slate-500">
                  令牌：{mockStatus.demo_token_hint}
                </div>
              </div>
              <button
                type="button"
                disabled={mockBusy}
                onClick={onStopMock}
                className="rounded-lg border border-purple-300 bg-purple-50 px-3 py-1.5 text-xs font-semibold text-purple-700 hover:bg-purple-100 dark:border-purple-700 dark:bg-purple-950/50 dark:text-purple-200"
              >
                退出模拟模式
              </button>
            </div>
          ) : (
            <button
              type="button"
              disabled={mockBusy}
              onClick={onStartMock}
              className="inline-flex items-center gap-1.5 rounded-lg bg-purple-600 px-3.5 py-2 text-xs font-semibold text-white shadow-sm hover:bg-purple-700 disabled:opacity-60"
            >
              <FlaskConical className="h-3.5 w-3.5" />
              {mockBusy ? "正在启动..." : "一键开启离线模拟模式（免 Key 演示）"}
            </button>
          )}
        </div>
      </div>

      {/* Runtime Mode Override */}
      <div className="rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h2 className="text-sm font-semibold">全局路由模式切换</h2>
            <p className="text-xs text-slate-500 dark:text-slate-400">
              控制 <code className="font-mono">auto</code> 请求的默认策略；已绑定上游状态的续接请求仍严格受连续性保护。
            </p>
          </div>
          <label className="flex flex-wrap items-center gap-2 text-xs">
            全局 auto 路由目标
            <select aria-label="全局 auto 路由目标" value={autoTarget} disabled={controlBusy || !config}
              onChange={(event) => void changeControl(() => onChangeAutoTarget(event.target.value))}
              className="max-w-full rounded-lg border border-slate-300 bg-white px-3 py-2 dark:border-slate-600 dark:bg-slate-800">
              <option value="auto">基础智能路由（auto）</option>
              {autoTarget !== "auto" && !activeGroup && <option value={autoTarget}>目标已禁用或删除：{autoTarget}</option>}
              {groups.filter((group) => group.enabled).map((group) => <option key={group.id} value={`route/${group.id}`}>{group.name}（route/{group.id}）</option>)}
            </select>
          </label>
          {autoTarget === "auto" && <div className="inline-flex flex-wrap rounded-lg border border-slate-200 bg-slate-100 p-1 dark:border-slate-700 dark:bg-slate-800">
            {(
              [
                { id: "auto", label: "自动路由 (auto)" },
                { id: "force_flash", label: "临时强制 Flash" },
                { id: "force_flagship", label: "临时强制旗舰" },
              ] as { id: RuntimeModeOverride; label: string }[]
            ).map((opt) => {
              const active = status.mode_override === opt.id;
              return (
                <button
                  key={opt.id}
                  type="button"
                  disabled={controlBusy}
                  onClick={() => void changeControl(() => onChangeMode(opt.id))}
                  className={`rounded-md px-3 py-1.5 text-xs font-semibold transition-colors ${
                    active
                      ? opt.id === "auto"
                        ? "bg-white text-blue-700 shadow-sm dark:bg-slate-700 dark:text-blue-300"
                        : "bg-amber-500 text-white shadow-sm"
                      : "text-slate-600 hover:text-slate-900 dark:text-slate-300 dark:hover:text-white"
                  }`}
                >
                  {opt.label}
                </button>
              );
            })}
          </div>}
        </div>
        <div className="mt-3 text-xs text-slate-600 dark:text-slate-300">
          当前生效目标：<strong>{autoTarget === "auto" ? "基础智能路由（auto）" : activeGroup ? `${activeGroup.name}（route/${activeGroup.id}）` : `${autoTarget}（不可用，新 auto 请求将明确拒绝，请重新选择）`}</strong>。
          {activeGroup && <span>按此组规则分流{activeGroup.classifier?.enabled ? "，包含运行时 LLM 分类器" : ""}；基础三档覆盖在此组下不生效。</span>}
          <span> 仅控制网关内存，不修改客户端配置；已绑定续接始终保留原上游。重启应用后恢复基础 auto。</span>
        </div>

        {autoTarget === "auto" && status.mode_override !== "auto" && (
          <div className="mt-3 flex items-center gap-2 rounded-lg border border-amber-300 bg-amber-50 px-3 py-2 text-xs text-amber-800 dark:border-amber-700/60 dark:bg-amber-950/40 dark:text-amber-200">
            <AlertTriangle className="h-4 w-4 shrink-0" />
            <span>
              当前处于<strong>{status.mode_override === "force_flash" ? "临时强制 Flash" : "临时强制旗舰"}</strong>覆盖模式，无上游状态绑定的 <code className="font-mono">auto</code> 请求将跳过难度分流。调试完成后请记得切回「自动路由」。
            </span>
          </div>
        )}
      </div>

      {/* Metrics Cards */}
      <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4">
        <div className="rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
          <div className="text-xs font-medium text-slate-500 dark:text-slate-400">
            本次运行总请求数
          </div>
          <div className="mt-2 text-2xl font-bold tabular-nums">
            {metrics.total_requests}
          </div>
          <div className="mt-2 flex gap-3 text-[11px] tabular-nums text-slate-500 dark:text-slate-400">
            <span>成功 {metrics.completed_requests}</span>
            <span>拦截 {metrics.rejected_requests}</span>
            <span>失败 {metrics.failed_requests}</span>
          </div>
        </div>

        <div className="rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
          <div className="text-xs font-medium text-slate-500 dark:text-slate-400">
            Flash vs 旗舰分流占比
          </div>
          <div className="mt-2 flex items-baseline justify-between tabular-nums">
            <span className="text-lg font-bold text-emerald-600 dark:text-emerald-400">
              Flash {flashPct}%
            </span>
            <span className="text-sm font-semibold text-indigo-600 dark:text-indigo-400">
              旗舰 {flagshipPct}%
            </span>
          </div>
          <div className="mt-2.5 flex h-2 w-full overflow-hidden rounded-full bg-slate-100 dark:bg-slate-800">
            <div
              className="bg-emerald-500 transition-all"
              style={{ width: `${flashPct}%` }}
            />
            <div
              className="bg-indigo-500 transition-all"
              style={{ width: `${flagshipPct}%` }}
            />
          </div>
          <div className="mt-2 flex justify-between text-[11px] tabular-nums text-slate-500 dark:text-slate-400">
            <span>Flash {metrics.flash_requests} 次</span>
            <span>旗舰 {metrics.flagship_requests} 次</span>
          </div>
        </div>

        <div className="rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
          <div className="text-xs font-medium text-slate-500 dark:text-slate-400">
            累计 Token 用量
          </div>
          <div className="mt-2 text-2xl font-bold tabular-nums">
            {(
              metrics.total_input_tokens + metrics.total_output_tokens
            ).toLocaleString()}
          </div>
          <div className="mt-2 flex gap-3 text-[11px] tabular-nums text-slate-500 dark:text-slate-400">
            <span>输入 {metrics.total_input_tokens.toLocaleString()}</span>
            <span>输出 {metrics.total_output_tokens.toLocaleString()}</span>
          </div>
        </div>

        <div className="rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
          <div className="text-xs font-medium text-slate-500 dark:text-slate-400">
            实测费用 & 估算节省（对比全旗舰）
          </div>
          <div className="mt-2 flex items-baseline gap-2 tabular-nums">
            <span className="text-2xl font-bold text-emerald-600 dark:text-emerald-400">
              {metrics.comparable_requests > 0
                ? formatUsd(metrics.estimated_savings_usd)
                : "—"}
            </span>
            {metrics.estimated_savings_pct !== null && (
              <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 text-xs font-semibold text-emerald-700 dark:text-emerald-300">
                省 {metrics.estimated_savings_pct.toFixed(1)}%
              </span>
            )}
          </div>
          <div className="mt-2 text-[11px] tabular-nums text-slate-500 dark:text-slate-400">
            实测总费用 {formatUsd(metrics.total_actual_cost_usd)}
            {metrics.cost_has_unknowns && (
              <span className="ml-1.5 text-amber-600 dark:text-amber-400">
                （部分未知，未按 $0 计算）
              </span>
            )}
          </div>
        </div>
      </div>

      {/* Quick Route Decision Previewer */}
      <div className="rounded-xl border border-slate-200 bg-white p-5 shadow-sm dark:border-slate-800 dark:bg-slate-900">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h2 className="flex items-center gap-2 text-sm font-semibold">
              <Sparkles className="h-4 w-4 text-blue-600" />
              快速路由试测栏（本地规则试算，不发外网请求）
            </h2>
            <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
              输入一段提示词或点选预设样例，立即查看当前配置会分流至 Flash 还是旗舰及命中的原因码。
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
                className="rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1 text-[11px] font-medium text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-300 dark:hover:bg-slate-700"
              >
                {p.label}
              </button>
            ))}
          </div>
        </div>

        {previewGroup && <div className="mt-3 rounded-lg bg-blue-50 p-3 text-xs text-blue-900 dark:bg-blue-950/40 dark:text-blue-200">
          试测目标组：<strong>{previewGroup.name}（route/{previewGroup.id}）</strong> · {previewGroup.members.length} 个成员 · {previewGroup.roles?.length ?? 0} 个职责 · {previewGroup.hard_rules?.length ?? 0} 条硬规则{previewGroup.enabled ? "" : " · 已禁用"}
          <p className="mt-1">{previewGroup.description}</p>
          {previewGroup.classifier?.enabled && <p className="mt-1">运行时已启用 LLM 分类器；此处只预演确定性规则，不发外网请求，实际 LLM 分流可能不同。</p>}
        </div>}
        <div className="mt-4 grid grid-cols-1 gap-4 lg:grid-cols-3">
          <div className="space-y-3 lg:col-span-2">
            <textarea
              rows={3}
              value={userText}
              onChange={(e) => setUserText(e.target.value)}
              placeholder="输入测试提示词..."
              className="w-full rounded-lg border border-slate-200 bg-slate-50 p-3 text-sm outline-none focus:border-blue-500 focus:ring-2 focus:ring-blue-500/20 dark:border-slate-700 dark:bg-slate-950"
            />
            <div className="flex flex-wrap items-center gap-4 text-xs">
              <label className="flex items-center gap-1.5">
                <span className="text-slate-500">协议：</span>
                <select
                  value={protocol}
                  onChange={(e) => setProtocol(e.target.value as Protocol)}
                  className="rounded-md border border-slate-200 bg-white px-2 py-1 dark:border-slate-700 dark:bg-slate-800"
                >
                  <option value="responses">Responses</option>
                  <option value="messages">Messages</option>
                </select>
              </label>

              <label className="flex items-center gap-1.5">
                <span className="text-slate-500">请求模型名：</span>
                <select aria-label="请求模型名" value={requestedModel} onChange={(e) => setRequestedModel(e.target.value)}
                  className="max-w-full rounded-md border border-slate-200 bg-white px-2 py-1 dark:border-slate-700 dark:bg-slate-800">
                  <option value="auto">auto · 跟随全局路由目标</option>
                  <option value="fast">fast · 基础 Flash</option>
                  <option value="strong">strong · 基础旗舰</option>
                  {requestedModel.startsWith("route/") && !groups.some((group) => `route/${group.id}` === requestedModel) && <option value={requestedModel}>{requestedModel}（已删除）</option>}
                  {groups.map((group) => <option key={group.id} value={`route/${group.id}`}>{group.name}（route/{group.id}）{group.enabled ? "" : " · 已禁用"}</option>)}
                </select>
              </label>

              <label className="flex items-center gap-1.5">
                <input
                  type="checkbox"
                  checked={simulateToolError}
                  onChange={(e) => setSimulateToolError(e.target.checked)}
                />
                <span>模拟工具失败</span>
              </label>

              <label className="flex items-center gap-1.5">
                <input
                  type="checkbox"
                  checked={requireImages}
                  onChange={(e) => setRequireImages(e.target.checked)}
                />
                <span>含图片</span>
              </label>

              <label className="flex items-center gap-1.5">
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
                className="ml-auto inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3.5 py-1.5 font-semibold text-white hover:bg-blue-700 disabled:opacity-60"
              >
                <Play className="h-3.5 w-3.5" />
                立即试测
              </button>
            </div>
          </div>

          <div className="flex flex-col justify-center rounded-lg border border-slate-200 bg-slate-50 p-4 dark:border-slate-700 dark:bg-slate-950">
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
                <div className="flex items-center justify-between">
                  <span className="text-slate-500">原因码</span>
                  <span className="inline-flex items-center gap-1 rounded bg-slate-200 px-1.5 py-0.5 font-mono text-[11px] dark:bg-slate-800">
                    <Zap className="h-3 w-3 text-amber-500" />
                    {routingReasonLabel(preview.reason_code)} <code className="font-mono text-[10px]">({preview.reason_code})</code>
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
