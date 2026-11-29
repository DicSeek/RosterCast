import { Eye, EyeOff, KeyRound } from "lucide-react";
import type { SecretStatusItem } from "../../lib/types";

export interface SecretFieldProps {
  keyName: string;
  status: SecretStatusItem | undefined;
  pendingValue: string;
  revealed: boolean;
  busy: boolean;
  isEnvOnly: boolean;
  onChange: (value: string) => void;
  onToggleReveal: () => void;
  onSave: () => void;
  onClear: () => void;
}

export function SecretField({
  keyName,
  status,
  pendingValue,
  revealed,
  busy,
  isEnvOnly,
  onChange,
  onToggleReveal,
  onSave,
  onClear,
}: SecretFieldProps) {
  return (
    <div className="space-y-2 rounded-lg border border-slate-200 bg-slate-50/80 p-3 text-xs dark:border-slate-700 dark:bg-slate-950/60">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <KeyRound className="h-3.5 w-3.5 text-slate-400" />
          <span className="font-medium text-slate-700 dark:text-slate-200">
            API 密钥（API Key）
          </span>
          {status?.configured ? (
            <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 font-mono text-[11px] text-emerald-700 dark:text-emerald-300">
              已配置 {status.masked_preview} ({status.source_used})
            </span>
          ) : (
            <span className="rounded bg-rose-500/15 px-1.5 py-0.5 text-[11px] text-rose-700 dark:text-rose-300">
              未配置
            </span>
          )}
        </div>
        {status?.source_used === "keyring" && (
          <button
            type="button"
            disabled={busy}
            onClick={onClear}
            className="rounded border border-rose-200 bg-white px-2 py-0.5 text-[11px] text-rose-600 hover:bg-rose-50 disabled:opacity-50 dark:border-rose-800 dark:bg-slate-900 dark:text-rose-300 dark:hover:bg-rose-950/40"
          >
            清除凭据
          </button>
        )}
      </div>

      {isEnvOnly ? (
        <p className="text-[11px] text-amber-700 dark:text-amber-300">
          当前密钥来源为「仅环境变量」，程序将直接读取系统环境变量{" "}
          <code className="font-mono font-semibold">{keyName || "(未填写)"}</code>
          ；如需在此直接填写保存，请将右侧「密钥来源」切换为「凭据库优先 / 环境变量」或「仅 Windows 凭据库」。
        </p>
      ) : (
        <div className="flex flex-wrap items-center gap-2">
          <div className="relative flex-1 min-w-[220px]">
            <input
              type={revealed ? "text" : "password"}
              value={pendingValue}
              onChange={(e) => onChange(e.target.value)}
              placeholder={
                status?.configured
                  ? `已保存 (${status.masked_preview})，直接输入新 Key 可覆盖更新`
                  : "在此直接输入或粘贴 API Key（将加密存入 Windows 凭据库）"
              }
              className="w-full rounded-md border border-slate-200 bg-white py-1.5 pl-2.5 pr-8 font-mono text-xs outline-none focus:border-blue-500 dark:border-slate-700 dark:bg-slate-900"
            />
            <button
              type="button"
              title={revealed ? "隐藏密钥" : "显示密钥"}
              onClick={onToggleReveal}
              className="absolute right-2 top-1/2 -translate-y-1/2 text-slate-400 hover:text-slate-600 dark:hover:text-slate-200"
            >
              {revealed ? (
                <EyeOff className="h-3.5 w-3.5" />
              ) : (
                <Eye className="h-3.5 w-3.5" />
              )}
            </button>
          </div>
          <button
            type="button"
            disabled={busy || !pendingValue.trim() || !keyName.trim()}
            onClick={onSave}
            className="rounded-md border border-blue-200 bg-blue-50 px-2.5 py-1.5 text-[11px] font-medium text-blue-700 hover:bg-blue-100 disabled:opacity-50 dark:border-blue-800 dark:bg-blue-950/60 dark:text-blue-300"
          >
            {busy
              ? "写入中..."
              : status?.configured
                ? "更新凭据"
                : "存入凭据库"}
          </button>
        </div>
      )}

      <p className="text-[11px] text-slate-500 dark:text-slate-400">
        为防止明文泄露，真实 Key 加密保存在 Windows 凭据管理器中（不写入配置文件）；输入后点上方「保存配置」或「应用到网关」都会自动存入凭据库。
      </p>
    </div>
  );
}
