import { useEffect, useState } from "react";
import {
  CheckCircle2,
  FileDown,
  FolderOpen,
  Save,
  ShieldAlert,
} from "lucide-react";
import { LocalTokenControl } from "../components/LocalTokenControl";
import { api } from "../lib/tauri";
import type {
  AppSettings,
  Config,
  DiagnosticExportResult,
  DifficultyPolicy,
  ModelAlias,
  SecretSource,
  SecretStatusItem,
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
  const [statusMsg, setStatusMsg] = useState<{
    ok: boolean;
    text: string;
  } | null>(null);
  const [diagResult, setDiagResult] = useState<DiagnosticExportResult | null>(
    null,
  );

  // 外部配置变化（其它页保存、模拟模式切换等）时同步草稿，保留保存反馈。
  useEffect(() => {
    setDraft(structuredClone(config));
  }, [config]);

  const tokenKeyName =
    draft.server.token_env.trim() || config.server.token_env;
  const localTokenStatus = secretStatuses.find(
    (s) => s.key_name === tokenKeyName,
  );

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
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
        <div>
          <h1 className="text-base font-semibold">规则护栏与系统设置</h1>
          <p className="text-xs text-slate-500 dark:text-slate-400">
            配置文件路径：<code className="font-mono">{configPath}</code>
          </p>
        </div>
        <button
          type="button"
          disabled={saving}
          onClick={handleSave}
          className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3.5 py-1.5 text-xs font-semibold text-white hover:bg-blue-700 disabled:opacity-60"
        >
          <Save className="h-3.5 w-3.5" />
          {saving ? "保存中..." : "保存并应用服务配置"}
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

      {/* Routing Guardrails */}
      <section className="space-y-4 rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
        <h2 className="text-sm font-semibold">路由护栏与别名映射</h2>
        <div className="grid grid-cols-1 gap-3 text-xs sm:grid-cols-3">
          <label className="space-y-1">
            <span className="text-[11px] text-slate-500">基础路由难度策略</span>
            <select
              value={draft.routing.difficulty_policy ?? "balanced"}
              onChange={(e) =>
                setDraft({
                  ...draft,
                  routing: {
                    ...draft.routing,
                    difficulty_policy: e.target.value as DifficultyPolicy,
                  },
                })
              }
              className="w-full rounded-md border border-slate-200 bg-white px-2.5 py-1.5 dark:border-slate-700 dark:bg-slate-800"
            >
              <option value="balanced">均衡推荐（balanced）</option>
              <option value="conservative">保守旗舰（conservative）</option>
              <option value="cost_first">省钱优先（cost_first）</option>
            </select>
            <span className="block leading-relaxed text-slate-500">
              均衡模式让日常短请求走 Flash，复杂/高风险任务及最近复杂上下文中的追问走旗舰；保守模式对未明确分类的请求默认旗舰；省钱优先默认走 Flash，仅在工具错误、未完成工具轮次、明确复杂信号或高复杂度时升旗舰。状态绑定与工具轮次安全护栏始终优先。
            </span>
          </label>
          <label className="space-y-1">
            <span className="text-[11px] text-slate-500">默认最大输出 Token</span>
            <input
              type="number"
              value={draft.routing.default_max_output_tokens}
              onChange={(e) =>
                setDraft({
                  ...draft,
                  routing: {
                    ...draft.routing,
                    default_max_output_tokens: Number(e.target.value) || 1024,
                  },
                })
              }
              className="w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 font-mono tabular-nums dark:border-slate-700 dark:bg-slate-950"
            />
          </label>

          <label className="space-y-1">
            <span className="text-[11px] text-slate-500">
              单请求费用估算上限 (USD，留空关闭)
            </span>
            <input
              type="number"
              step="0.01"
              value={draft.routing.max_request_cost_usd ?? ""}
              placeholder="不限制"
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
              className="w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 font-mono tabular-nums dark:border-slate-700 dark:bg-slate-950"
            />
          </label>

          <label className="space-y-1">
            <span className="text-[11px] text-slate-500">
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
              className="w-full rounded-md border border-slate-200 bg-white px-2.5 py-1.5 dark:border-slate-700 dark:bg-slate-800"
            >
              <option value="reject">严格拒绝 (400 invalid_model_alias)</option>
              <option value="map_to_auto">自动映射到 auto（兼容内置模型名）</option>
            </select>
          </label>

          <label className="space-y-1">
            <span className="text-[11px] text-slate-500">
              建连未受理时的额外候选次数
            </span>
            <input
              type="number"
              value={draft.routing.max_connect_retries}
              onChange={(e) =>
                setDraft({
                  ...draft,
                  routing: {
                    ...draft.routing,
                    max_connect_retries: Math.max(0, Number(e.target.value) || 0),
                  },
                })
              }
              className="w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 font-mono tabular-nums dark:border-slate-700 dark:bg-slate-950"
            />
          </label>

          <label className="space-y-1">
            <span className="text-[11px] text-slate-500">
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
              className="w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 font-mono tabular-nums dark:border-slate-700 dark:bg-slate-950"
            />
          </label>

          <label className="space-y-1">
            <span className="text-[11px] text-slate-500">状态亲和容量上限</span>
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
              className="w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 font-mono tabular-nums dark:border-slate-700 dark:bg-slate-950"
            />
          </label>
        </div>

        {/* Custom Alias Map */}
        <div className="space-y-2 border-t border-slate-100 pt-3 text-xs dark:border-slate-800">
          <div className="font-medium text-slate-600 dark:text-slate-300">
            自定义模型别名映射表（如将客户端内置名映射为 auto / fast / strong）
          </div>
          <div className="flex flex-wrap gap-2">
            <input
              type="text"
              value={newMapKey}
              onChange={(e) => setNewMapKey(e.target.value)}
              placeholder="例如 gpt-4o-mini"
              className="rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1 font-mono dark:border-slate-700 dark:bg-slate-950"
            />
            <select
              value={newMapVal}
              onChange={(e) => setNewMapVal(e.target.value as ModelAlias)}
              className="rounded-md border border-slate-200 bg-white px-2 py-1 dark:border-slate-700 dark:bg-slate-800"
            >
              <option value="auto">→ auto</option>
              <option value="fast">→ fast</option>
              <option value="strong">→ strong</option>
            </select>
            <button
              type="button"
              onClick={addAliasEntry}
              className="rounded-md border border-slate-200 px-3 py-1 font-medium hover:bg-slate-50 dark:border-slate-700 dark:hover:bg-slate-800"
            >
              添加映射
            </button>
          </div>

          {Object.keys(draft.routing.model_alias_map).length > 0 && (
            <div className="flex flex-wrap gap-2 pt-1">
              {Object.entries(draft.routing.model_alias_map).map(([k, v]) => (
                <span
                  key={k}
                  className="inline-flex items-center gap-1.5 rounded-md bg-slate-100 px-2 py-1 font-mono text-[11px] dark:bg-slate-800"
                >
                  {k} → {v}
                  <button
                    type="button"
                    onClick={() => removeAliasEntry(k)}
                    className="text-slate-400 hover:text-rose-500"
                  >
                    ×
                  </button>
                </span>
              ))}
            </div>
          )}
        </div>
      </section>

      {/* Local Server & Security */}
      <section className="space-y-4 rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
        <h2 className="text-sm font-semibold">本机服务、端口与安全边界</h2>
        <div className="grid grid-cols-1 gap-3 text-xs sm:grid-cols-3">
          <label className="space-y-1">
            <span className="text-[11px] text-slate-500">
              监听地址（强制仅限回环 127.0.0.1 / [::1]）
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
              <option value="keyring">仅 Windows 凭据库</option>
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
      <section className="space-y-4 rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
        <h2 className="text-sm font-semibold">桌面行为与脱敏诊断</h2>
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
              <option value="system">跟随 Windows 系统</option>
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
