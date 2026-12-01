import { Search } from "lucide-react";
import type { DiscoveredModel, ModelConfig, Protocol, ProviderConfig } from "../../lib/types";

export function inferModelDefaults(
  provider: ProviderConfig | undefined,
  modelId: string,
  discovered?: DiscoveredModel,
): ModelConfig {
  const lower = modelId.toLowerCase();
  const isFlash =
    lower.includes("flash") ||
    lower.includes("mini") ||
    lower.includes("haiku") ||
    lower.includes("nano") ||
    lower.includes("fast") ||
    lower.includes("lite");
  const protocol: Protocol = provider?.protocol ?? "responses";
  const fallbackContextWindow = 200000;
  const fallbackMaxOutput = isFlash ? 16384 : 32768;
  const contextWindow =
    discovered?.context_window && discovered.context_window > 0
      ? discovered.context_window
      : fallbackContextWindow;
  const rawMaxOutput =
    discovered?.max_output_tokens && discovered.max_output_tokens > 0
      ? discovered.max_output_tokens
      : fallbackMaxOutput;
  const maxOutputTokens = Math.min(rawMaxOutput, contextWindow);

  return {
    provider: provider?.name ?? "",
    id: modelId,
    context_window: contextWindow,
    max_output_tokens: maxOutputTokens,
    capabilities: {
      text: true,
      function_tools: true,
      images: !isFlash || lower.includes("gpt-4o") || lower.includes("claude"),
      structured_output: protocol === "responses",
      upstream_state: true,
    },
    input_price_per_million_usd: null,
    output_price_per_million_usd: null,
  };
}

interface UpstreamModelPickerProps {
  providerName: string;
  allDiscovered: DiscoveredModel[];
  search: string;
  visibility: "all" | "selected" | "hidden";
  isModelVisible: (providerName: string, modelId: string) => boolean;
  onSearchChange: (value: string) => void;
  onVisibilityChange: (value: "all" | "selected" | "hidden") => void;
  onSelectAllFiltered: (providerName: string, items: DiscoveredModel[]) => void;
  onSyncLimits: (providerName: string, items: DiscoveredModel[]) => void;
  onClearProviderModels: (providerName: string) => void;
  onClose: () => void;
  onToggleModel: (providerName: string, item: DiscoveredModel) => void;
}

export function UpstreamModelPicker({
  providerName,
  allDiscovered,
  search,
  visibility,
  isModelVisible,
  onSearchChange,
  onVisibilityChange,
  onSelectAllFiltered,
  onSyncLimits,
  onClearProviderModels,
  onClose,
  onToggleModel,
}: UpstreamModelPickerProps) {
  const query = search.trim().toLowerCase();
  const filtered = allDiscovered.filter((item) => {
    const visible = isModelVisible(providerName, item.id);
    if (visibility === "selected" && !visible) return false;
    if (visibility === "hidden" && visible) return false;
    if (!query) return true;
    return (
      item.id.toLowerCase().includes(query) ||
      (item.display_name?.toLowerCase().includes(query) ?? false)
    );
  });
  const enabledCount = allDiscovered.filter((item) =>
    isModelVisible(providerName, item.id),
  ).length;

  return (
    <div className="space-y-2.5 rounded-xl border border-blue-200 bg-blue-50/40 p-3 text-xs dark:border-blue-900 dark:bg-blue-950/20">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-semibold text-slate-800 dark:text-slate-100">
            {providerName} 可用模型（共 {allDiscovered.length} 个）
          </span>
          <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-300">
            已显示 {enabledCount}
          </span>
          <span className="rounded bg-slate-200/80 px-1.5 py-0.5 text-[11px] text-slate-600 dark:bg-slate-800 dark:text-slate-300">
            已隐藏 {allDiscovered.length - enabledCount}
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <button
            type="button"
            onClick={() => onSelectAllFiltered(providerName, filtered)}
            className="rounded border border-slate-200 bg-white px-2 py-1 text-[11px] font-medium hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-800"
          >
            全选当前结果
          </button>
          <button
            type="button"
            onClick={() => onSyncLimits(providerName, allDiscovered)}
            className="rounded border border-slate-200 bg-white px-2 py-1 text-[11px] font-medium hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-800"
          >
            同步已选上限
          </button>
          <button
            type="button"
            onClick={() => onClearProviderModels(providerName)}
            className="rounded border border-slate-200 bg-white px-2 py-1 text-[11px] text-rose-600 hover:bg-rose-50 dark:border-slate-700 dark:bg-slate-800 dark:text-rose-300"
          >
            全部隐藏
          </button>
          <button
            type="button"
            onClick={onClose}
            className="rounded border border-slate-200 bg-white px-2 py-1 text-[11px] font-medium hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-800"
          >
            收起列表
          </button>
        </div>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <div className="relative flex-1 min-w-[200px]">
          <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-slate-400" />
          <input
            type="text"
            value={search}
            onChange={(e) => onSearchChange(e.target.value)}
            placeholder="搜索模型 ID 或名称..."
            className="w-full rounded-md border border-slate-200 bg-white py-1 pl-8 pr-2.5 text-xs outline-none focus:border-blue-500 dark:border-slate-700 dark:bg-slate-900"
          />
        </div>
        <div className="flex overflow-hidden rounded-md border border-slate-200 bg-white text-[11px] dark:border-slate-700 dark:bg-slate-900">
          {(
            [
              ["all", "全部"],
              ["selected", "仅看已选"],
              ["hidden", "仅看隐藏"],
            ] as const
          ).map(([val, label]) => (
            <button
              key={val}
              type="button"
              onClick={() => onVisibilityChange(val)}
              className={`px-2.5 py-1 font-medium ${
                visibility === val
                  ? "bg-blue-600 text-white"
                  : "text-slate-600 hover:bg-slate-100 dark:text-slate-300 dark:hover:bg-slate-800"
              }`}
            >
              {label}
            </button>
          ))}
        </div>
      </div>

      <div className="grid max-h-60 grid-cols-1 gap-1.5 overflow-y-auto pr-1 sm:grid-cols-2 lg:grid-cols-3">
        {filtered.map((item) => {
          const checked = isModelVisible(providerName, item.id);
          return (
            <label
              key={item.id}
              className={`flex cursor-pointer items-center justify-between gap-2 rounded-lg border px-2.5 py-1.5 transition-colors ${
                checked
                  ? "border-blue-300 bg-white shadow-sm dark:border-blue-700 dark:bg-slate-900"
                  : "border-slate-200/80 bg-white/60 text-slate-500 hover:bg-white dark:border-slate-800 dark:bg-slate-950/50 dark:hover:bg-slate-900"
              }`}
            >
              <div className="flex min-w-0 items-center gap-2">
                <input
                  type="checkbox"
                  checked={checked}
                  onChange={() => onToggleModel(providerName, item)}
                />
                <div className="min-w-0">
                  <div className="truncate font-mono text-[11px] font-medium text-slate-800 dark:text-slate-100">
                    {item.id}
                  </div>
                  {item.display_name && item.display_name !== item.id && (
                    <div className="truncate text-[10px] text-slate-400">
                      {item.display_name}
                    </div>
                  )}
                  {(item.context_window || item.max_output_tokens) && (
                    <div className="truncate font-mono text-[10px] text-slate-400">
                      {item.context_window
                        ? `${Math.round(item.context_window / 1000)}K ctx`
                        : ""}
                      {item.context_window && item.max_output_tokens
                        ? " · "
                        : ""}
                      {item.max_output_tokens
                        ? `${Math.round(item.max_output_tokens / 1000)}K out`
                        : ""}
                    </div>
                  )}
                </div>
              </div>
              <span
                className={`shrink-0 rounded px-1.5 py-0.5 text-[10px] ${
                  checked
                    ? "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300"
                    : "bg-slate-100 text-slate-400 dark:bg-slate-800"
                }`}
              >
                {checked ? "显示" : "隐藏"}
              </span>
            </label>
          );
        })}
        {filtered.length === 0 && (
          <div className="col-span-full py-4 text-center text-slate-400">
            没有匹配的模型
          </div>
        )}
      </div>
    </div>
  );
}
