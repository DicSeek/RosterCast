import { useEffect, useMemo, useState } from "react";
import { CheckCircle2, Sparkles, Trash2, Wand2 } from "lucide-react";
import { api as tauriApi } from "../lib/tauri";
import type { Config, DifficultyPolicy, RequestTelemetry, RouteCondition, RouteRule, SemanticMemorySummary } from "../lib/types";

interface Props {
  item: RequestTelemetry;
  config: Config | null;
  onSaveConfig: (next: Config) => Promise<string[] | void>;
}

const parseKeywords = (raw: string) =>
  Array.from(new Set(raw.split(/[\n,，、;；]+/).map((s) => s.trim()).filter(Boolean)));

export function TrafficFeedbackPanel({ item, config, onSaveConfig }: Props) {
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [savedMsg, setSavedMsg] = useState<string | null>(null);

  const groups = useMemo(() => config?.route_groups ?? [], [config]);
  const defaultGroupId = useMemo(() => {
    if (item.route_group && groups.some((g) => g.id === item.route_group)) return item.route_group;
    return groups.find((g) => g.enabled)?.id ?? groups[0]?.id ?? "";
  }, [groups, item.route_group]);

  const [mode, setMode] = useState<"semantic_memory" | "hard_rule" | "basic_policy">(defaultGroupId ? "semantic_memory" : "basic_policy");
  const [groupId, setGroupId] = useState(defaultGroupId);
  const activeGroup = groups.find((g) => g.id === groupId);

  const [targetKey, setTargetKey] = useState("");
  const [semanticPrompt, setSemanticPrompt] = useState("");
  const [memoryEntries, setMemoryEntries] = useState<SemanticMemorySummary[]>([]);
  const [keywordsText, setKeywordsText] = useState("");
  const [condImages, setCondImages] = useState(false);
  const [condToolError, setCondToolError] = useState(false);
  const [condStructured, setCondStructured] = useState(false);
  const [ruleName, setRuleName] = useState("");
  const [nextPolicy, setNextPolicy] = useState<DifficultyPolicy>(config?.routing.difficulty_policy ?? "balanced");

  useEffect(() => {
    setOpen(false);
    setError(null);
    setSavedMsg(null);
    setGroupId(defaultGroupId);
    setMode(defaultGroupId ? "semantic_memory" : "basic_policy");
    setSemanticPrompt("");
    setKeywordsText("");
    setCondImages(false);
    setCondToolError(false);
    setCondStructured(false);
    setRuleName("");
    setNextPolicy(
      item.target_tier === "flash" ? "conservative"
        : item.target_tier === "flagship" ? "cost_first"
        : (config?.routing.difficulty_policy ?? "balanced"),
    );
  }, [item.request_id, item.target_tier, defaultGroupId, config?.routing.difficulty_policy]);

  useEffect(() => {
    if (!activeGroup || activeGroup.members.length === 0) { setTargetKey(""); return; }
    const alt = activeGroup.members.find((m) => m.id !== item.actual_model || m.provider !== item.provider) ?? activeGroup.members[0];
    setTargetKey(`${alt.provider}::${alt.id}`);
  }, [activeGroup, item.actual_model, item.provider]);

  useEffect(() => {
    if (!open || mode !== "semantic_memory") return;
    void tauriApi.listSemanticFeedback().then(setMemoryEntries).catch(() => {});
  }, [open, mode]);

  if (!config) return null;

  const handleSaveSemanticMemory = async () => {
    if (!activeGroup) return setError("请先在「智能路由」中创建一个路由组。");
    const [provider, ...idParts] = targetKey.split("::");
    const id = idParts.join("::");
    const target = activeGroup.members.find((m) => m.provider === provider && m.id === id);
    if (!target) return setError("请选择该路由组里的期望目标模型。");
    if (!semanticPrompt.trim()) return setError("请输入一句类似的任务描述或示例原话。");

    setBusy(true); setError(null); setSavedMsg(null);
    try {
      await tauriApi.recordSemanticFeedback(activeGroup.id, semanticPrompt.trim(), target);
      const latest = await tauriApi.listSemanticFeedback();
      setMemoryEntries(latest);
      setSemanticPrompt("");
      setSavedMsg(`已写入「${activeGroup.name}」的本地语义记忆库，下次语义相近请求将优先交给 ${target.id}`);
    } catch (e) { setError(e instanceof Error ? e.message : String(e)); }
    finally { setBusy(false); }
  };

  const handleDeleteMemory = async (id: string) => {
    try {
      await tauriApi.deleteSemanticFeedback(id);
      setMemoryEntries((prev) => prev.filter((e) => e.id !== id));
    } catch (e) { setError(e instanceof Error ? e.message : String(e)); }
  };

  const handleSaveHardRule = async () => {
    if (!activeGroup) return setError("请先在「智能路由」中创建一个路由组。");
    const [provider, ...idParts] = targetKey.split("::");
    const id = idParts.join("::");
    const target = activeGroup.members.find((m) => m.provider === provider && m.id === id);
    if (!target) return setError("请选择该路由组里的期望目标模型。");

    const conditions: RouteCondition[] = [];
    const kws = parseKeywords(keywordsText);
    if (kws.length > 0) conditions.push({ type: "keywords", keywords: kws });
    if (condImages) conditions.push({ type: "has_images" });
    if (condToolError) conditions.push({ type: "tool_error" });
    if (condStructured) conditions.push({ type: "structured_output" });
    if (conditions.length === 0) return setError("请至少填写 1 个触发关键词，或勾选一项条件。");

    const newRule: RouteRule = {
      id: `fix-${Date.now().toString(36)}`,
      name: ruleName.trim() || `纠偏：${kws.slice(0, 2).join("/") || "条件命中"} → ${target.id}`,
      match_mode: "any",
      conditions,
      target,
      fallback_members: [],
    };
    const nextConfig: Config = {
      ...config,
      route_groups: config.route_groups.map((g) =>
        g.id === activeGroup.id ? { ...g, hard_rules: [newRule, ...(g.hard_rules ?? [])] } : g,
      ),
    };
    setBusy(true); setError(null); setSavedMsg(null);
    try {
      await onSaveConfig(nextConfig);
      setSavedMsg(`已沉淀为「${activeGroup.name}」的优先硬规则并热重载生效`);
      setKeywordsText(""); setCondImages(false); setCondToolError(false); setCondStructured(false); setRuleName("");
    } catch (e) { setError(e instanceof Error ? e.message : String(e)); }
    finally { setBusy(false); }
  };

  const handleSaveBasicPolicy = async () => {
    setBusy(true); setError(null); setSavedMsg(null);
    try {
      await onSaveConfig({ ...config, routing: { ...config.routing, difficulty_policy: nextPolicy } });
      const label = nextPolicy === "conservative" ? "保守优先" : nextPolicy === "cost_first" ? "省钱优先" : "均衡";
      setSavedMsg(`已将基础自动分流策略调整为「${label}」并热重载生效`);
    } catch (e) { setError(e instanceof Error ? e.message : String(e)); }
    finally { setBusy(false); }
  };

  return (
    <div className="mt-3 rounded-xl border border-orange-500/20 bg-orange-500/[0.05] p-3 text-xs dark:border-orange-400/20 dark:bg-orange-500/[0.08]">
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 font-medium text-orange-800 dark:text-orange-200">
          <Wand2 className="h-3.5 w-3.5 shrink-0" /><span>觉得这条分错了？</span>
        </div>
        <button type="button" onClick={() => setOpen((v) => !v)}
          className="rounded-lg bg-orange-500/15 px-2.5 py-1 text-[11px] font-medium text-orange-800 hover:bg-orange-500/25 dark:text-orange-200">
          {open ? "收起" : "一键纠偏"}
        </button>
      </div>
      {savedMsg && (
        <div className="mt-2 flex items-start gap-1.5 rounded-lg bg-emerald-500/12 px-2.5 py-2 text-[11px] text-emerald-800 dark:text-emerald-200">
          <CheckCircle2 className="mt-0.5 h-3.5 w-3.5 shrink-0" /><span>{savedMsg}</span>
        </div>
      )}
      {open && (
        <div className="mt-3 space-y-2.5 border-t border-orange-500/15 pt-2.5">
          {groups.length > 0 && (
            <div className="inline-flex w-full rounded-lg bg-black/[0.05] p-0.5 dark:bg-white/[0.07]">
              <button type="button" onClick={() => setMode("semantic_memory")}
                className={`flex-1 rounded-md py-1 text-[11px] font-medium ${mode === "semantic_memory" ? "bg-white text-stone-900 shadow-sm dark:bg-stone-700 dark:text-white" : "text-stone-500"}`}>
                写入语义记忆库
              </button>
              <button type="button" onClick={() => setMode("hard_rule")}
                className={`flex-1 rounded-md py-1 text-[11px] font-medium ${mode === "hard_rule" ? "bg-white text-stone-900 shadow-sm dark:bg-stone-700 dark:text-white" : "text-stone-500"}`}>
                沉淀硬规则
              </button>
              <button type="button" onClick={() => setMode("basic_policy")}
                className={`flex-1 rounded-md py-1 text-[11px] font-medium ${mode === "basic_policy" ? "bg-white text-stone-900 shadow-sm dark:bg-stone-700 dark:text-white" : "text-stone-500"}`}>
                基础分流松紧
              </button>
            </div>
          )}
          {mode === "semantic_memory" && activeGroup ? (
            <div className="space-y-2">
              <label className="block space-y-1">
                <span className="text-[11px] text-stone-500">写入路由组</span>
                <select value={groupId} onChange={(e) => setGroupId(e.target.value)} className="mac-input !py-1.5 !text-xs">
                  {groups.map((g) => <option key={g.id} value={g.id}>{g.name}（route/{g.id}）</option>)}
                </select>
              </label>
              <label className="block space-y-1">
                <span className="text-[11px] text-stone-500">下次语义相近的请求交给</span>
                <select value={targetKey} onChange={(e) => setTargetKey(e.target.value)} className="mac-input !py-1.5 !text-xs font-mono">
                  {activeGroup.members.map((m) => <option key={`${m.provider}::${m.id}`} value={`${m.provider}::${m.id}`}>{m.id} · {m.provider}</option>)}
                </select>
              </label>
              <label className="block space-y-1">
                <span className="text-[11px] text-stone-500">示例任务描述（无需写关键词，纯本地向量匹配）</span>
                <input type="text" value={semanticPrompt} onChange={(e) => setSemanticPrompt(e.target.value)}
                  placeholder="例如：排查 Kubernetes Pod 内存溢出并分析火焰图" className="mac-input !py-1.5 !text-xs" />
              </label>
              {error && <div className="rounded-lg bg-rose-500/12 px-2.5 py-1.5 text-[11px] text-rose-700 dark:text-rose-300">{error}</div>}
              <button type="button" disabled={busy} onClick={() => void handleSaveSemanticMemory()} className="mac-btn-primary w-full justify-center !py-1.5 !text-xs">
                <Sparkles className="h-3.5 w-3.5" />{busy ? "正在写入..." : "写入本地语义记忆库并立即生效"}
              </button>
              {memoryEntries.filter((e) => e.route_group === activeGroup.id).length > 0 && (
                <div className="space-y-1 pt-1">
                  <div className="text-[11px] font-medium text-stone-500">该组已记住的纠偏样本</div>
                  {memoryEntries.filter((e) => e.route_group === activeGroup.id).slice(0, 5).map((entry) => (
                    <div key={entry.id} className="flex items-center justify-between gap-2 rounded-lg bg-black/[0.04] px-2 py-1 text-[11px] dark:bg-white/[0.06]">
                      <div className="min-w-0 truncate text-stone-700 dark:text-stone-200">
                        <span className="font-mono text-orange-700 dark:text-orange-300">{entry.target.id}</span>
                        <span className="mx-1.5 text-stone-400">←</span>
                        <span>{entry.prompt_preview}</span>
                      </div>
                      <button type="button" title="删除记忆" onClick={() => void handleDeleteMemory(entry.id)} className="shrink-0 text-stone-400 hover:text-rose-500">
                        <Trash2 className="h-3 w-3" />
                      </button>
                    </div>
                  ))}
                </div>
              )}
            </div>
          ) : mode === "hard_rule" && activeGroup ? (
            <div className="space-y-2">
              <label className="block space-y-1">
                <span className="text-[11px] text-stone-500">写入路由组</span>
                <select value={groupId} onChange={(e) => setGroupId(e.target.value)} className="mac-input !py-1.5 !text-xs">
                  {groups.map((g) => <option key={g.id} value={g.id}>{g.name}（route/{g.id}）</option>)}
                </select>
              </label>
              <label className="block space-y-1">
                <span className="text-[11px] text-stone-500">下次同类请求强制交给</span>
                <select value={targetKey} onChange={(e) => setTargetKey(e.target.value)} className="mac-input !py-1.5 !text-xs font-mono">
                  {activeGroup.members.map((m) => <option key={`${m.provider}::${m.id}`} value={`${m.provider}::${m.id}`}>{m.id} · {m.provider}</option>)}
                </select>
              </label>
              <label className="block space-y-1">
                <span className="text-[11px] text-stone-500">触发关键词（逗号分隔，因隐私不存原话）</span>
                <input type="text" value={keywordsText} onChange={(e) => setKeywordsText(e.target.value)}
                  placeholder="例如：架构重构, 并发死锁, SQL优化" className="mac-input !py-1.5 !text-xs" />
              </label>
              <div className="flex flex-wrap gap-2.5 pt-0.5 text-[11px] text-stone-600 dark:text-stone-300">
                <label className="flex items-center gap-1"><input type="checkbox" checked={condImages} onChange={(e) => setCondImages(e.target.checked)} />含图片</label>
                <label className="flex items-center gap-1"><input type="checkbox" checked={condToolError} onChange={(e) => setCondToolError(e.target.checked)} />工具报错</label>
                <label className="flex items-center gap-1"><input type="checkbox" checked={condStructured} onChange={(e) => setCondStructured(e.target.checked)} />结构化输出</label>
              </div>
              <label className="block space-y-1">
                <span className="text-[11px] text-stone-500">规则备注名（选填）</span>
                <input type="text" value={ruleName} onChange={(e) => setRuleName(e.target.value)} placeholder="留空自动命名" className="mac-input !py-1.5 !text-xs" />
              </label>
              {error && <div className="rounded-lg bg-rose-500/12 px-2.5 py-1.5 text-[11px] text-rose-700 dark:text-rose-300">{error}</div>}
              <button type="button" disabled={busy} onClick={() => void handleSaveHardRule()} className="mac-btn-primary w-full justify-center !py-1.5 !text-xs">
                <Sparkles className="h-3.5 w-3.5" />{busy ? "正在保存并热重载..." : "沉淀为优先硬规则并立即生效"}
              </button>
            </div>
          ) : (
            <div className="space-y-2">
              <p className="text-[11px] leading-relaxed text-stone-600 dark:text-stone-300">
                {item.target_tier === "flash" ? "这条走了轻量档，可调为「保守优先」让不确定请求走旗舰。" : "这条走了旗舰档，如想更省可调为「省钱优先」。"}
              </p>
              <select value={nextPolicy} onChange={(e) => setNextPolicy(e.target.value as DifficultyPolicy)} className="mac-input !py-1.5 !text-xs">
                <option value="conservative">保守优先（不确定优先走旗舰）</option>
                <option value="balanced">均衡（默认推荐）</option>
                <option value="cost_first">省钱优先（简单与不确定尽量走轻量）</option>
              </select>
              {error && <div className="rounded-lg bg-rose-500/12 px-2.5 py-1.5 text-[11px] text-rose-700 dark:text-rose-300">{error}</div>}
              <button type="button" disabled={busy} onClick={() => void handleSaveBasicPolicy()} className="mac-btn-primary w-full justify-center !py-1.5 !text-xs">
                {busy ? "正在应用..." : "更新分流策略并热重载"}
              </button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}