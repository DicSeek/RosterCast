import { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  ChevronDown,
  ChevronRight,
  Copy,
  Check,
  RefreshCw,
} from "lucide-react";
import { LocalTokenControl } from "../components/LocalTokenControl";
import { api } from "../lib/tauri";
import type {
  ClientDetectionItem,
  ClientSnippet,
  Config,
  SecretSource,
  SecretStatusItem,
} from "../lib/types";

interface ClientsPageProps {
  config: Config | null;
  tokenKeyName: string;
  tokenSource: SecretSource;
  secretStatuses: SecretStatusItem[];
  gatewayRunning: boolean;
  mockActive: boolean;
  onRefreshSecrets: () => Promise<void>;
}

/** 开关：打开 = 客户端配置指向本网关。 */
function Toggle({
  on,
  disabled,
  busy,
  title,
  onChange,
}: {
  on: boolean;
  disabled: boolean;
  busy: boolean;
  title: string;
  onChange: () => void;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={on}
      aria-label={title}
      disabled={disabled || busy}
      onClick={onChange}
      title={title}
      className={`relative inline-flex h-6 w-11 shrink-0 items-center rounded-full border transition-colors disabled:cursor-not-allowed disabled:opacity-50 ${
        on
          ? "border-emerald-600 bg-emerald-600"
          : "border-slate-300 bg-slate-200 dark:border-slate-600 dark:bg-slate-700"
      }`}
    >
      <span
        className={`inline-block rounded-full bg-white shadow transition-transform ${
          on ? "translate-x-[22px]" : "translate-x-[2px]"
        }`}
        style={{ height: 18, width: 18 }}
      />
    </button>
  );
}

const PROTOCOL_STYLE: Record<string, string> = {
  Messages: "bg-violet-500/15 text-violet-700 dark:text-violet-300",
  Responses: "bg-sky-500/15 text-sky-700 dark:text-sky-300",
  "Chat Completions": "bg-teal-500/15 text-teal-700 dark:text-teal-300",
};

function ProtocolTag({ label }: { label: string }) {
  return (
    <span
      className={`inline-flex items-center rounded px-1.5 py-0.5 font-mono text-[11px] font-medium ${
        PROTOCOL_STYLE[label] ?? "bg-slate-500/15 text-slate-700 dark:text-slate-300"
      }`}
    >
      {label}
    </span>
  );
}

function baseOf(url: string): string {
  return url.replace(/\/+$/, "");
}

function routeCompatibilityError(
  config: Config | null,
  clientId: string,
  targetModel: string,
): string | null {
  if (!targetModel.startsWith("route/")) return null;
  if (!config) return "配置尚未加载，无法验证该路由组。";
  const groupId = targetModel.slice("route/".length);
  const group = config.route_groups.find((candidate) => candidate.id === groupId && candidate.enabled);
  if (!group) return "该路由组当前不存在或已停用。";
  const allowed = clientId === "codex-cli" || clientId === "codex-desktop"
    ? ["responses"]
    : ["responses", "messages"];
  const compatible = group.members.some((member) => {
    const model = config.models.find((candidate) => candidate.provider === member.provider && candidate.id === member.id);
    const provider = config.providers.find((candidate) => candidate.name === member.provider);
    return Boolean(model && provider && allowed.includes(provider.protocol));
  });
  if (compatible) return null;
  return clientId === "codex-cli" || clientId === "codex-desktop"
    ? "此路由组没有 Responses 协议成员，Codex 无法使用。"
    : "此路由组没有可服务该客户端入站协议的成员。";
}

export function ClientsPage({
  config,
  tokenKeyName,
  tokenSource,
  secretStatuses,
  gatewayRunning,
  mockActive,
  onRefreshSecrets,
}: ClientsPageProps) {
  const [detections, setDetections] = useState<ClientDetectionItem[]>([]);
  const [snippets, setSnippets] = useState<ClientSnippet[]>([]);
  const [detecting, setDetecting] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [feedback, setFeedback] = useState<{ ok: boolean; text: string } | null>(null);
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [selectedModels, setSelectedModels] = useState<Record<string, string>>({});
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const loadSeq = useRef(0);
  const mounted = useRef(true);

  // 切页时用后端带 TTL 的缓存；只有「重新检测」按钮绕过缓存（P1-10）。
  const load = useCallback(async (forceRedetect = false) => {
    const seq = ++loadSeq.current;
    setDetecting(true);
    setLoadError(null);
    try {
      const access = await api.loadClientAccess(forceRedetect);
      if (!mounted.current || seq !== loadSeq.current) return;
      setDetections(access.detections);
      setSnippets(access.snippets);
    } catch (err) {
      if (!mounted.current || seq !== loadSeq.current) return;
      setLoadError(err instanceof Error ? err.message : String(err));
    } finally {
      if (mounted.current && seq === loadSeq.current) setDetecting(false);
    }
  }, []);

  useEffect(() => {
    mounted.current = true;
    void load();
    return () => {
      mounted.current = false;
    };
  }, [load]);

  const refreshSecrets = useCallback(async () => {
    await onRefreshSecrets();
    await load(true);
  }, [load, onRefreshSecrets]);

  const connect = async (
    det: ClientDetectionItem,
    targetModel = "auto",
    updating = false,
  ) => {
    if (busyId) return;
    setBusyId(det.id);
    setFeedback(null);
    try {
      const out = await api.connectClient(det.id, targetModel);
      const backupNote = out.config_was_absent
        ? out.backup_created
          ? "此前没有配置文件，已新建（断开时会删除）。"
          : "仍保留首次接入前“配置文件不存在”的恢复标记。"
        : out.backup_created
          ? "原配置已备份。"
          : "已保留首次接入前的原配置备份。";
      setFeedback({
        ok: true,
        text: `${updating ? "已更新" : "已接入"} ${det.name}。${backupNote}请重启 ${det.name} 使配置生效。`,
      });
      await load(true);
    } catch (err) {
      setFeedback({ ok: false, text: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusyId(null);
    }
  };

  const toggle = async (det: ClientDetectionItem, targetModel: string) => {
    if (busyId) return;
    if (det.imported || det.managed || det.has_backup) {
      setBusyId(det.id);
      setFeedback(null);
      try {
        const out = await api.disconnectClient(det.id);
        setFeedback({
          ok: true,
          text: out.restored_from
            ? `已断开 ${det.name}：配置已恢复为接入前的状态。`
            : `已断开 ${det.name}：未找到备份，已移除本网关写入的配置项。`,
        });
        await load(true);
      } catch (err) {
        setFeedback({ ok: false, text: err instanceof Error ? err.message : String(err) });
      } finally {
        setBusyId(null);
      }
    } else {
      await connect(det, targetModel);
    }
  };

  const copy = async (id: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedId(id);
      setTimeout(() => setCopiedId(null), 1800);
    } catch {
      // ignore
    }
  };

  const detectionMap = new Map(detections.map((d) => [d.id, d]));
  const rows = snippets.map((s) => ({ snippet: s, det: detectionMap.get(s.id) }));
  const enabledRouteGroups = config?.route_groups.filter((group) => group.enabled) ?? [];
  const enabledRouteModels = new Set(enabledRouteGroups.map((group) => `route/${group.id}`));
  const localTokenStatus = secretStatuses.find((s) => s.key_name === tokenKeyName);
  const tokenKnown = localTokenStatus !== undefined;
  const tokenConfigured = localTokenStatus?.configured === true;

  return (
    <div className="mx-auto max-w-4xl space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
        <div>
          <h1 className="text-base font-semibold">客户端接入</h1>
          <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
            打开开关即把客户端配置指向本网关（写入前自动备份），关闭开关即恢复。
            检测始终只读；灰色的客户端未在本机检测到。
          </p>
        </div>
        <button
          type="button"
          disabled={detecting || busyId !== null}
          onClick={() => void load(true)}
          className="inline-flex items-center gap-1.5 rounded-lg border border-slate-200 px-3 py-1.5 text-xs font-semibold hover:bg-slate-50 disabled:opacity-60 dark:border-slate-700 dark:hover:bg-slate-800"
        >
          <RefreshCw className={`h-3.5 w-3.5 ${detecting ? "animate-spin" : ""}`} />
          重新检测
        </button>
      </div>

      {mockActive && (
        <div className="rounded-xl border border-amber-300 bg-amber-50 px-4 py-2.5 text-xs text-amber-800 dark:border-amber-800 dark:bg-amber-950/40 dark:text-amber-200">
          演示模式不会写入真实客户端配置；已管理的客户端仍可关闭开关恢复。
        </div>
      )}

      {!mockActive && (
        <div className="rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
          <LocalTokenControl
            tokenKeyName={tokenKeyName}
            tokenSource={tokenSource}
            localTokenStatus={localTokenStatus}
            gatewayRunning={gatewayRunning}
            mockActive={mockActive}
            onRefreshSecrets={refreshSecrets}
            onFeedback={setFeedback}
            helperText="接入时会按客户端支持的方式保存本机网关令牌，不在界面回显。令牌轮换后，请在对应客户端详情中刷新令牌。"
          />
        </div>
      )}

      {loadError && (
        <div className="rounded-xl border border-rose-300 bg-rose-50 px-4 py-2.5 text-xs text-rose-800 dark:border-rose-800 dark:bg-rose-950/50 dark:text-rose-200">
          {loadError}
        </div>
      )}
      {feedback && (
        <div
          className={`rounded-xl border px-4 py-2.5 text-xs ${
            feedback.ok
              ? "border-emerald-300 bg-emerald-50 text-emerald-800 dark:border-emerald-800 dark:bg-emerald-950/40 dark:text-emerald-200"
              : "border-rose-300 bg-rose-50 text-rose-800 dark:border-rose-800 dark:bg-rose-950/50 dark:text-rose-200"
          }`}
        >
          {feedback.text}
        </div>
      )}

      <div className="overflow-hidden rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900">
        <ul className="divide-y divide-slate-100 dark:divide-slate-800">
          {rows.map(({ snippet, det }) => {
            const installed = det?.installed ?? false;
            const imported = det?.imported ?? false;
            const managed = det?.managed ?? det?.has_backup ?? false;
            const on = imported || managed;
            const busy = busyId === snippet.id;
            const open = expanded[snippet.id] ?? false;
            const storedSelection = selectedModels[snippet.id];
            const detectedModel = det?.model;
            const selectionIsAvailable = (value: string | null | undefined) =>
              value === "auto" || (value?.startsWith("route/") && enabledRouteModels.has(value));
            const selectedModel = selectionIsAvailable(storedSelection)
              ? storedSelection!
              : selectionIsAvailable(detectedModel)
                ? detectedModel!
                : "auto";
            const modelCompatibilityError = routeCompatibilityError(config, snippet.id, selectedModel);
            const modelLabel = detectedModel ?? (imported ? "auto" : null);
            const canDisconnect = on;
            const canConnect =
              !mockActive &&
              Boolean(det?.importable) &&
              installed &&
              Boolean(det?.endpoint_ready) &&
              tokenKnown &&
              tokenConfigured &&
              !modelCompatibilityError;
            const canToggle = canDisconnect || canConnect;
            const blockedReason = canDisconnect
              ? imported
                ? "关闭开关即断开并恢复接入前的配置"
                : "关闭开关即清理本次接入并恢复"
              : !det
                ? "尚未完成检测"
                : mockActive
                  ? "演示模式不会写入真实客户端配置"
                  : !installed
                    ? "未在本机检测到该客户端"
                    : !det.importable
                      ? snippet.id === "claude-desktop"
                        ? det.config_path
                          ? "请先在 Claude Desktop 启用第三方推理（3P）模式"
                          : "仅支持 Windows Claude Desktop 3P 接入"
                        : "此客户端暂不支持开关接入，请展开详情手动配置"
                      : !det.endpoint_ready
                        ? "网关未启用该客户端所需的入口协议"
                        : !tokenKnown
                          ? "正在读取本机网关令牌状态"
                          : !tokenConfigured
                            ? "本机网关令牌尚未配置"
                            : modelCompatibilityError ?? "打开开关接入本网关";
            const modelChanged = on && selectedModel !== (detectedModel ?? (imported ? "auto" : null));
            return (
              <li
                key={snippet.id}
                className={`px-4 py-3 transition-colors ${open ? "bg-slate-50 dark:bg-slate-800/40" : ""} ${
                  !installed ? "opacity-60" : ""
                }`}
              >
                <div className="flex items-center gap-3">
                  <button
                    type="button"
                    onClick={() =>
                      setExpanded((e) => ({ ...e, [snippet.id]: !open }))
                    }
                    aria-expanded={open}
                    className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded text-slate-400 hover:bg-slate-200 hover:text-slate-700 dark:hover:bg-slate-700 dark:hover:text-slate-200"
                    title={open ? "收起" : "详情"}
                  >
                    {open ? <ChevronDown className="h-4 w-4" /> : <ChevronRight className="h-4 w-4" />}
                  </button>

                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="text-sm font-semibold">{snippet.title}</span>
                      <ProtocolTag label={snippet.protocol_label} />
                    </div>
                    <div className="mt-0.5 flex flex-wrap items-center gap-x-3 gap-y-0.5 text-xs text-slate-500 dark:text-slate-400">
                      {!installed ? (
                        <span className="inline-flex items-center gap-1.5">
                          <span className="h-2 w-2 rounded-full bg-slate-300 dark:bg-slate-600" />
                          未检测到安装
                        </span>
                      ) : managed && !det?.auth_current ? (
                        <span className="inline-flex items-center gap-1.5 font-medium text-amber-700 dark:text-amber-300">
                          <AlertTriangle className="h-3 w-3" />
                          令牌已变更 · 需刷新接入
                        </span>
                      ) : imported ? (
                        <span className="inline-flex items-center gap-1.5 font-medium text-emerald-700 dark:text-emerald-300">
                          <span className="h-2 w-2 rounded-full bg-emerald-500" />
                          已接入{modelLabel ? ` · ${modelLabel}` : ""}
                        </span>
                      ) : managed ? (
                        <span className="inline-flex items-center gap-1.5 font-medium text-amber-700 dark:text-amber-300">
                          <span className="h-2 w-2 rounded-full bg-amber-500" />
                          已管理 · 可恢复
                        </span>
                      ) : (
                        <span className="inline-flex items-center gap-1.5 text-slate-600 dark:text-slate-300">
                          <span className="h-2 w-2 rounded-full bg-slate-400 dark:bg-slate-500" />
                          未接入{modelLabel ? ` · ${modelLabel}` : ""}
                        </span>
                      )}
                      {installed && !imported && det?.points_to ? (
                        <span className="text-slate-500 dark:text-slate-400">
                          现指向其它地址 <code className="font-mono">{baseOf(det.points_to)}</code>
                        </span>
                      ) : (
                        <span className="truncate font-mono text-[11px]">{snippet.base_url}</span>
                      )}
                      {installed && (snippet.id === "codex-desktop" || snippet.id === "codex-cli") && (
                        <span>桌面版与 CLI 共用配置和开关状态</span>
                      )}
                      {installed && !on && !canConnect && (
                        <span className="inline-flex items-center gap-1 text-amber-700 dark:text-amber-300">
                          <AlertTriangle className="h-3 w-3" />
                          {blockedReason}
                        </span>
                      )}
                    </div>
                  </div>

                  <Toggle
                    on={on}
                    busy={busy}
                    disabled={!canToggle || detecting || busyId !== null}
                    title={blockedReason}
                    onChange={() => det && void toggle(det, selectedModel)}
                  />
                </div>

                {det?.importable && (
                  <div className="mt-3 flex flex-wrap items-center gap-2 pl-9 text-xs">
                    <label htmlFor={`default-model-${snippet.id}`} className="font-medium text-slate-600 dark:text-slate-300">
                      默认模型 / 路由组
                    </label>
                    <select
                      id={`default-model-${snippet.id}`}
                      value={selectedModel}
                      disabled={detecting || busyId !== null}
                      onChange={(event) => setSelectedModels((current) => ({
                        ...current,
                        [snippet.id]: event.target.value,
                      }))}
                      className="max-w-full rounded-md border border-slate-300 bg-white px-2 py-1 text-xs dark:border-slate-700 dark:bg-slate-900"
                    >
                      <option value="auto">自动智能档位 (auto)</option>
                      {enabledRouteGroups.map((group) => (
                        <option key={group.id} value={`route/${group.id}`}>
                          {group.name} (route/{group.id})
                        </option>
                      ))}
                    </select>
                    {modelChanged && on && (
                      <button
                        type="button"
                        disabled={busy || detecting || mockActive || !tokenKnown || !tokenConfigured || !det?.endpoint_ready || Boolean(modelCompatibilityError)}
                        onClick={() => det && void connect(det, selectedModel, true)}
                        className="rounded-md bg-sky-600 px-2.5 py-1 font-semibold text-white hover:bg-sky-700 disabled:cursor-not-allowed disabled:opacity-50"
                      >
                        更新客户端模型
                      </button>
                    )}
                    {modelCompatibilityError && (
                      <span className="inline-flex items-center gap-1 text-amber-700 dark:text-amber-300">
                        <AlertTriangle className="h-3 w-3 shrink-0" />
                        {modelCompatibilityError}
                      </span>
                    )}
                  </div>
                )}

                {open && (
                  <div className="mt-3 space-y-3 pl-9 text-xs">
                    {det && (
                      <div className="flex flex-wrap gap-x-4 gap-y-1 text-[11px] text-slate-500 dark:text-slate-400">
                        <span>{det.detected_detail}</span>
                        {det.config_path && (
                          <span className="font-mono">{det.config_path}</span>
                        )}
                      </div>
                    )}
                    {managed && !det?.auth_current && (
                      <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-amber-300 bg-amber-50 px-3 py-2 text-amber-800 dark:border-amber-800 dark:bg-amber-950/40 dark:text-amber-200">
                        <span>客户端中的令牌已不是当前网关令牌，继续使用会返回 401。</span>
                        <button
                          type="button"
                          disabled={busy || detecting || mockActive || !tokenConfigured}
                          onClick={() => det && void connect(det, selectedModel)}
                          className="inline-flex items-center gap-1 rounded bg-amber-600 px-2.5 py-1 text-[11px] font-semibold text-white hover:bg-amber-700 disabled:opacity-50"
                        >
                          <RefreshCw className="h-3 w-3" />
                          刷新令牌
                        </button>
                      </div>
                    )}
                    <div className="relative">
                      <pre className="overflow-x-auto rounded-lg border border-slate-200 bg-slate-950 p-3 font-mono text-[11px] leading-relaxed text-slate-100 dark:border-slate-700">
                        {snippet.config_snippet}
                      </pre>
                      <button
                        type="button"
                        onClick={() => void copy(snippet.id, snippet.config_snippet)}
                        className="absolute right-2 top-2 inline-flex items-center gap-1 rounded bg-slate-800 px-2 py-1 text-[11px] font-medium text-slate-200 hover:bg-slate-700"
                      >
                        {copiedId === snippet.id ? (
                          <>
                            <Check className="h-3 w-3 text-emerald-400" />
                            已复制
                          </>
                        ) : (
                          <>
                            <Copy className="h-3 w-3" />
                            复制
                          </>
                        )}
                      </button>
                    </div>
                    <p className="text-[11px] leading-relaxed text-slate-500 dark:text-slate-400">
                      {snippet.notes}
                    </p>
                    <p className="text-[11px] leading-relaxed text-slate-500 dark:text-slate-400">
                      <strong className="text-slate-700 dark:text-slate-300">回滚：</strong>
                      {snippet.rollback}
                    </p>
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      </div>
    </div>
  );
}
