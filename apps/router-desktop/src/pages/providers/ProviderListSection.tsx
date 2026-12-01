import { ChevronDown, ChevronRight, KeyRound, Plus, Trash2 } from "lucide-react";
import { ProtocolBadge } from "../../components/Badges";
import type { ProviderConfig, SecretStatusItem } from "../../lib/types";
import { ProviderForm } from "./ProviderForm";

interface ProviderListSectionProps {
  providers: ProviderConfig[];
  providerUids: string[];
  expandedUids: Record<string, boolean>;
  allExpanded: boolean;
  secretMap: Map<string, SecretStatusItem>;
  secretError: string | null;
  pendingKeys: Record<string, string>;
  revealedKeys: Record<string, boolean>;
  secretBusyUid: string | null;
  onToggleExpandAll: () => void;
  onAddProvider: () => void;
  onToggleExpand: (uid: string) => void;
  onRemoveProvider: (idx: number) => void;
  onUpdateProvider: (idx: number, patch: Partial<ProviderConfig>) => void;
  onChangePendingKey: (uid: string, value: string) => void;
  onToggleRevealKey: (uid: string) => void;
  onSaveInlineSecret: (uid: string, keyName: string) => void;
  onDeleteSecret: (uid: string, keyName: string) => void;
}

export function ProviderListSection({
  providers,
  providerUids,
  expandedUids,
  allExpanded,
  secretMap,
  secretError,
  pendingKeys,
  revealedKeys,
  secretBusyUid,
  onToggleExpandAll,
  onAddProvider,
  onToggleExpand,
  onRemoveProvider,
  onUpdateProvider,
  onChangePendingKey,
  onToggleRevealKey,
  onSaveInlineSecret,
  onDeleteSecret,
}: ProviderListSectionProps) {
  return (
    <section className="space-y-3 rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <h2 className="text-sm font-semibold">上游提供商（Providers）</h2>
          <span className="rounded-full bg-slate-100 px-2 py-0.5 text-[11px] font-medium text-slate-600 dark:bg-slate-800 dark:text-slate-300">
            {providers.length} 个
          </span>
        </div>
        <div className="flex items-center gap-2">
          {providers.length > 0 && (
            <button
              type="button"
              onClick={onToggleExpandAll}
              className="rounded-lg border border-slate-200 px-2.5 py-1 text-xs text-slate-600 hover:bg-slate-50 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
            >
              {allExpanded ? "全部折叠" : "全部展开"}
            </button>
          )}
          <button
            type="button"
            onClick={onAddProvider}
            className="inline-flex items-center gap-1 rounded-lg border border-slate-200 px-2.5 py-1 text-xs font-medium hover:bg-slate-50 dark:border-slate-700 dark:hover:bg-slate-800"
          >
            <Plus className="h-3.5 w-3.5" />
            新增供应商
          </button>
        </div>
      </div>

      {secretError && (
        <div className="rounded-lg border border-rose-300 bg-rose-50 px-3 py-2 text-xs text-rose-700 dark:border-rose-800 dark:bg-rose-950/40 dark:text-rose-200">
          凭据操作失败：{secretError}
        </div>
      )}

      <div className="space-y-2">
        {providers.map((p, idx) => {
          const uid = providerUids[idx] ?? `prov-${idx}`;
          const isExpanded = Boolean(expandedUids[uid]);
          const st = secretMap.get(p.api_key_env);
          const hasPendingKey = Boolean(pendingKeys[uid]?.trim());
          const authLabel =
            (p.auth_mode ??
              (p.protocol === "responses" ? "bearer" : "x_api_key")) ===
            "bearer"
              ? "Bearer"
              : "x-api-key";

          return (
            <div
              key={uid}
              className="overflow-hidden rounded-xl border border-slate-200 transition-colors dark:border-slate-700"
            >
              <div
                role="button"
                tabIndex={0}
                onClick={() => onToggleExpand(uid)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    onToggleExpand(uid);
                  }
                }}
                className="flex cursor-pointer items-center justify-between gap-3 bg-slate-50/60 px-3 py-2.5 hover:bg-slate-100/80 dark:bg-slate-950/40 dark:hover:bg-slate-800/60"
              >
                <div className="flex min-w-0 flex-1 items-center gap-2.5">
                  {isExpanded ? (
                    <ChevronDown className="h-4 w-4 shrink-0 text-slate-400" />
                  ) : (
                    <ChevronRight className="h-4 w-4 shrink-0 text-slate-400" />
                  )}
                  <ProtocolBadge protocol={p.protocol} />
                  <span className="truncate font-mono text-xs font-semibold text-slate-800 dark:text-slate-100">
                    {p.name || "(未命名)"}
                  </span>
                  <span className="hidden truncate font-mono text-xs text-slate-500 sm:inline">
                    {p.base_url}
                  </span>
                </div>

                <div className="flex shrink-0 items-center gap-2">
                  <span className="hidden rounded bg-slate-200/70 px-1.5 py-0.5 font-mono text-[11px] text-slate-600 md:inline dark:bg-slate-800 dark:text-slate-300">
                    {authLabel}
                  </span>
                  {hasPendingKey ? (
                    <span className="inline-flex items-center gap-1 rounded bg-amber-500/15 px-1.5 py-0.5 text-[11px] text-amber-700 dark:text-amber-300">
                      <KeyRound className="h-3 w-3" />
                      待保存密钥
                    </span>
                  ) : st?.configured ? (
                    <span className="inline-flex items-center gap-1 rounded bg-emerald-500/15 px-1.5 py-0.5 font-mono text-[11px] text-emerald-700 dark:text-emerald-300">
                      <KeyRound className="h-3 w-3" />
                      {st.masked_preview}
                    </span>
                  ) : (
                    <span className="inline-flex items-center gap-1 rounded bg-rose-500/15 px-1.5 py-0.5 text-[11px] text-rose-700 dark:text-rose-300">
                      <KeyRound className="h-3 w-3" />
                      未配置密钥
                    </span>
                  )}
                  <button
                    type="button"
                    title="删除此供应商"
                    onClick={(e) => {
                      e.stopPropagation();
                      onRemoveProvider(idx);
                    }}
                    className="rounded p-1 text-slate-400 hover:bg-rose-50 hover:text-rose-600 dark:hover:bg-rose-950/40"
                  >
                    <Trash2 className="h-4 w-4" />
                  </button>
                </div>
              </div>

              {isExpanded && (
                <ProviderForm
                  provider={p}
                  onChange={(patch) => onUpdateProvider(idx, patch)}
                  secret={{
                    keyName: p.api_key_env,
                    status: st,
                    pendingValue: pendingKeys[uid] ?? "",
                    revealed: Boolean(revealedKeys[uid]),
                    busy: secretBusyUid === uid,
                    isEnvOnly: p.secret_source === "env",
                    onChange: (value) => onChangePendingKey(uid, value),
                    onToggleReveal: () => onToggleRevealKey(uid),
                    onSave: () => onSaveInlineSecret(uid, p.api_key_env),
                    onClear: () => onDeleteSecret(uid, p.api_key_env),
                  }}
                />
              )}
            </div>
          );
        })}
      </div>
    </section>
  );
}
