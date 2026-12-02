import { useEffect, useState } from "react";
import {
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Coins,
  FileDown,
  FlaskConical,
  FolderOpen,
  Save,
  ShieldAlert,
  SlidersHorizontal,
  Sparkles,
  Zap,
} from "lucide-react";
import { LocalTokenControl } from "../components/LocalTokenControl";
import {
  applyRoutingPreset,
  detectRoutingPreset,
  ROUTING_PRESETS,
  type RoutingPresetId,
} from "../lib/routingPresets";
import { api } from "../lib/tauri";
import type {
  AppSettings,
  BanditMode,
  BanditStatsSnapshot,
  Config,
  DiagnosticExportResult,
  DifficultyPolicy,
  ModelAlias,
  ProviderSelectionPolicy,
  SecretSource,
  SecretStatusItem,
  SemanticEngineStatus,
  UnrecognizedModelPolicy,
} from "../lib/types";

interface SettingsPageProps {
  config: Config;
  configPath: string;
  secretStatuses: SecretStatusItem[];
  gatewayRunning: boolean;
  mockActive: boolean;
  appSettings: AppSettings;
  onSaveConfig: (next: Config) => Promise<void>;
  onSaveAppSettings: (next: AppSettings) => Promise<void>;
  onRefreshSecrets: () => Promise<void>;
}

const PRESET_META: Record<
  RoutingPresetId,
  {
    icon: typeof Sparkles;
    iconBg: string;
    activeBorder: string;
    tagCls: string;
  }
> = {
  balanced_daily: {
    icon: Sparkles,
    iconBg: "from-[#ff7a45] to-[#f25533]",
    activeBorder:
      "border-[#ff6b4a]/60 bg-[#ff6b4a]/[0.05] ring-1 ring-[#ff6b4a]/25 dark:border-[#fb923c]/60 dark:bg-[#fb923c]/[0.08]",
    tagCls:
      "bg-[#ff6b4a]/12 text-[#d94826] dark:bg-[#fb923c]/20 dark:text-[#fdba74]",
  },
  max_savings: {
    icon: Coins,
    iconBg: "from-emerald-400 to-teal-600",
    activeBorder:
      "border-emerald-500/60 bg-emerald-500/[0.06] ring-1 ring-emerald-500/25 dark:border-emerald-400/60 dark:bg-emerald-500/[0.1]",
    tagCls:
      "bg-emerald-500/12 text-emerald-700 dark:bg-emerald-500/20 dark:text-emerald-300",
  },
  speed_quality: {
    icon: Zap,
    iconBg: "from-sky-400 to-indigo-600",
    activeBorder:
      "border-sky-500/60 bg-sky-500/[0.06] ring-1 ring-sky-500/25 dark:border-sky-400/60 dark:bg-sky-500/[0.1]",
    tagCls:
      "bg-sky-500/12 text-sky-700 dark:bg-sky-500/20 dark:text-sky-300",
  },
};

export function SettingsPage({
  config,
  configPath,
  secretStatuses,
  gatewayRunning,
  mockActive,
  appSettings,
  onSaveConfig,
  onSaveAppSettings,
  onRefreshSecrets,
}: SettingsPageProps) {
  const [draft, setDraft] = useState<Config>(() => structuredClone(config));
  const [newMapKey, setNewMapKey] = useState("");
  const [newMapVal, setNewMapVal] = useState<ModelAlias>("auto");
  const [saving, setSaving] = useState(false);
  const [applyingPreset, setApplyingPreset] = useState<RoutingPresetId | null>(
    null,
  );
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [statusMsg, setStatusMsg] = useState<{
    ok: boolean;
    text: string;
  } | null>(null);
  const [diagResult, setDiagResult] = useState<DiagnosticExportResult | null>(
    null,
  );
  const [banditStats, setBanditStats] = useState<BanditStatsSnapshot | null>(
    null,
  );
  const [semanticStatus, setSemanticStatus] =
    useState<SemanticEngineStatus | null>(null);
  const [onnxPathInput, setOnnxPathInput] = useState("");
  const [onnxBusy, setOnnxBusy] = useState(false);

  // 外部配置变化（其它页保存、模拟模式切换等）时同步草稿，保留保存反馈。
  useEffect(() => {
    setDraft(structuredClone(config));
  }, [config]);

  useEffect(() => {
    void api
      .getBanditStats()
      .then(setBanditStats)
      .catch(() => {});
    void api
      .getSemanticEngineStatus()
      .then((st) => {
        setSemanticStatus(st);
        if (st.model_path) setOnnxPathInput(st.model_path);
      })
      .catch(() => {});
  }, [config]);

  const tokenKeyName =
    draft.server.token_env.trim() || config.server.token_env;
  const localTokenStatus = secretStatuses.find(
    (s) => s.key_name === tokenKeyName,
  );

  const activePreset = detectRoutingPreset(draft.routing);
  const banditMode = draft.routing.bandit?.mode ?? "off";
  const l2bEnabled = draft.routing.semantic_routing?.enabled ?? false;
  const aliasCount = Object.keys(draft.routing.model_alias_map).length;

  const activeAdvancedBadges: string[] = [];
  if (banditMode === "shadow") activeAdvancedBadges.push("Bandit 影子模式");
  else if (banditMode === "active") activeAdvancedBadges.push("Bandit 在线自适应");
  if (l2bEnabled) activeAdvancedBadges.push("L2b 语义原型");
  if (semanticStatus?.onnx_loaded) activeAdvancedBadges.push("ONNX 已加载");
  if (aliasCount > 0) activeAdvancedBadges.push(`${aliasCount} 条别名映射`);

  const handleSave = async () => {
    setSaving(true);
    setStatusMsg(null);
    try {
      await onSaveConfig(draft);
      setStatusMsg({ ok: true, text: "路由规则与本机服务配置已保存并应用" });
    } catch (err) {
      setStatusMsg({
        ok: false,
        text: err instanceof Error ? err.message : String(err),
      });
    } finally {
      setSaving(false);
    }
  };

  const handleApplyPreset = async (presetId: RoutingPresetId) => {
    const preset = ROUTING_PRESETS.find((p) => p.id === presetId);
    if (!preset || saving || applyingPreset) return;
    const nextDraft = applyRoutingPreset(draft, presetId);
    setDraft(nextDraft);
    setApplyingPreset(presetId);
    setStatusMsg(null);
    try {
      await onSaveConfig(nextDraft);
      setStatusMsg({
        ok: true,
        text: `已一键切换至「${preset.name}」预设并热重载生效`,
      });
    } catch (err) {
      setStatusMsg({
        ok: false,
        text: err instanceof Error ? err.message : String(err),
      });
    } finally {
      setApplyingPreset(null);
    }
  };

  const handleExportDiag = async () => {
    try {
      const res = await api.exportDiagnosticReport();
      setDiagResult(res);
    } catch (err) {
      setStatusMsg({
        ok: false,
        text: err instanceof Error ? err.message : String(err),
      });
    }
  };

  const addAliasEntry = () => {
    const k = newMapKey.trim();
    if (!k) return;
    setDraft({
      ...draft,
      routing: {
        ...draft.routing,
        model_alias_map: {
          ...draft.routing.model_alias_map,
          [k]: newMapVal,
        },
      },
    });
    setNewMapKey("");
  };

  const removeAliasEntry = (k: string) => {
    const copy = { ...draft.routing.model_alias_map };
    delete copy[k];
    setDraft({
      ...draft,
      routing: { ...draft.routing, model_alias_map: copy },
    });
  };

  return (
    <div className="mx-auto max-w-5xl space-y-5">
      <div className="mac-card flex flex-wrap items-center justify-between gap-3 px-5 py-4">
        <div>
          <h1 className="text-[16px] font-semibold tracking-tight">系统设置</h1>
          <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
            配置文件：<code className="font-mono">{configPath}</code>
          </p>
        </div>
        <button
          type="button"
          disabled={saving || applyingPreset !== null}
          onClick={handleSave}
          className="mac-btn-primary"
        >
          <Save className="h-3.5 w-3.5" />
          {saving ? "保存中..." : "保存并生效"}
        </button>
      </div>

      {statusMsg && (
        <div
          className={`flex items-center gap-2 rounded-xl border p-3 text-xs ${
            statusMsg.ok
              ? "border-emerald-300 bg-emerald-50 text-emerald-800 dark:border-emerald-800 dark:bg-emerald-950/40 dark:text-emerald-200"
              : "border-rose-300 bg-rose-50 text-rose-800 dark:border-rose-800 dark:bg-rose-950/40 dark:text-rose-200"
          }`}
        >
          {statusMsg.ok ? (
            <CheckCircle2 className="h-4 w-4 shrink-0" />
          ) : (
            <ShieldAlert className="h-4 w-4 shrink-0" />
          )}
          <span>{statusMsg.text}</span>
        </div>
      )}

      {/* One-Click Scenario Presets + Everyday Guardrails */}
      <section className="mac-card space-y-4 p-5">
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div>
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="text-[14px] font-semibold">一键场景预设</h2>
              <span className="rounded-full bg-black/[0.05] px-2 py-0.5 text-[10px] font-medium text-stone-500 dark:bg-white/[0.08] dark:text-stone-300">
                作用于基础 auto / fast / strong
              </span>
            </div>
            <p className="mt-0.5 text-xs text-stone-500 dark:text-stone-400">
              按你的使用习惯点选一套预设即刻生效；不改动模型池、密钥与自定义路由组（
              <code className="font-mono">route/&lt;id&gt;</code>）。
            </p>
          </div>
          {activePreset ? (
            <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/12 px-2.5 py-1 text-[11px] font-medium text-emerald-700 dark:text-emerald-300">
              <Check className="h-3 w-3" />
              当前预设：{activePreset.name}
            </span>
          ) : (
            <span className="inline-flex items-center gap-1 rounded-full bg-amber-500/12 px-2.5 py-1 text-[11px] font-medium text-amber-700 dark:text-amber-300">
              <SlidersHorizontal className="h-3 w-3" />
              当前：自定义高级组合
            </span>
          )}
        </div>

        <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
          {ROUTING_PRESETS.map((preset) => {
            const meta = PRESET_META[preset.id];
            const Icon = meta.icon;
            const isSelected = activePreset?.id === preset.id;
            const isBusy = applyingPreset === preset.id;
            return (
              <button
                key={preset.id}
                type="button"
                disabled={saving || applyingPreset !== null}
                onClick={() => void handleApplyPreset(preset.id)}
                className={`group flex flex-col justify-between rounded-2xl border p-4 text-left transition-all disabled:opacity-60 ${
                  isSelected
                    ? meta.activeBorder
                    : "border-black/[0.08] bg-white/60 hover:border-black/[0.18] hover:bg-white/95 dark:border-white/[0.09] dark:bg-white/[0.03] dark:hover:border-white/[0.2] dark:hover:bg-white/[0.06]"
                }`}
              >
                <div>
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <span
                        className={`flex h-7 w-7 items-center justify-center rounded-lg bg-gradient-to-br ${meta.iconBg} text-white shadow-sm`}
                      >
                        <Icon className="h-3.5 w-3.5" />
                      </span>
                      <span className="text-[13px] font-semibold text-stone-800 dark:text-stone-100">
                        {preset.name}
                      </span>
                      <span
                        className={`rounded-full px-1.5 py-0.5 text-[10px] font-medium ${meta.tagCls}`}
                      >
                        {preset.tag}
                      </span>
                    </div>
                    {isSelected ? (
                      <span className="flex h-5 w-5 items-center justify-center rounded-full bg-emerald-500 text-white shadow-sm">
                        <Check className="h-3 w-3" />
                      </span>
                    ) : isBusy ? (
                      <span className="text-[11px] text-stone-400">应用中…</span>
                    ) : null}
                  </div>
                  <p className="mt-2.5 text-[11px] leading-relaxed text-stone-600 dark:text-stone-300">
                    {preset.description}
                  </p>
                </div>

                <div className="mt-3 flex items-center justify-between border-t border-black/[0.05] pt-2 text-[10px] text-stone-500 dark:border-white/[0.07] dark:text-stone-400">
                  <span>{preset.summary}</span>
                  <span className="font-medium text-stone-600 group-hover:text-stone-900 dark:text-stone-300 dark:group-hover:text-white">
                    {isSelected ? "已启用" : "一键应用"}
                  </span>
                </div>
              </button>
            );
          })}
        </div>

        {/* Everyday Guardrails */}
        <div className="grid grid-cols-1 gap-3 border-t border-black/[0.06] pt-4 text-xs sm:grid-cols-2 dark:border-white/[0.08]">
          <label className="space-y-1">
            <span className="font-medium text-stone-600 dark:text-stone-300">
              单请求费用估算上限 (USD，留空关闭)
            </span>
            <input
              type="number"
              step="0.01"
              value={draft.routing.max_request_cost_usd ?? ""}
              placeholder="不限制（例如填 0.50 防误烧高价模型）"
              onChange={(e) =>
                setDraft({
                  ...draft,
                  routing: {
                    ...draft.routing,
                    max_request_cost_usd:
                      e.target.value === "" ? null : Number(e.target.value),
                  },
                })
              }
              className="mac-input font-mono tabular-nums"
            />
            <span className="block text-[11px] text-stone-400">
              发往上游前按输入 Token 与最大输出预估上限，超预算直接拦截（全局生效）。
            </span>
          </label>

          <label className="space-y-1">
            <span className="font-medium text-stone-600 dark:text-stone-300">
              未识别模型别名策略
            </span>
            <select
              value={draft.routing.unrecognized_model_policy}
              onChange={(e) =>
                setDraft({
                  ...draft,
                  routing: {
                    ...draft.routing,
                    unrecognized_model_policy: e.target
                      .value as UnrecognizedModelPolicy,
                  },
                })
              }
              className="mac-input"
            >
              <option value="reject">严格拒绝 (400 invalid_model_alias)</option>
              <option value="map_to_auto">自动映射到 auto（兼容客户端内置模型名）</option>
            </select>
            <span className="block text-[11px] text-stone-400">
              若客户端固定发送官方模型名而非 <code className="font-mono">auto</code>，选「自动映射到 auto」即可无缝接管。
            </span>
          </label>
        </div>

        {/* Collapsible Advanced & Experimental Section */}
        <div className="border-t border-black/[0.06] pt-3 dark:border-white/[0.08]">
          <button
            type="button"
            aria-expanded={advancedOpen}
            onClick={() => setAdvancedOpen((v) => !v)}
            className="flex w-full flex-wrap items-center justify-between gap-2 rounded-xl px-2 py-2 text-left transition-colors hover:bg-black/[0.03] dark:hover:bg-white/[0.04]"
          >
            <div className="flex items-center gap-2">
              {advancedOpen ? (
                <ChevronDown className="h-4 w-4 text-stone-500" />
              ) : (
                <ChevronRight className="h-4 w-4 text-stone-500" />
              )}
              <FlaskConical className="h-3.5 w-3.5 text-amber-500" />
              <span className="text-xs font-semibold text-stone-700 dark:text-stone-200">
                高级 / 实验性路由选项
              </span>
              <span className="text-[11px] text-stone-400">
                （精细分流、L2b / ONNX 语义、LinUCB 在线学习、亲和与别名映射）
              </span>
            </div>

            <div className="flex flex-wrap items-center gap-1.5">
              {activeAdvancedBadges.map((badge) => (
                <span
                  key={badge}
                  className="rounded-full bg-amber-500/12 px-2 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300"
                >
                  {badge}
                </span>
              ))}
              <span className="text-[11px] font-medium text-stone-400">
                {advancedOpen ? "收起" : "展开"}
              </span>
            </div>
          </button>

          {advancedOpen && (
            <div className="mt-3 space-y-5 px-1">
              {/* Group A: Basic auto/fast/strong fine-tuning & Bandit */}
              <div className="space-y-3 rounded-2xl border border-black/[0.06] bg-black/[0.015] p-4 dark:border-white/[0.07] dark:bg-white/[0.02]">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <h3 className="text-xs font-semibold text-stone-700 dark:text-stone-200">
                    基础分流微调与在线自适应
                  </h3>
                  <span className="rounded-full bg-sky-500/10 px-2 py-0.5 text-[10px] font-medium text-sky-700 dark:text-sky-300">
                    仅作用于基础 auto / fast / strong
                  </span>
                </div>

                <div className="grid grid-cols-1 gap-3 text-xs sm:grid-cols-2">
                  <label className="space-y-1">
                    <span className="text-stone-500 dark:text-stone-400">
                      自动分流倾向
                    </span>
                    <select
                      value={draft.routing.difficulty_policy ?? "balanced"}
                      onChange={(e) =>
                        setDraft({
                          ...draft,
                          routing: {
                            ...draft.routing,
                            difficulty_policy: e.target
                              .value as DifficultyPolicy,
                          },
                        })
                      }
                      className="mac-input"
                    >
                      <option value="balanced">均衡（推荐）</option>
                      <option value="conservative">保守优先旗舰</option>
                      <option value="cost_first">省钱优先轻量</option>
                    </select>
                    <span className="block text-[11px] leading-relaxed text-stone-400">
                      均衡：日常走轻量、复杂走旗舰；保守：拿不准走旗舰；省钱：默认走轻量，遇到报错或复杂任务再升旗舰。
                    </span>
                  </label>

                  <label className="space-y-1">
                    <span className="text-stone-500 dark:text-stone-400">
                      同档位动态择优策略
                    </span>
                    <select
                      aria-label="同档位动态择优策略"
                      value={
                        draft.routing.provider_selection_policy ??
                        "config_order"
                      }
                      onChange={(e) =>
                        setDraft({
                          ...draft,
                          routing: {
                            ...draft.routing,
                            provider_selection_policy: e.target
                              .value as ProviderSelectionPolicy,
                          },
                        })
                      }
                      className="mac-input"
                    >
                      <option value="config_order">
                        按配置顺序（默认，故障自动熔断）
                      </option>
                      <option value="balanced">
                        综合均衡（健康度 + 延迟 + 实测费用）
                      </option>
                      <option value="fastest">
                        速度优先（最低首字延迟 TTFT）
                      </option>
                      <option value="cheapest">
                        成本优先（最低实测费用 / 单价）
                      </option>
                    </select>
                    <span className="block text-[11px] leading-relaxed text-stone-400">
                      同档位存在多个可用渠道时生效；连续报错或 429 限流会自动冷却切走。
                    </span>
                  </label>
                </div>

                {/* Contextual Bandit */}
                <div className="mac-inset space-y-2.5 p-3.5">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <div className="flex items-center gap-2 text-xs font-semibold text-stone-800 dark:text-stone-100">
                        <span>在线自适应学习（Contextual Bandit · LinUCB）</span>
                        <span className="rounded-full bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300">
                          实验性
                        </span>
                      </div>
                      <p className="mt-0.5 text-[11px] text-stone-500 dark:text-stone-400">
                        自动捕捉手动切强重试、中止重发等隐式不满信号，并用轻量 LinUCB 评估同档位各模型回报；关闭时零写盘、不改分流，建议先开「影子模式」观察一致率。
                      </p>
                    </div>
                    <div className="flex items-center gap-2">
                      <select
                        aria-label="在线自适应学习模式"
                        value={banditMode}
                        onChange={(e) =>
                          setDraft({
                            ...draft,
                            routing: {
                              ...draft.routing,
                              bandit: {
                                ...(draft.routing.bandit ?? { mode: "off" }),
                                mode: e.target.value as BanditMode,
                              },
                            },
                          })
                        }
                        className="mac-input !w-auto !py-1 !text-xs"
                      >
                        <option value="off">关闭（默认）</option>
                        <option value="shadow">
                          影子模式（仅记录对比，不改实盘）
                        </option>
                        <option value="active">
                          在线自适应（动态排序健康候选）
                        </option>
                      </select>
                      <button
                        type="button"
                        onClick={() => {
                          void api
                            .resetBanditState()
                            .then((s) => {
                              setBanditStats(s);
                              setStatusMsg({
                                ok: true,
                                text: "已重置在线自适应学习权重与影子统计",
                              });
                            })
                            .catch(() => {});
                        }}
                        className="mac-btn-secondary !py-1 !text-[11px]"
                      >
                        重置权重
                      </button>
                    </div>
                  </div>
                  {banditMode !== "off" && (
                    <div className="space-y-2">
                      <label className="flex flex-wrap items-center gap-2 text-[11px] text-stone-600 dark:text-stone-300">
                        <span>遗忘因子（Discounted LinUCB）：</span>
                        <select
                          aria-label="遗忘因子"
                          value={String(
                            draft.routing.bandit?.discount_factor ?? 0.99,
                          )}
                          onChange={(e) =>
                            setDraft({
                              ...draft,
                              routing: {
                                ...draft.routing,
                                bandit: {
                                  ...(draft.routing.bandit ?? { mode: "shadow" }),
                                  discount_factor: Number(e.target.value),
                                },
                              },
                            })
                          }
                          className="mac-input !w-auto !py-1 !text-[11px]"
                        >
                          <option value="0.99">
                            0.99（均衡衰减 · 约 100 次有效窗口，推荐）
                          </option>
                          <option value="0.95">
                            0.95（快速适应 · 约 20 次有效窗口）
                          </option>
                          <option value="1">
                            1.00（不衰减 · 保留全部历史）
                          </option>
                        </select>
                        <span className="text-stone-400">
                          可用 <code className="font-mono">model-router-cli shadow-report</code> 回放调优
                        </span>
                      </label>
                      <label className="flex items-center gap-2 text-[11px] text-stone-600 dark:text-stone-300">
                        <input
                          type="checkbox"
                          checked={
                            draft.routing.bandit?.penalize_tool_errors ?? false
                          }
                          onChange={(e) =>
                            setDraft({
                              ...draft,
                              routing: {
                                ...draft.routing,
                                bandit: {
                                  ...(draft.routing.bandit ?? { mode: "shadow" }),
                                  penalize_tool_errors: e.target.checked,
                                },
                              },
                            })
                          }
                        />
                        <span>
                          将工具报错（ToolErrorEscalation）计入隐式惩罚（默认关闭；编程 Agent 正常编译/测试报错可能带来噪声）
                        </span>
                      </label>
                    </div>
                  )}
                  {banditStats && (
                    <div className="flex flex-wrap gap-4 border-t border-black/[0.06] pt-2 text-[11px] text-stone-600 dark:border-white/[0.08] dark:text-stone-300">
                      <span>
                        累计评估：
                        <strong className="font-mono">
                          {banditStats.total_decisions}
                        </strong>
                      </span>
                      <span>
                        影子一致率：
                        <strong className="font-mono">
                          {banditStats.agreement_rate != null
                            ? `${banditStats.agreement_rate}%`
                            : "暂无"}
                        </strong>
                      </span>
                      <span>
                        影子日志：
                        <strong className="font-mono">
                          {banditStats.shadow_log_entries ?? 0}
                        </strong>
                      </span>
                      <span>
                        隐式不满捕捉：
                        <strong className="font-mono">
                          {banditStats.implicit_penalties_detected}
                        </strong>
                      </span>
                      <span>
                        已学习模型数：
                        <strong className="font-mono">
                          {banditStats.arms.length}
                        </strong>
                      </span>
                    </div>
                  )}
                </div>
              </div>

              {/* Group B: Custom route group semantic enhancement */}
              <div className="space-y-3 rounded-2xl border border-black/[0.06] bg-black/[0.015] p-4 dark:border-white/[0.07] dark:bg-white/[0.02]">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <h3 className="text-xs font-semibold text-stone-700 dark:text-stone-200">
                    自定义路由组本地语义增强
                  </h3>
                  <span className="rounded-full bg-purple-500/10 px-2 py-0.5 text-[10px] font-medium text-purple-700 dark:text-purple-300">
                    仅作用于自定义路由组 route/&lt;id&gt;
                  </span>
                </div>

                <label className="block space-y-1">
                  <span className="flex cursor-pointer items-center gap-2 text-xs font-medium text-stone-700 dark:text-stone-200">
                    <input
                      type="checkbox"
                      aria-label="启用本地语义原型路由"
                      checked={l2bEnabled}
                      onChange={(e) =>
                        setDraft({
                          ...draft,
                          routing: {
                            ...draft.routing,
                            semantic_routing: {
                              ...(draft.routing.semantic_routing ?? {
                                enabled: false,
                              }),
                              enabled: e.target.checked,
                            },
                          },
                        })
                      }
                    />
                    启用本地语义原型路由（L2b，离线免费）
                  </span>
                  <span className="block text-[11px] leading-relaxed text-stone-400">
                    硬规则与本地词表未命中时，用本地向量匹配路由组角色的描述与正反示例（已缓存原型向量）；实时流量页写入的「语义反馈记忆库（L2a）」默认始终生效。
                  </span>
                </label>

                <div className="mac-inset space-y-2.5 p-3.5">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <div className="flex flex-wrap items-center gap-2 text-xs font-semibold text-stone-800 dark:text-stone-100">
                        <span>本地 ONNX 多语言句向量模型（按需加载）</span>
                        {semanticStatus && (
                          <span
                            className={`rounded-full px-2 py-0.5 text-[10px] font-medium ${
                              semanticStatus.onnx_loaded
                                ? "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300"
                                : "bg-stone-500/12 text-stone-600 dark:text-stone-300"
                            }`}
                          >
                            {semanticStatus.onnx_loaded
                              ? `ONNX 神经网络运行中 · ${semanticStatus.dim} 维`
                              : `当前：内置轻量哈希 · ${semanticStatus.dim} 维`}
                          </span>
                        )}
                      </div>
                      <p className="mt-0.5 text-[11px] text-stone-500 dark:text-stone-400">
                        加载真实 ONNX 句向量模型（如 Multilingual-E5-small INT8，约 118 MB）后，可理解同义改写与中英跨语种；加载后会自动重算已有语义记忆库的向量。
                      </p>
                    </div>
                    <div className="flex flex-wrap items-center gap-1.5">
                      <button
                        type="button"
                        disabled={onnxBusy}
                        onClick={() => {
                          setOnnxBusy(true);
                          setStatusMsg(null);
                          void api
                            .downloadDefaultOnnxModel(true)
                            .then((st) => {
                              setSemanticStatus(st);
                              if (st.model_path)
                                setOnnxPathInput(st.model_path);
                              setStatusMsg({
                                ok: true,
                                text: "已通过国内镜像下载并启用本地 ONNX 句向量模型",
                              });
                            })
                            .catch((err) =>
                              setStatusMsg({
                                ok: false,
                                text:
                                  err instanceof Error
                                    ? err.message
                                    : String(err),
                              }),
                            )
                            .finally(() => setOnnxBusy(false));
                        }}
                        className="mac-btn-primary !py-1 !text-[11px]"
                      >
                        {onnxBusy ? "下载/加载中..." : "国内镜像下载 E5-small"}
                      </button>
                      <button
                        type="button"
                        disabled={onnxBusy}
                        onClick={() => {
                          setOnnxBusy(true);
                          setStatusMsg(null);
                          void api
                            .downloadDefaultOnnxModel(false)
                            .then((st) => {
                              setSemanticStatus(st);
                              if (st.model_path)
                                setOnnxPathInput(st.model_path);
                              setStatusMsg({
                                ok: true,
                                text: "已通过官方源下载并启用本地 ONNX 句向量模型",
                              });
                            })
                            .catch((err) =>
                              setStatusMsg({
                                ok: false,
                                text:
                                  err instanceof Error
                                    ? err.message
                                    : String(err),
                              }),
                            )
                            .finally(() => setOnnxBusy(false));
                        }}
                        className="mac-btn-secondary !py-1 !text-[11px]"
                      >
                        官方源下载
                      </button>
                      {semanticStatus?.onnx_loaded && (
                        <button
                          type="button"
                          disabled={onnxBusy}
                          onClick={() => {
                            setOnnxBusy(true);
                            void api
                              .unloadOnnxModel()
                              .then((st) => {
                                setSemanticStatus(st);
                                setStatusMsg({
                                  ok: true,
                                  text: "已切回内置轻量向量引擎",
                                });
                              })
                              .finally(() => setOnnxBusy(false));
                          }}
                          className="mac-btn-secondary !py-1 !text-[11px]"
                        >
                          切回轻量内置
                        </button>
                      )}
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center gap-2 pt-0.5">
                    <input
                      type="text"
                      value={onnxPathInput}
                      onChange={(e) => setOnnxPathInput(e.target.value)}
                      placeholder="或手动填写本地 .onnx 模型路径（同目录需有 tokenizer.json）"
                      className="mac-input min-w-[260px] flex-1 !py-1 font-mono !text-[11px]"
                    />
                    <button
                      type="button"
                      disabled={onnxBusy || !onnxPathInput.trim()}
                      onClick={() => {
                        setOnnxBusy(true);
                        setStatusMsg(null);
                        void api
                          .loadLocalOnnxModel(onnxPathInput.trim(), null)
                          .then((st) => {
                            setSemanticStatus(st);
                            setStatusMsg({
                              ok: true,
                              text: "已加载指定本地 ONNX 句向量模型并重算记忆库",
                            });
                          })
                          .catch((err) =>
                            setStatusMsg({
                              ok: false,
                              text:
                                err instanceof Error
                                  ? err.message
                                  : String(err),
                            }),
                          )
                          .finally(() => setOnnxBusy(false));
                      }}
                      className="mac-btn-secondary !py-1 !text-[11px]"
                    >
                      加载本地模型
                    </button>
                  </div>
                </div>
              </div>

              {/* Group C: Connection retries, Affinity & Alias Map */}
              <div className="space-y-3 rounded-2xl border border-black/[0.06] bg-black/[0.015] p-4 dark:border-white/[0.07] dark:bg-white/[0.02]">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <h3 className="text-xs font-semibold text-stone-700 dark:text-stone-200">
                    底层连接、状态亲和与自定义模型别名
                  </h3>
                  <span className="rounded-full bg-stone-500/10 px-2 py-0.5 text-[10px] font-medium text-stone-600 dark:text-stone-300">
                    全局生效
                  </span>
                </div>

                <div className="grid grid-cols-1 gap-3 text-xs sm:grid-cols-4">
                  <label className="space-y-1">
                    <span className="text-[11px] text-stone-500">
                      默认最大输出 Token
                    </span>
                    <input
                      type="number"
                      value={draft.routing.default_max_output_tokens}
                      onChange={(e) =>
                        setDraft({
                          ...draft,
                          routing: {
                            ...draft.routing,
                            default_max_output_tokens:
                              Number(e.target.value) || 1024,
                          },
                        })
                      }
                      className="mac-input font-mono tabular-nums"
                    />
                  </label>

                  <label className="space-y-1">
                    <span className="text-[11px] text-stone-500">
                      建连未受理额外候选次数
                    </span>
                    <input
                      type="number"
                      value={draft.routing.max_connect_retries}
                      onChange={(e) =>
                        setDraft({
                          ...draft,
                          routing: {
                            ...draft.routing,
                            max_connect_retries: Math.max(
                              0,
                              Number(e.target.value) || 0,
                            ),
                          },
                        })
                      }
                      className="mac-input font-mono tabular-nums"
                    />
                  </label>

                  <label className="space-y-1">
                    <span className="text-[11px] text-stone-500">
                      状态亲和 TTL（秒）
                    </span>
                    <input
                      type="number"
                      value={draft.routing.affinity_ttl_secs}
                      onChange={(e) =>
                        setDraft({
                          ...draft,
                          routing: {
                            ...draft.routing,
                            affinity_ttl_secs: Number(e.target.value) || 3600,
                          },
                        })
                      }
                      className="mac-input font-mono tabular-nums"
                    />
                  </label>

                  <label className="space-y-1">
                    <span className="text-[11px] text-stone-500">
                      状态亲和容量上限
                    </span>
                    <input
                      type="number"
                      value={draft.routing.affinity_capacity}
                      onChange={(e) =>
                        setDraft({
                          ...draft,
                          routing: {
                            ...draft.routing,
                            affinity_capacity: Number(e.target.value) || 1024,
                          },
                        })
                      }
                      className="mac-input font-mono tabular-nums"
                    />
                  </label>
                </div>

                {/* Custom Alias Map */}
                <div className="space-y-2 border-t border-black/[0.06] pt-3 text-xs dark:border-white/[0.08]">
                  <div className="font-medium text-stone-600 dark:text-stone-300">
                    自定义模型别名映射表（如将客户端内置名映射为 auto / fast / strong）
                  </div>
                  <div className="flex flex-wrap gap-2">
                    <input
                      type="text"
                      value={newMapKey}
                      onChange={(e) => setNewMapKey(e.target.value)}
                      placeholder="例如 gpt-4o-mini"
                      className="mac-input !w-auto min-w-[180px] !py-1 font-mono !text-xs"
                    />
                    <select
                      value={newMapVal}
                      onChange={(e) =>
                        setNewMapVal(e.target.value as ModelAlias)
                      }
                      className="mac-input !w-auto !py-1 !text-xs"
                    >
                      <option value="auto">→ auto</option>
                      <option value="fast">→ fast</option>
                      <option value="strong">→ strong</option>
                    </select>
                    <button
                      type="button"
                      onClick={addAliasEntry}
                      className="mac-btn-secondary !py-1 !text-xs"
                    >
                      添加映射
                    </button>
                  </div>

                  {Object.keys(draft.routing.model_alias_map).length > 0 && (
                    <div className="flex flex-wrap gap-2 pt-1">
                      {Object.entries(draft.routing.model_alias_map).map(
                        ([k, v]) => (
                          <span
                            key={k}
                            className="inline-flex items-center gap-1.5 rounded-md bg-stone-100 px-2 py-1 font-mono text-[11px] dark:bg-stone-800"
                          >
                            {k} → {v}
                            <button
                              type="button"
                              onClick={() => removeAliasEntry(k)}
                              className="text-stone-400 hover:text-rose-500"
                            >
                              ×
                            </button>
                          </span>
                        ),
                      )}
                    </div>
                  )}
                </div>
              </div>

              <div className="flex justify-end">
                <button
                  type="button"
                  disabled={saving || applyingPreset !== null}
                  onClick={handleSave}
                  className="mac-btn-primary !text-xs"
                >
                  <Save className="h-3.5 w-3.5" />
                  {saving ? "保存中..." : "保存高级选项并生效"}
                </button>
              </div>
            </div>
          )}
        </div>
      </section>

      {/* Local Server & Security */}
      <section className="mac-card space-y-4 p-5">
        <h2 className="text-[14px] font-semibold">本机端口与安全</h2>
        <div className="grid grid-cols-1 gap-3 text-xs sm:grid-cols-3">
          <label className="space-y-1">
            <span className="text-[11px] text-slate-500">
              监听地址（默认仅限回环 127.0.0.1 / [::1]）
            </span>
            <input
              type="text"
              value={draft.server.listen}
              onChange={(e) =>
                setDraft({
                  ...draft,
                  server: { ...draft.server, listen: e.target.value },
                })
              }
              className="w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 font-mono dark:border-slate-700 dark:bg-slate-950"
            />
          </label>

          <label className="space-y-1">
            <span className="text-[11px] text-slate-500">网关令牌引用名</span>
            <input
              type="text"
              value={draft.server.token_env}
              onChange={(e) =>
                setDraft({
                  ...draft,
                  server: { ...draft.server, token_env: e.target.value },
                })
              }
              className="w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 font-mono dark:border-slate-700 dark:bg-slate-950"
            />
          </label>

          <label className="space-y-1">
            <span className="text-[11px] text-slate-500">令牌读取来源</span>
            <select
              value={draft.server.token_source}
              onChange={(e) =>
                setDraft({
                  ...draft,
                  server: {
                    ...draft.server,
                    token_source: e.target.value as SecretSource,
                  },
                })
              }
              className="w-full rounded-md border border-slate-200 bg-white px-2.5 py-1.5 dark:border-slate-700 dark:bg-slate-800"
            >
              <option value="env_or_keyring">凭据库优先 / 环境变量</option>
              <option value="keyring">仅系统凭据库（Windows / macOS）</option>
              <option value="env">仅环境变量</option>
            </select>
          </label>
        </div>

        <LocalTokenControl
          tokenKeyName={tokenKeyName}
          tokenSource={draft.server.token_source}
          localTokenStatus={localTokenStatus}
          gatewayRunning={gatewayRunning}
          mockActive={mockActive}
          onRefreshSecrets={onRefreshSecrets}
          onFeedback={setStatusMsg}
        />

        <div className="flex flex-wrap gap-6 text-xs">
          <label className="flex items-center gap-2">
            <input
              type="checkbox"
              checked={draft.server.responses}
              onChange={(e) =>
                setDraft({
                  ...draft,
                  server: { ...draft.server, responses: e.target.checked },
                })
              }
            />
            <span>启用 POST /v1/responses</span>
          </label>
          <label className="flex items-center gap-2">
            <input
              type="checkbox"
              checked={draft.server.messages}
              onChange={(e) =>
                setDraft({
                  ...draft,
                  server: { ...draft.server, messages: e.target.checked },
                })
              }
            />
            <span>启用 POST /v1/messages</span>
          </label>
          <label className="flex items-center gap-2">
            <span>Chat Completions：</span>
            <select
              value={
                draft.server.chat === null
                  ? "auto"
                  : draft.server.chat
                    ? "on"
                    : "off"
              }
              onChange={(e) =>
                setDraft({
                  ...draft,
                  server: {
                    ...draft.server,
                    chat:
                      e.target.value === "auto"
                        ? null
                        : e.target.value === "on",
                  },
                })
              }
              className="rounded-md border border-slate-200 bg-white px-2 py-1 dark:border-slate-700 dark:bg-slate-800"
            >
              <option value="auto">自动（任一上游协议启用时开启）</option>
              <option value="on">始终开启</option>
              <option value="off">关闭</option>
            </select>
          </label>
        </div>
      </section>

      {/* Desktop Behavior & Diagnostics */}
      <section className="mac-card space-y-4 p-5">
        <h2 className="text-[14px] font-semibold">桌面行为与诊断</h2>
        <div className="flex flex-wrap items-center justify-between gap-4 text-xs">
          <label className="flex items-center gap-2">
            <input
              type="checkbox"
              checked={appSettings.close_to_tray}
              onChange={(e) =>
                void onSaveAppSettings({
                  ...appSettings,
                  close_to_tray: e.target.checked,
                })
              }
            />
            <span>点击关闭按钮时最小化到系统托盘（网关继续在后台运行）</span>
          </label>

          <label className="flex items-center gap-2">
            <input
              type="checkbox"
              checked={appSettings.autostart_gateway}
              onChange={(e) =>
                void onSaveAppSettings({
                  ...appSettings,
                  autostart_gateway: e.target.checked,
                })
              }
            />
            <span>应用启动时自动启动网关（已接入的客户端依赖它）</span>
          </label>

          <label className="flex items-center gap-2">
            <span className="text-slate-500">外观主题：</span>
            <select
              value={appSettings.theme}
              onChange={(e) =>
                void onSaveAppSettings({
                  ...appSettings,
                  theme: e.target.value as AppSettings["theme"],
                })
              }
              className="rounded-md border border-slate-200 bg-white px-2.5 py-1 dark:border-slate-700 dark:bg-slate-800"
            >
              <option value="system">跟随系统</option>
              <option value="light">浅色模式</option>
              <option value="dark">深色模式</option>
            </select>
          </label>
        </div>

        <div className="flex flex-wrap items-center gap-2 pt-1">
          <button
            type="button"
            onClick={() => void api.openConfigDir()}
            className="inline-flex items-center gap-1.5 rounded-lg border border-slate-200 px-3 py-1.5 text-xs font-medium hover:bg-slate-50 dark:border-slate-700 dark:hover:bg-slate-800"
          >
            <FolderOpen className="h-3.5 w-3.5" />
            打开配置目录
          </button>
          <button
            type="button"
            onClick={handleExportDiag}
            className="inline-flex items-center gap-1.5 rounded-lg border border-slate-200 px-3 py-1.5 text-xs font-medium hover:bg-slate-50 dark:border-slate-700 dark:hover:bg-slate-800"
          >
            <FileDown className="h-3.5 w-3.5" />
            导出脱敏诊断报告
          </button>
        </div>

        {diagResult && (
          <div className="rounded-lg border border-emerald-200 bg-emerald-50 p-3 text-xs text-emerald-800 dark:border-emerald-800 dark:bg-emerald-950/40 dark:text-emerald-200">
            <div>
              已导出至：<code className="font-mono">{diagResult.saved_path}</code>
            </div>
            <div className="mt-0.5">
              脱敏哨兵扫描：发现敏感密钥泄露 {diagResult.sentinel_leaks_found} 处
            </div>
          </div>
        )}
      </section>
    </div>
  );
}
