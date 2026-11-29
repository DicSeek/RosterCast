import { useState } from "react";
import { ArrowDown, ArrowUp, Plus, X } from "lucide-react";
import { ProtocolBadge } from "../../components/Badges";
import type {
  BasicRoutingConfig,
  ModelConfig,
  ProviderConfig,
  RouteMember,
  Tier,
} from "../../lib/types";

interface BasicRoutePanelProps {
  models: ModelConfig[];
  providers: ProviderConfig[];
  value: BasicRoutingConfig;
  onChange: (next: BasicRoutingConfig) => void;
}

const memberKey = (member: RouteMember) => JSON.stringify([member.provider, member.id]);

export function BasicRoutePanel({ models, providers, value, onChange }: BasicRoutePanelProps) {
  const [selection, setSelection] = useState<Record<Tier, string>>({ flash: "", flagship: "" });
  const empty = value.flash.length === 0 && value.flagship.length === 0;

  const updateSlot = (tier: Tier, members: RouteMember[]) =>
    onChange({ ...value, [tier]: members });

  const renderSlot = (tier: Tier, title: string, subtitle: string) => {
    const members = value[tier];
    const available = models.filter((model) =>
      !members.some((member) => member.provider === model.provider && member.id === model.id),
    );
    const selected = available.find((model) => memberKey(model) === selection[tier]);

    return (
      <section key={tier} className="min-w-0 rounded-xl border border-slate-200 bg-white p-4 dark:border-slate-700 dark:bg-slate-900">
        <div className="mb-3 flex items-start justify-between gap-3">
          <div>
            <h3 className="text-sm font-semibold text-slate-900 dark:text-slate-100">{title}</h3>
            <p className="mt-0.5 text-[11px] text-slate-500 dark:text-slate-400">{subtitle}</p>
          </div>
          <span className="shrink-0 rounded-full bg-slate-100 px-2 py-0.5 text-[11px] font-medium text-slate-600 dark:bg-slate-800 dark:text-slate-300">
            {tier === "flash" ? "fast" : "strong"}
          </span>
        </div>

        <div className="flex flex-col gap-2 sm:flex-row">
          <select
            aria-label={`选择${title}模型`}
            value={selection[tier]}
            onChange={(event) => setSelection((prev) => ({ ...prev, [tier]: event.target.value }))}
            disabled={available.length === 0}
            className="min-w-0 flex-1 rounded-lg border border-slate-200 bg-white px-2.5 py-2 text-xs text-slate-800 disabled:bg-slate-50 disabled:text-slate-400 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-200 dark:disabled:bg-slate-900"
          >
            <option value="">{models.length === 0 ? "请先在模型池添加模型" : "选择一个模型"}</option>
            {available.map((model) => {
              const protocol = providers.find((provider) => provider.name === model.provider)?.protocol ?? "responses";
              return (
                <option key={memberKey(model)} value={memberKey(model)}>
                  {model.id} · {model.provider} · {protocol === "responses" ? "Responses" : "Messages"}
                </option>
              );
            })}
          </select>
          <button
            type="button"
            disabled={!selected}
            onClick={() => {
              if (!selected) return;
              updateSlot(tier, [...members, { provider: selected.provider, id: selected.id }]);
              setSelection((prev) => ({ ...prev, [tier]: "" }));
            }}
            className="inline-flex shrink-0 items-center justify-center gap-1 rounded-lg bg-blue-600 px-3 py-2 text-xs font-semibold text-white hover:bg-blue-700 disabled:cursor-not-allowed disabled:opacity-40 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-600"
          >
            <Plus className="h-3.5 w-3.5" />添加
          </button>
        </div>
        {models.length === 0 && <p className="mt-2 text-[11px] text-slate-500">先在上方可用模型池添加资产，再回来选择。</p>}

        {members.length === 0 ? (
          <div className="mt-3 rounded-lg border border-dashed border-slate-200 px-3 py-4 text-center text-xs text-slate-500 dark:border-slate-700 dark:text-slate-400">
            {tier === "flash" ? "此档为空，fast 不可用；auto 的简单任务会尝试旗舰档。" : "此档为空，strong 不可用；auto 的复杂任务将没有可用的旗舰模型。"}
          </div>
        ) : (
          <ol className="mt-3 space-y-1.5">
            {members.map((member, index) => {
              const model = models.find((item) => item.provider === member.provider && item.id === member.id);
              const protocol = providers.find((provider) => provider.name === member.provider)?.protocol ?? "responses";
              const move = (direction: -1 | 1) => {
                const target = index + direction;
                if (target < 0 || target >= members.length) return;
                const next = [...members];
                [next[index], next[target]] = [next[target], next[index]];
                updateSlot(tier, next);
              };
              return (
                <li key={`${memberKey(member)}-${index}`} className="flex min-w-0 items-center gap-2 rounded-lg bg-slate-50 px-2.5 py-2 dark:bg-slate-950/70">
                  <span className="w-12 shrink-0 text-[11px] font-semibold text-slate-500">#{index + 1} {index === 0 ? "主选" : "备选"}</span>
                  <ProtocolBadge protocol={protocol} />
                  <span className="min-w-0 flex-1">
                    <span className="block truncate font-mono text-xs font-medium text-slate-800 dark:text-slate-100">{member.id}</span>
                    <span className="block truncate text-[10px] text-slate-500">{member.provider}{!model ? " · 模型池中不存在" : ""}</span>
                  </span>
                  <div className="flex shrink-0 items-center gap-1">
                    <button type="button" title="上移" aria-label={`上移${member.id}`} disabled={index === 0} onClick={() => move(-1)} className="rounded border border-slate-200 bg-white p-1 text-slate-500 hover:bg-slate-100 disabled:opacity-30 dark:border-slate-700 dark:bg-slate-900 focus-visible:outline focus-visible:outline-2 focus-visible:outline-blue-600">
                      <ArrowUp className="h-3.5 w-3.5" />
                    </button>
                    <button type="button" title="下移" aria-label={`下移${member.id}`} disabled={index === members.length - 1} onClick={() => move(1)} className="rounded border border-slate-200 bg-white p-1 text-slate-500 hover:bg-slate-100 disabled:opacity-30 dark:border-slate-700 dark:bg-slate-900 focus-visible:outline focus-visible:outline-2 focus-visible:outline-blue-600">
                      <ArrowDown className="h-3.5 w-3.5" />
                    </button>
                    <button type="button" title="移出此档" aria-label={`移出${member.id}`} onClick={() => updateSlot(tier, members.filter((_, i) => i !== index))} className="rounded p-1 text-slate-400 hover:bg-rose-50 hover:text-rose-600 dark:hover:bg-rose-950/40 focus-visible:outline focus-visible:outline-2 focus-visible:outline-rose-600">
                      <X className="h-3.5 w-3.5" />
                    </button>
                  </div>
                </li>
              );
            })}
          </ol>
        )}
      </section>
    );
  };

  return (
    <section className="space-y-3 rounded-xl border border-slate-200 bg-slate-50/70 p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900/60">
      <div>
        <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">基础智能路由</h2>
        <p className="mt-1 max-w-3xl text-xs leading-5 text-slate-600 dark:text-slate-400">
          配置默认入口 auto、fast 与 strong 使用的模型及优先顺序。按条件或分类器自定义路由，请前往侧边栏「自定义智能路由」；仅使用自定义路由时，可以将两档都留空。
        </p>
      </div>
      {empty && (
        <div className="rounded-lg border border-blue-200 bg-blue-50 px-3 py-2.5 text-xs leading-5 text-blue-800 dark:border-blue-900 dark:bg-blue-950/40 dark:text-blue-200" role="status">
          当前基础智能路由两档均为空，默认 auto / fast / strong 已停用；如果你仅使用自定义智能路由组，这是完全合法的配置。
        </div>
      )}
      <div className="grid grid-cols-1 gap-3 lg:grid-cols-2">
        {renderSlot("flash", "Flash 档", "轻量快速模型及其优先级")}
        {renderSlot("flagship", "旗舰档", "旗舰主力模型及其优先级")}
      </div>
    </section>
  );
}
