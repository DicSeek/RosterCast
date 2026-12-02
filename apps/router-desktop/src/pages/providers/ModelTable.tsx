import {
  ChevronDown,
  ChevronRight,
  Search,
  Loader2,
  Trash2,
} from "lucide-react";
import { ProtocolBadge } from "../../components/Badges";
import type { BasicRoutingConfig, ModelAvailabilityResult, ModelConfig, ProviderConfig, RouteGroup } from "../../lib/types";

export function modelMatchesFilter(model: ModelConfig, search: string, providerFilter: string): boolean {
  const q = search.trim().toLowerCase();
  return (providerFilter === "all" || model.provider === providerFilter)
    && (!q || model.id.toLowerCase().includes(q) || model.provider.toLowerCase().includes(q));
}

export interface ModelTestState {
  busy: boolean;
  result?: ModelAvailabilityResult;
}

export interface ModelTableProps {
  models: ModelConfig[];
  providers: ProviderConfig[];
  basicRouting: BasicRoutingConfig;
  routeGroups: RouteGroup[];
  modelUids: string[];
  expandedModelUids: Record<string, boolean>;
  search: string;
  providerFilter: string;
  modelTests: Record<string, ModelTestState>;
  batchTesting: boolean;
  onTest: (index: number) => void;
  onSearchChange: (value: string) => void;
  onProviderFilterChange: (value: string) => void;
  onToggleExpandAll: () => void;
  onToggleExpand: (uid: string) => void;
  onRemove: (index: number) => void;
  onUpdate: (index: number, patch: Partial<ModelConfig>) => void;
}

export function ModelTable({
  models,
  providers,
  basicRouting,
  routeGroups,
  modelUids,
  expandedModelUids,
  search,
  providerFilter,
  modelTests,
  batchTesting,
  onTest,
  onSearchChange,
  onProviderFilterChange,
  onToggleExpandAll,
  onToggleExpand,
  onRemove,
  onUpdate,
}: ModelTableProps) {
  return (
    <>
      {models.length > 0 && (
        <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
          <div className="flex flex-wrap items-center gap-2">
            <div className="relative">
              <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-slate-400" />
              <input
                type="text"
                value={search}
                onChange={(e) => onSearchChange(e.target.value)}
                placeholder="筛选已显示模型..."
                className="rounded-lg border border-slate-200 bg-slate-50 py-1 pl-8 pr-2.5 text-xs outline-none focus:border-blue-500 dark:border-slate-700 dark:bg-slate-950"
              />
            </div>
            <select
              value={providerFilter}
              onChange={(e) => onProviderFilterChange(e.target.value)}
              className="rounded-lg border border-slate-200 bg-white px-2.5 py-1 text-xs dark:border-slate-700 dark:bg-slate-800"
            >
              <option value="all">全部供应商</option>
              {providers.map((p) => (
                <option key={p.name} value={p.name}>
                  {p.name}
                </option>
              ))}
            </select>
          </div>
          <button
            type="button"
            onClick={onToggleExpandAll}
            className="rounded-lg border border-slate-200 px-2.5 py-1 text-xs text-slate-600 hover:bg-slate-50 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
          >
            {modelUids.length > 0 &&
            modelUids.every((uid) => expandedModelUids[uid])
              ? "全部折叠"
              : "全部展开"}
          </button>
        </div>
      )}

      <div className="max-h-[420px] space-y-2 overflow-y-auto pr-1">
        {models.map((m, idx) => {
          if (!modelMatchesFilter(m, search, providerFilter)) return null;

          const mUid = modelUids[idx] ?? `model-${idx}`;
          const test = modelTests[mUid];
          const isExpanded = Boolean(expandedModelUids[mUid]);
          const proto =
            providers.find((p) => p.name === m.provider)?.protocol ??
            "responses";
          const inBasicFlash = basicRouting.flash.some((member) => member.provider === m.provider && member.id === m.id);
          const inBasicFlagship = basicRouting.flagship.some((member) => member.provider === m.provider && member.id === m.id);
          const customLabels = routeGroups.filter((group) => {
            const members = [
              ...group.members,
              group.default_member,
              ...(group.default_fallbacks ?? []),
              ...(group.hard_rules ?? []).flatMap((rule) => [rule.target, ...(rule.fallback_members ?? [])]),
              ...(group.roles ?? []).flatMap((role) => [role.target, ...(role.fallback_members ?? [])]),
              ...(group.classifier ? [group.classifier.model] : []),
            ];
            return members.some((member) => member.provider === m.provider && member.id === m.id);
          }).map((group) => group.name || group.id);

          return (
            <div
              key={mUid}
              className="overflow-hidden rounded-xl border border-slate-200 transition-colors dark:border-slate-700"
            >
              {/* Compact Model Bar */}
              <div
                role="button"
                tabIndex={0}
                onClick={() => onToggleExpand(mUid)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    onToggleExpand(mUid);
                  }
                }}
                className="flex cursor-pointer items-center justify-between gap-2 bg-slate-50/60 px-3 py-2 hover:bg-slate-100/80 dark:bg-slate-950/40 dark:hover:bg-slate-800/60"
              >
                <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2">
                  {isExpanded ? (
                    <ChevronDown className="h-4 w-4 shrink-0 text-slate-400" />
                  ) : (
                    <ChevronRight className="h-4 w-4 shrink-0 text-slate-400" />
                  )}
                  <ProtocolBadge protocol={proto} />
                  {inBasicFlash && <span className="rounded bg-blue-100 px-1.5 py-0.5 text-[10px] text-blue-700 dark:bg-blue-950/60 dark:text-blue-300">基础·Flash</span>}
                  {inBasicFlagship && <span className="rounded bg-indigo-100 px-1.5 py-0.5 text-[10px] text-indigo-700 dark:bg-indigo-950/60 dark:text-indigo-300">基础·旗舰</span>}
                  {customLabels.length > 0 && <span title={customLabels.join("、")} className="max-w-36 truncate rounded bg-violet-100 px-1.5 py-0.5 text-[10px] text-violet-700 dark:bg-violet-950/60 dark:text-violet-300">{customLabels.length === 1 ? `自定义: ${customLabels[0]}` : `自定义 ×${customLabels.length}`}</span>}
                  {!inBasicFlash && !inBasicFlagship && customLabels.length === 0 && <span className="rounded bg-slate-100 px-1.5 py-0.5 text-[10px] text-slate-400 dark:bg-slate-800">未分配</span>}
                  <span className="truncate font-mono text-xs font-semibold text-slate-800 dark:text-slate-100">
                    {m.id || "(未填写模型 ID)"}
                  </span>
                  <span className="rounded bg-slate-200/70 px-1.5 py-0.5 font-mono text-[11px] text-slate-600 dark:bg-slate-800 dark:text-slate-300">
                    {m.provider}
                  </span>
                  <span className="hidden text-[11px] text-slate-500 sm:inline">
                    {Math.round(m.context_window / 1000)}K ctx ·{" "}
                    {m.input_price_per_million_usd != null &&
                    m.output_price_per_million_usd != null
                      ? `$${m.input_price_per_million_usd}/$${m.output_price_per_million_usd} per 1M`
                      : "未配置单价"}
                    {m.reasoning_effort ? ` · 推理: ${m.reasoning_effort}` : ""}
                  </span>
                </div>

                <div
                  className="flex shrink-0 items-center gap-1"
                  onClick={(e) => e.stopPropagation()}
                >
                  <button
                    type="button"
                    aria-label={`测试 ${m.provider}/${m.id}`}
                    title="直连供应商，要求完整回复 OK；可能产生少量 API 费用"
                    disabled={test?.busy || batchTesting}
                    onClick={() => onTest(idx)}
                    onKeyDown={(e) => e.stopPropagation()}
                    className="inline-flex items-center gap-1 rounded border border-blue-200 px-2 py-1 text-xs text-blue-700 hover:bg-blue-50 disabled:opacity-50 dark:border-blue-800 dark:text-blue-300 dark:hover:bg-blue-950/40"
                  >
                    {test?.busy && <Loader2 className="h-3 w-3 animate-spin" />}
                    {test?.busy ? "测试中..." : "测试"}
                  </button>
                  <button
                    type="button"
                    title="隐藏 / 移除此模型"
                    onClick={() => onRemove(idx)}
                    className="rounded p-1 text-slate-400 hover:bg-rose-50 hover:text-rose-600 dark:hover:bg-rose-950/40"
                  >
                    <Trash2 className="h-4 w-4" />
                  </button>
                </div>
              </div>

              {test?.result && (
                <div role="status" className={`break-words border-t px-3 py-2 text-xs ${test.result.ok
                  ? "border-emerald-200 bg-emerald-50 text-emerald-700 dark:border-emerald-900 dark:bg-emerald-950/30 dark:text-emerald-300"
                  : "border-rose-200 bg-rose-50 text-rose-700 dark:border-rose-900 dark:bg-rose-950/30 dark:text-rose-300"}`}>
                  <span className="font-semibold">{test.result.ok ? `可用 · ${test.result.latency_ms}ms` : "不可用"}</span>
                  {!test.result.ok && <span> · {test.result.message}{test.result.reply_preview ? ` · 返回：${test.result.reply_preview}` : ""}</span>}
                </div>
              )}

              {/* Expanded Model Detail Panel */}
              {isExpanded && (
                <div className="space-y-3 border-t border-slate-200 bg-white p-3.5 dark:border-slate-700 dark:bg-slate-900">
                  <div className="grid grid-cols-1 gap-3 text-xs sm:grid-cols-2">
                    <label className="space-y-1">
                      <span className="text-[11px] text-slate-500">
                        真实模型 ID
                      </span>
                      <input
                        type="text"
                        value={m.id}
                        onChange={(e) => onUpdate(idx, { id: e.target.value })}
                        placeholder="真实模型 ID"
                        className="w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 font-mono text-xs font-semibold dark:border-slate-700 dark:bg-slate-950"
                      />
                    </label>
                    <label className="space-y-1">
                      <span className="text-[11px] text-slate-500">
                        所属供应商
                      </span>
                      <select
                        value={m.provider}
                        onChange={(e) =>
                          onUpdate(idx, { provider: e.target.value })
                        }
                        className="w-full rounded-md border border-slate-200 bg-white px-2 py-1.5 text-xs dark:border-slate-700 dark:bg-slate-800"
                      >
                        {providers.map((p) => (
                          <option key={p.name} value={p.name}>
                            {p.name}
                          </option>
                        ))}
                      </select>
                    </label>
                  </div>

                  <div className="grid grid-cols-2 gap-3 text-xs sm:grid-cols-4">
                    <label className="space-y-1">
                      <span className="text-[11px] text-slate-500">
                        上下文窗口
                      </span>
                      <input
                        type="number"
                        value={m.context_window}
                        onChange={(e) =>
                          onUpdate(idx, {
                            context_window: Number(e.target.value) || 0,
                          })
                        }
                        className="w-full rounded-md border border-slate-200 bg-slate-50 px-2 py-1 font-mono tabular-nums dark:border-slate-700 dark:bg-slate-950"
                      />
                    </label>
                    <label className="space-y-1">
                      <span className="text-[11px] text-slate-500">
                        最大输出 Token
                      </span>
                      <input
                        type="number"
                        value={m.max_output_tokens}
                        onChange={(e) =>
                          onUpdate(idx, {
                            max_output_tokens: Number(e.target.value) || 0,
                          })
                        }
                        className="w-full rounded-md border border-slate-200 bg-slate-50 px-2 py-1 font-mono tabular-nums dark:border-slate-700 dark:bg-slate-950"
                      />
                    </label>
                    <label className="space-y-1">
                      <span className="text-[11px] text-slate-500">
                        输入单价 (USD/1M)
                      </span>
                      <input
                        type="number"
                        step="0.01"
                        value={m.input_price_per_million_usd ?? ""}
                        placeholder="未配置"
                        onChange={(e) =>
                          onUpdate(idx, {
                            input_price_per_million_usd:
                              e.target.value === ""
                                ? null
                                : Number(e.target.value),
                          })
                        }
                        className="w-full rounded-md border border-slate-200 bg-slate-50 px-2 py-1 font-mono tabular-nums dark:border-slate-700 dark:bg-slate-950"
                      />
                    </label>
                    <label className="space-y-1">
                      <span className="text-[11px] text-slate-500">
                        输出单价 (USD/1M)
                      </span>
                      <input
                        type="number"
                        step="0.01"
                        value={m.output_price_per_million_usd ?? ""}
                        placeholder="未配置"
                        onChange={(e) =>
                          onUpdate(idx, {
                            output_price_per_million_usd:
                              e.target.value === ""
                                ? null
                                : Number(e.target.value),
                          })
                        }
                        className="w-full rounded-md border border-slate-200 bg-slate-50 px-2 py-1 font-mono tabular-nums dark:border-slate-700 dark:bg-slate-950"
                      />
                    </label>
                  </div>

                  <div className="grid grid-cols-1 gap-3 text-xs sm:grid-cols-3">
                    <label className="space-y-1">
                      <span className="text-[11px] text-slate-500">
                        缓存读单价 (USD/1M，可选)
                      </span>
                      <input
                        type="number"
                        step="0.001"
                        value={m.cache_read_price_per_million_usd ?? ""}
                        placeholder={
                          proto === "messages"
                            ? "默认 0.10× 输入价"
                            : "默认 0.25× 输入价"
                        }
                        onChange={(e) =>
                          onUpdate(idx, {
                            cache_read_price_per_million_usd:
                              e.target.value === ""
                                ? null
                                : Number(e.target.value),
                          })
                        }
                        className="w-full rounded-md border border-slate-200 bg-slate-50 px-2 py-1 font-mono tabular-nums dark:border-slate-700 dark:bg-slate-950"
                      />
                    </label>
                    <label className="space-y-1">
                      <span className="text-[11px] text-slate-500">
                        缓存写单价 (USD/1M，可选)
                      </span>
                      <input
                        type="number"
                        step="0.001"
                        value={m.cache_write_price_per_million_usd ?? ""}
                        placeholder={
                          proto === "messages"
                            ? "默认 1.25× 输入价"
                            : "默认 1.00× 输入价"
                        }
                        onChange={(e) =>
                          onUpdate(idx, {
                            cache_write_price_per_million_usd:
                              e.target.value === ""
                                ? null
                                : Number(e.target.value),
                          })
                        }
                        className="w-full rounded-md border border-slate-200 bg-slate-50 px-2 py-1 font-mono tabular-nums dark:border-slate-700 dark:bg-slate-950"
                      />
                    </label>
                    <label className="space-y-1">
                      <span className="text-[11px] text-slate-500">
                        推理等级（默认跟随客户端，选中则强制覆盖）
                      </span>
                      <select
                        value={m.reasoning_effort ?? ""}
                        onChange={(e) =>
                          onUpdate(idx, {
                            reasoning_effort:
                              e.target.value === ""
                                ? null
                                : (e.target.value as ModelConfig["reasoning_effort"]),
                          })
                        }
                        className="w-full rounded-md border border-slate-200 bg-white px-2.5 py-1.5 text-xs dark:border-slate-700 dark:bg-slate-800"
                      >
                        <option value="">跟随客户端 / 路由默认（原样透传）</option>
                        <option value="none">强制关闭推理 (none)</option>
                        <option value="low">强制低推理 (low)</option>
                        <option value="medium">强制中推理 (medium)</option>
                        <option value="high">强制高推理 (high)</option>
                        <option value="xhigh">强制极高推理 (xhigh)</option>
                      </select>
                    </label>
                  </div>

                  <div className="flex flex-wrap gap-4 text-xs text-slate-600 dark:text-slate-300">
                    {(
                      [
                        ["text", "文本对话"],
                        ["function_tools", "函数工具"],
                        ["images", "图片理解"],
                        ["structured_output", "结构化输出"],
                        ["upstream_state", "上游状态续接"],
                      ] as [keyof ModelConfig["capabilities"], string][]
                    ).map(([capKey, label]) => (
                      <label key={capKey} className="flex items-center gap-1.5">
                        <input
                          type="checkbox"
                          checked={m.capabilities[capKey]}
                          onChange={(e) =>
                            onUpdate(idx, {
                              capabilities: {
                                ...m.capabilities,
                                [capKey]: e.target.checked,
                              },
                            })
                          }
                        />
                        <span>{label}</span>
                      </label>
                    ))}
                  </div>
                </div>
              )}
            </div>
          );
        })}

        {models.length === 0 && (
          <div className="rounded-xl border border-dashed border-slate-200 py-6 text-center text-xs text-slate-400 dark:border-slate-700">
            可用模型池目前为空，请点击上方「从 API 获取模型列表」勾选模型，或点击「添加模型」手动配置。
          </div>
        )}
      </div>
    </>
  );
}
