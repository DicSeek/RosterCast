import { useState } from "react";
import { KeyRound, PenLine, RefreshCw } from "lucide-react";
import { api } from "../lib/tauri";
import type { SecretSource, SecretStatusItem } from "../lib/types";

interface LocalTokenControlProps {
  tokenKeyName: string;
  tokenSource: SecretSource;
  localTokenStatus?: SecretStatusItem;
  gatewayRunning: boolean;
  mockActive?: boolean;
  onRefreshSecrets: () => Promise<void>;
  onFeedback?: (msg: { ok: boolean; text: string }) => void;
  helperText?: string;
}

export function LocalTokenControl({
  tokenKeyName,
  tokenSource,
  localTokenStatus,
  gatewayRunning,
  mockActive = false,
  onRefreshSecrets,
  onFeedback,
  helperText,
}: LocalTokenControlProps) {
  const [customTokenOpen, setCustomTokenOpen] = useState(false);
  const [customTokenInput, setCustomTokenInput] = useState("");
  const [customTokenBusy, setCustomTokenBusy] = useState(false);
  const [regenBusy, setRegenBusy] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);

  const report = (msg: { ok: boolean; text: string }) => {
    setLocalError(msg.ok ? null : msg.text);
    onFeedback?.(msg);
  };

  const reloadSuffix =
    gatewayRunning && !mockActive ? "，并已自动热重载到运行中的网关" : "";
  const envOnly = tokenSource === "env";
  const keyringDisabled = envOnly || mockActive || regenBusy || customTokenBusy;

  const handleRegenerateToken = async () => {
    setRegenBusy(true);
    setLocalError(null);
    try {
      const res = await api.generateLocalToken(tokenKeyName);
      await onRefreshSecrets();
      report({
        ok: true,
        text: `已生成新本机网关令牌并写入 Windows 凭据库 (${res.masked_preview})${reloadSuffix}。已接入的客户端需在「客户端接入」页刷新令牌。`,
      });
    } catch (err) {
      report({
        ok: false,
        text: err instanceof Error ? err.message : String(err),
      });
    } finally {
      setRegenBusy(false);
    }
  };

  const handleSaveCustomToken = async () => {
    const val = customTokenInput.trim();
    if (!tokenKeyName || !val) return;
    setCustomTokenBusy(true);
    setLocalError(null);
    try {
      const st = await api.setSecret(tokenKeyName, val);
      setCustomTokenInput("");
      setCustomTokenOpen(false);
      await onRefreshSecrets();
      report({
        ok: true,
        text: `已将自定义本机网关令牌写入 Windows 凭据库 (${st.masked_preview})${reloadSuffix}。已接入的客户端需在「客户端接入」页刷新令牌。`,
      });
    } catch (err) {
      report({
        ok: false,
        text: err instanceof Error ? err.message : String(err),
      });
    } finally {
      setCustomTokenBusy(false);
    }
  };

  return (
    <>
      <div className="space-y-2 rounded-lg border border-slate-200 bg-slate-50 px-3 py-2.5 text-xs dark:border-slate-700 dark:bg-slate-950">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <KeyRound className="h-4 w-4 text-slate-400" />
            <span>
              本机网关令牌状态（<code className="font-mono">{tokenKeyName}</code>）：
              {localTokenStatus?.configured ? (
                <code className="ml-1 rounded bg-emerald-500/15 px-1.5 py-0.5 font-mono text-emerald-700 dark:text-emerald-300">
                  {localTokenStatus.masked_preview} ({localTokenStatus.source_used})
                </code>
              ) : (
                <span className="ml-1 text-rose-600 dark:text-rose-400">
                  未配置
                </span>
              )}
            </span>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              disabled={keyringDisabled}
              title={envOnly ? "当前令牌仅从环境变量读取" : undefined}
              onClick={() => {
                setCustomTokenInput("");
                setCustomTokenOpen(true);
              }}
              className="inline-flex items-center gap-1 rounded-md border border-slate-200 bg-white px-2.5 py-1 font-medium hover:bg-slate-100 disabled:cursor-not-allowed disabled:opacity-50 dark:border-slate-700 dark:bg-slate-800 dark:hover:bg-slate-700"
            >
              <PenLine className="h-3 w-3" />
              手动输入自定义令牌
            </button>
            <button
              type="button"
              disabled={keyringDisabled}
              title={envOnly ? "当前令牌仅从环境变量读取" : undefined}
              onClick={handleRegenerateToken}
              className="inline-flex items-center gap-1 rounded-md border border-slate-200 bg-white px-2.5 py-1 font-medium hover:bg-slate-100 disabled:cursor-not-allowed disabled:opacity-50 dark:border-slate-700 dark:bg-slate-800 dark:hover:bg-slate-700"
            >
              <RefreshCw
                className={`h-3 w-3 ${regenBusy ? "animate-spin" : ""}`}
              />
              {regenBusy ? "生成中..." : "生成随机令牌并存入凭据库"}
            </button>
          </div>
        </div>
        {envOnly && (
          <p className="text-[11px] text-amber-700 dark:text-amber-300">
            当前配置为“仅环境变量”。凭据库按钮已禁用；请设置环境变量{" "}
            <code className="font-mono">{tokenKeyName}</code>。
          </p>
        )}
        {helperText && (
          <p className="text-[11px] text-slate-500 dark:text-slate-400">
            {helperText}
          </p>
        )}
        {!onFeedback && localError && (
          <p className="text-[11px] text-rose-600 dark:text-rose-400">
            {localError}
          </p>
        )}
      </div>

      {customTokenOpen && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/50 p-4"
          role="dialog"
          aria-modal="true"
          aria-labelledby="custom-token-title"
          onKeyDown={(event) => {
            if (event.key === "Escape" && !customTokenBusy) {
              setCustomTokenInput("");
              setCustomTokenOpen(false);
            }
          }}
        >
          <div className="w-full max-w-md rounded-xl border border-slate-200 bg-white p-5 shadow-xl dark:border-slate-700 dark:bg-slate-900">
            <h3 id="custom-token-title" className="text-sm font-semibold">
              手动设置网关令牌：{tokenKeyName}
            </h3>
            <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">
              自定义令牌将直接写入本机 Windows 凭据管理器{reloadSuffix}，保存后仅显示掩码，不可二次回显明文。
            </p>
            <input
              type="password"
              autoFocus
              value={customTokenInput}
              onChange={(e) => setCustomTokenInput(e.target.value)}
              placeholder="输入或粘贴自定义网关令牌..."
              className="mt-3 w-full rounded-lg border border-slate-200 bg-slate-50 px-3 py-2 font-mono text-xs outline-none focus:border-blue-500 dark:border-slate-700 dark:bg-slate-950"
            />
            <div className="mt-4 flex justify-end gap-2">
              <button
                type="button"
                disabled={customTokenBusy}
                onClick={() => {
                  setCustomTokenInput("");
                  setCustomTokenOpen(false);
                }}
                className="rounded-lg border border-slate-200 px-3 py-1.5 text-xs font-medium dark:border-slate-700"
              >
                取消
              </button>
              <button
                type="button"
                disabled={customTokenBusy || !customTokenInput.trim()}
                onClick={handleSaveCustomToken}
                className="rounded-lg bg-blue-600 px-3.5 py-1.5 text-xs font-semibold text-white hover:bg-blue-700 disabled:opacity-50"
              >
                {customTokenBusy ? "写入中..." : "写入凭据库"}
              </button>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
