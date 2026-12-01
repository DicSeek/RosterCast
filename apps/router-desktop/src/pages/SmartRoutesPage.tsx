import { useEffect, useMemo, useRef, useState } from "react";
import { ArrowRight, Check, Copy, Plus, Route, Save, ShieldAlert, Sparkles, Trash2 } from "lucide-react";
import { api } from "../lib/tauri";
import { validateHybridGroup } from "../lib/hybridValidation";
import { PreviewDecision } from "./smart/PreviewDecision";
import { RolePanel } from "./smart/RolePanel";
import { FallbackMemberEditor, RouteMemberSelect, RuleEditor } from "./smart/RuleEditor";
import { AiDraftPanel } from "./smart/AiDraftPanel";
import { ClassifierPanel } from "./smart/ClassifierPanel";
import type {
  Config,
  ModelConfig,
  PreviewRouteResult,
  PreviewInbound,
  RouteCondition,
  RouteGroup,
  RouteMember,
  RouteRule,
} from "../lib/types";

interface SmartRoutesPageProps {
  config: Config;
  onSaveConfig: (next: Config) => Promise<string[]>;
}

const inputClass = "mac-input";
const selectClass =
  "rounded-lg border border-black/[0.1] bg-white px-2.5 py-1.5 text-[13px] text-[#1d1d1f] outline-none focus:border-[#007aff] dark:border-white/[0.12] dark:bg-[#2c2c2e] dark:text-[#f5f5f7]";

function formatConfigWarning(raw: string): string {
  const overlap = raw.match(/hard rule '([^']+)' PotentialOverlap by earlier rule '([^']+)'/);
  if (overlap) {
    return `规则顺序提醒：「${overlap[1]}」与排在前面的「${overlap[2]}」可能同时满足，届时将优先执行前面的规则。`;
  }
  if (raw.includes("server.messages is enabled") && raw.includes("translated to a Responses upstream")) {
    return "协议桥接提示：已开启 Messages 入口，当前将自动转发至 Responses 上游模型。";
  }
  return raw;
}

function memberKey(member: RouteMember): string {
  return `${member.provider}::${member.id}`;
}

function memberLabel(member: RouteMember, models: ModelConfig[]): string {
  const model = models.find(
    (m) => m.provider === member.provider && m.id === member.id,
  );
  return model ? `${model.id} · ${model.provider}` : `${member.id} · ${member.provider}`;
}

function blankCondition(type: RouteCondition["type"]): RouteCondition {
  switch (type) {
    case "keywords":
      return { type, keywords: [""] };
    case "input_length":
      return { type, min: null, max: null };
    default:
      return { type } as RouteCondition;
  }
}

function blankRule(target: RouteMember): RouteRule {
  return {
    id: `rule-${Date.now().toString(36)}`,
    name: "新规则",
    match_mode: "any",
    conditions: [blankCondition("keywords")],
    target,
  };
}

function blankGroup(config: Config): RouteGroup {
  const models = config.models ?? [];
  const first = models[0]
    ? { provider: models[0].provider, id: models[0].id }
    : { provider: "", id: "" };
  const secondModel = models.find(
    (m) => m.provider !== first.provider || m.id !== first.id,
  );
  const second = secondModel
    ? { provider: secondModel.provider, id: secondModel.id }
    : { ...first };
  return {
    id: "new-route-group",
    name: "新建路由组",
    description: "",
    enabled: true,
    hard_rules: [],
    roles: [],
    members: [first, second],
    default_member: first,
    allow_member_fallback: false,
    default_fallbacks: [],
    on_no_match: "default",
  };
}

function normalizeConfig(config: Config): Config {
  return { ...config, route_groups: config.route_groups ?? [] };
}

function validateGroup(group: RouteGroup, models: ModelConfig[]): string | null {
  if (!/^[a-z0-9-]+$/.test(group.id)) return "组 ID 只能包含小写字母、数字和连字符";
  if (group.id.length === 0 || group.id.length > 64) return "组 ID 长度必须为 1-64 个字符";
  if (!group.name.trim()) return "请填写路由组名称";
  if (group.members.length < 2) return "路由组至少需要两个成员";
  const modelKeys = new Set(models.map((m) => `${m.provider}::${m.id}`));
  const seen = new Set<string>();
  for (const member of group.members) {
    const key = memberKey(member);
    if (!member.id.trim() || !member.provider.trim() || !modelKeys.has(key)) {
      return `成员 ${memberLabel(member, models)} 不在已配置模型中`;
    }
    if (seen.has(key)) return "路由组成员不能重复";
    seen.add(key);
  }
  if (group.classifier) {
    const classifier = group.classifier;
    const model = models.find((m) => m.provider === classifier.model.provider && m.id === classifier.model.id);
    if (!model?.capabilities.text || model.max_output_tokens === 0) return "分类器必须选择已配置且支持文本输出的模型";
    if (!Number.isSafeInteger(classifier.timeout_ms) || classifier.timeout_ms < 500 || classifier.timeout_ms > 15000) return "分类器超时必须为 500–15000 ms 的整数";
    if (!Number.isSafeInteger(classifier.max_input_chars) || classifier.max_input_chars < 200 || classifier.max_input_chars > 8000) return "分类器最大发送字符数必须为 200–8000 的整数";
  }
  if (!seen.has(memberKey(group.default_member))) return "默认成员必须属于当前路由组";
  const defaultFallbacks = group.default_fallbacks ?? [];
  if (defaultFallbacks.length > 8) return "每条备选列表最多 8 个成员";
  const fallbackKeys = new Set<string>();
  for (const member of defaultFallbacks) {
    const key = memberKey(member);
    if (!seen.has(key)) return "备选成员必须属于当前路由组";
    if (key === memberKey(group.default_member)) return "备选成员不能包含对应主目标";
    if (fallbackKeys.has(key)) return "备选成员不能重复";
    fallbackKeys.add(key);
  }
  return validateHybridGroup(group);
}

export function SmartRoutesPage({ config, onSaveConfig }: SmartRoutesPageProps) {
  const normalized = useMemo(() => normalizeConfig(config), [config]);
  const [draft, setDraft] = useState<Config>(() => structuredClone(normalized));
  // Draft identity must not depend on the user-editable group ID.
  const [selectedIndex, setSelectedIndex] = useState<number | null>(
    normalized.route_groups.length ? 0 : null,
  );
  const [activeSection, setActiveSection] = useState<"roles" | "advanced" | "preview">("roles");
  const [configurationCheck, setConfigurationCheck] = useState<{ key: string; warnings: string[]; error: string | null } | null>(null);
  const [saving, setSaving] = useState(false);
  const [feedback, setFeedback] = useState<{ ok: boolean; text: string } | null>(null);
  const [copied, setCopied] = useState(false);
  const [previewText, setPreviewText] = useState("");
  const [previewProtocol, setPreviewProtocol] = useState<PreviewInbound>("responses");
  const [previewImages, setPreviewImages] = useState(false);
  const [previewToolError, setPreviewToolError] = useState(false);
  const [previewStructured, setPreviewStructured] = useState(false);
  const [preview, setPreview] = useState<PreviewRouteResult | null>(null);
  const [previewForKey, setPreviewForKey] = useState<string | null>(null);
  const [previewBusy, setPreviewBusy] = useState(false);
  const [aiInstruction, setAiInstruction] = useState("");
  const [assistantKey, setAssistantKey] = useState("");
  const [aiConsent, setAiConsent] = useState(false);
  const [aiBusy, setAiBusy] = useState(false);
  const [aiWaitWarning, setAiWaitWarning] = useState(false);
  const aiWarningTimer = useRef<number | null>(null);
  const [aiCandidate, setAiCandidate] = useState<RouteGroup | null>(null);
  const [aiWarnings, setAiWarnings] = useState<string[]>([]);
  const aiRequest = useRef(0);

  useEffect(() => {
    const next = structuredClone(normalizeConfig(config));
    setDraft(next);
    setSelectedIndex((current) =>
      current !== null && current < next.route_groups.length
        ? current
        : next.route_groups.length ? 0 : null,
    );
  }, [config]);

  const models = draft.models ?? [];
  const groups = draft.route_groups ?? [];
  const baseSelected = selectedIndex === null ? null : groups[selectedIndex] ?? null;
  const aiContextKey = JSON.stringify([draft, selectedIndex, aiInstruction, assistantKey]);
  const aiContext = useRef(aiContextKey);
  const candidateContext = useRef<string | null>(null);
  aiContext.current = aiContextKey;
  const pendingCandidate = candidateContext.current === aiContextKey ? aiCandidate : null;
  const selected = pendingCandidate ?? baseSelected;
  const selectedHardRules = selected?.hard_rules ?? [];
  const assistant = models.find((m) => JSON.stringify({ provider: m.provider, id: m.id }) === assistantKey);
  const previewDraft = pendingCandidate ? { ...draft, route_groups: groups.map((g, i) => i === selectedIndex ? pendingCandidate : g) } : draft;
  const previewKey = JSON.stringify([
    previewDraft, selectedIndex, previewText, previewProtocol,
    previewImages, previewToolError, previewStructured,
  ]);
  const currentPreviewKey = useRef(previewKey);
  currentPreviewKey.current = previewKey;
  const previewRequest = useRef(0);
  const configurationKey = JSON.stringify([previewDraft, selectedIndex]);
  useEffect(() => {
    // Native, local-only structural validation also supplies Rust's authoritative
    // hard-rule overlap warnings and classifier URL/recursion checks.
    let cancelled = false;
    const timer = window.setTimeout(() => {
      if (!selected || validateGroup(selected, models)) return;
      void api.validateConfig(previewDraft).then((result) => {
        if (!cancelled) setConfigurationCheck({ key: configurationKey, warnings: result.warnings, error: result.error });
      }).catch(() => { /* Save and preview still perform authoritative validation. */ });
    }, 400);
    return () => { cancelled = true; window.clearTimeout(timer); };
  }, [configurationKey]);

  useEffect(() => {
    previewRequest.current += 1;
    setPreview(null);
    setPreviewForKey(null);
    setPreviewBusy(false);
    setCopied(false);
  }, [previewKey]);

  useEffect(() => {
    aiRequest.current += 1;
    if (aiWarningTimer.current !== null) window.clearTimeout(aiWarningTimer.current);
    aiWarningTimer.current = null;
    setAiWaitWarning(false);
    setAiCandidate(null);
    candidateContext.current = null;
    setAiWarnings([]);
    setAiBusy(false);
    setAiConsent(false);
  }, [aiContextKey]);

  useEffect(() => () => {
    aiRequest.current += 1;
    if (aiWarningTimer.current !== null) window.clearTimeout(aiWarningTimer.current);
    aiWarningTimer.current = null;
  }, []);

  const generateAiDraft = async () => {
    if (!baseSelected || !assistant || !aiConsent || pendingCandidate || aiBusy) return;
    if (!/^[a-z0-9-]{1,64}$/.test(baseSelected.id)) {
      setFeedback({ ok: false, text: "组 ID 必须为 1-64 个小写字母、数字或连字符，请先修正后再生成草案" });
      return;
    }
    const id = ++aiRequest.current;
    const context = aiContextKey;
    const isCurrent = () => id === aiRequest.current && context === aiContext.current;
    setAiBusy(true);
    setAiWaitWarning(false);
    setFeedback(null);
    setAiWarnings([]);
    const warningTimer = window.setTimeout(() => {
      if (isCurrent()) setAiWaitWarning(true);
    }, 120_000);
    aiWarningTimer.current = warningTimer;
    try {
      const response = await api.generateRouteGroupDraft({
        description: aiInstruction,
        members: baseSelected.members,
        orchestrator: { provider: assistant.provider, id: assistant.id },
        current_group: baseSelected,
      });
      if (!isCurrent()) return;
      candidateContext.current = context;
      setAiCandidate(response.group);
      setAiWarnings(response.warnings);
    } catch (error) {
      if (isCurrent()) setFeedback({ ok: false, text: error instanceof Error ? error.message : String(error) });
    } finally {
      window.clearTimeout(warningTimer);
      if (aiWarningTimer.current === warningTimer) aiWarningTimer.current = null;
      if (isCurrent()) {
        setAiBusy(false);
        setAiWaitWarning(false);
      }
    }
  };

  const acceptAiDraft = () => {
    if (!pendingCandidate) return;
    const error = validateGroup(pendingCandidate, models);
    if (error) { setFeedback({ ok: false, text: error }); return; }
    setDraft({ ...draft, route_groups: groups.map((g, i) => i === selectedIndex ? pendingCandidate : g) });
    setAiCandidate(null);
    candidateContext.current = null;
    setFeedback({ ok: true, text: "已确认采用 AI 草案，尚未保存；请点击「保存并应用」才会覆盖配置。" });
  };

  const updateGroups = (nextGroups: RouteGroup[]) =>
    setDraft({ ...draft, route_groups: nextGroups });

  const updateSelected = (next: RouteGroup) => {
    if (pendingCandidate) setAiCandidate(next);
    else updateGroups(groups.map((group, index) => (index === selectedIndex ? next : group)));
  };

  const updateHardRules = (hard_rules: RouteRule[]) => {
    if (selected) updateSelected({ ...selected, hard_rules });
  };

  const addGroup = () => {
    const group = blankGroup(draft);
    let id = group.id;
    let suffix = 2;
    while (groups.some((item) => item.id === id)) id = `new-route-group-${suffix++}`;
    const next = { ...group, id };
    updateGroups([...groups, next]);
    setSelectedIndex(groups.length);
    setFeedback(null);
  };

  const deleteSelected = async () => {
    if (!selected) return;
    const deletedName = selected.name || selected.id;
    if (!window.confirm(`确定删除路由组「${deletedName}」并立即生效？`)) return;
    const nextGroups = groups.filter((_, index) => index !== selectedIndex);
    const nextDraft = { ...draft, route_groups: nextGroups };
    setSaving(true);
    setFeedback(null);
    try {
      await onSaveConfig(nextDraft);
      setDraft(nextDraft);
      setSelectedIndex(nextGroups.length ? Math.min(selectedIndex ?? 0, nextGroups.length - 1) : null);
      setFeedback({ ok: true, text: `已删除路由组「${deletedName}」并保存生效。` });
    } catch (error) {
      setFeedback({
        ok: false,
        text: `删除失败（配置未改动）：${error instanceof Error ? error.message : String(error)}`,
      });
    } finally {
      setSaving(false);
    }
  };

  const updateMembers = (members: RouteMember[]) => {
    if (!selected) return;
    // An empty group has no routing rules to preserve yet. Existing rule
    // targets/defaults remain explicit repairs, never silently retargeted.
    const default_member = !selected.hard_rules?.length && !selected.roles?.length && members.length
      && !members.some((member) => memberKey(member) === memberKey(selected.default_member))
      ? members[0] : selected.default_member;
    updateSelected({
      ...selected,
      members,
      default_member,
      default_fallbacks: selected.default_fallbacks?.filter((fallback) =>
        memberKey(fallback) !== memberKey(default_member)
        && members.some((member) => memberKey(member) === memberKey(fallback))),
      // Never silently retarget a known responsibility/hard rule when removing a member.
      hard_rules: selected.hard_rules?.map((rule) => ({ ...rule, fallback_members: rule.fallback_members?.filter((m) => members.some((member) => memberKey(member) === memberKey(m))) })),
      roles: selected.roles?.map((role) => ({ ...role, fallback_members: role.fallback_members?.filter((m) => members.some((member) => memberKey(member) === memberKey(m))) })),
    });
  };

  const toggleMember = (model: ModelConfig) => {
    if (!selected) return;
    const value = { provider: model.provider, id: model.id };
    const key = memberKey(value);
    const next = selected.members.some((member) => memberKey(member) === key)
      ? selected.members.filter((member) => memberKey(member) !== key)
      : [...selected.members, value];
    updateMembers(next);
  };

  const handleSave = async () => {
    if (pendingCandidate || aiBusy) {
      setFeedback({ ok: false, text: "请先明确确认采用或丢弃 AI 草案，再保存并应用" });
      return;
    }
    const ids = new Set<string>();
    for (const [index, group] of groups.entries()) {
      if (ids.has(group.id)) {
        setFeedback({ ok: false, text: `路由组 ID 重复：${group.id}` });
        return;
      }
      ids.add(group.id);
      const error = validateGroup(group, models);
      if (error) {
        setSelectedIndex(index);
        setFeedback({ ok: false, text: `「${group.name || group.id}」：${error}` });
        return;
      }
      const externalName = `route/${group.id}`;
      if (Object.keys(draft.routing.model_alias_map).some((key) => key.trim() === externalName)) {
        setSelectedIndex(index);
        setFeedback({ ok: false, text: `对外模型名 ${externalName} 与已有模型别名冲突` });
        return;
      }
    }
    setSaving(true);
    setFeedback(null);
    try {
      // Rust remains the single authority for complete structure/security validation,
      // including providers, classifier self-recursion and group-wide constraints.
      const validation = await api.validateConfig(draft);
      if (!validation.valid) throw new Error(validation.error ?? "配置未通过内核校验");
      const warnings = await onSaveConfig(draft);
      setFeedback({
        ok: true,
        text: warnings.length
          ? `自定义路由组已保存并应用。警告：${warnings.join("；")}`
          : "自定义路由组已保存并应用",
      });
    } catch (error) {
      setFeedback({ ok: false, text: error instanceof Error ? error.message : String(error) });
    } finally {
      setSaving(false);
    }
  };

  const copyExternalName = async () => {
    if (!selected) return;
    try {
      await navigator.clipboard.writeText(`route/${selected.id}`);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      setFeedback({ ok: false, text: "无法访问剪贴板，请手动复制模型名" });
    }
  };

  const runPreview = async () => {
    if (!selected) return;
    const error = validateGroup(selected, models);
    if (error) {
      setFeedback({ ok: false, text: `请先修正当前组：${error}` });
      return;
    }
    const requestId = ++previewRequest.current;
    const snapshotKey = previewKey;
    const isCurrent = () => requestId === previewRequest.current && snapshotKey === currentPreviewKey.current;
    setPreviewBusy(true);
    setPreview(null);
    try {
      const result = await api.previewRouteDecision(
        {
          inbound: previewProtocol,
          requested_model: `route/${selected.id}`,
          user_text: previewText,
          prior_user_texts: [],
          simulate_tool_error: previewToolError,
          require_images: previewImages,
          require_structured_output: previewStructured,
        },
        previewDraft,
      );
      if (isCurrent()) {
        setPreview(result);
        setPreviewForKey(snapshotKey);
      }
    } catch (error) {
      if (isCurrent()) setFeedback({ ok: false, text: error instanceof Error ? error.message : String(error) });
    } finally {
      if (isCurrent()) setPreviewBusy(false);
    }
  };

  return (
    <fieldset disabled={saving || aiBusy} className="mx-auto min-w-0 max-w-6xl space-y-5 border-0 p-0">
      <div className="mac-card flex flex-wrap items-center justify-between gap-3 px-5 py-4">
        <div className="flex items-center gap-3.5">
          <div className="flex h-10 w-10 items-center justify-center rounded-2xl bg-gradient-to-br from-[#ff7e5f] to-[#f43f5e] text-white shadow-[0_4px_12px_rgba(244,63,94,0.28),inset_0_1px_0_rgba(255,255,255,0.35)]">
            <Route className="h-5 w-5" />
          </div>
          <div>
            <h1 className="text-[16px] font-semibold tracking-tight">智能路由</h1>
            <p className="mt-0.5 text-xs text-stone-500 dark:text-stone-400">
              把不同特长的模型编成一组，提问时自动交给最合适的那一个——默认纯本地判断，不花额外费用。
            </p>
          </div>
        </div>
        <button
          type="button"
          disabled={saving || !!pendingCandidate || aiBusy}
          data-testid="save-route-groups"
          onClick={() => void handleSave()}
          className="mac-btn-primary"
        >
          <Save className="h-3.5 w-3.5" />
          {saving ? "保存中..." : "保存并生效"}
        </button>
      </div>

      {feedback && (
        <div
          className={`flex items-center gap-2 rounded-2xl border px-4 py-3 text-xs font-medium ${
            feedback.ok
              ? "border-emerald-500/25 bg-emerald-500/10 text-emerald-800 dark:text-emerald-200"
              : "border-rose-500/25 bg-rose-500/10 text-rose-800 dark:text-rose-200"
          }`}
        >
          {feedback.ok ? <Check className="h-4 w-4 shrink-0" /> : <ShieldAlert className="h-4 w-4 shrink-0" />}
          <span>{feedback.text}</span>
        </div>
      )}

      <div className="grid grid-cols-1 gap-5 lg:grid-cols-[260px_minmax(0,1fr)]">
        <aside className="mac-card h-fit p-3.5">
          <div className="mb-2.5 flex items-center justify-between px-1">
            <h2 className="text-[13px] font-semibold text-slate-700 dark:text-slate-200">路由组</h2>
            <button
              type="button"
              onClick={addGroup}
              className="mac-btn-primary !px-2.5 !py-1 !text-xs"
            >
              <Plus className="h-3.5 w-3.5" /> 新建
            </button>
          </div>
          <div className="space-y-1">
            {groups.map((group, index) => (
              <button
                type="button"
                key={index}
                onClick={() => {
                  setSelectedIndex(index);
                  setPreview(null);
                  setFeedback(null);
                }}
                className={`w-full rounded-xl px-3 py-2.5 text-left transition-all ${
                  index === selectedIndex
                    ? "bg-gradient-to-r from-[#ff7a45]/14 to-[#f43f5e]/10 text-[#c2410c] ring-1 ring-[#ff7a45]/25 dark:from-[#ff7a45]/22 dark:to-[#f43f5e]/15 dark:text-[#fdba74]"
                    : "hover:bg-black/[0.035] dark:hover:bg-white/[0.06]"
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="truncate text-[13px] font-semibold">{group.name || "未命名路由组"}</span>
                  <span
                    className={`h-2 w-2 shrink-0 rounded-full ${
                      group.enabled ? "bg-emerald-500" : "bg-slate-400"
                    }`}
                    title={group.enabled ? "已启用" : "已停用"}
                  />
                </div>
                <div className="mt-0.5 truncate font-mono text-[11px] opacity-75">route/{group.id}</div>
                <div className="mt-1 text-[11px] text-slate-500 dark:text-slate-400">
                  {group.roles?.length ?? 0} 项分工 · {group.hard_rules?.length ?? 0} 条规则
                </div>
              </button>
            ))}
            {groups.length === 0 && (
              <div className="rounded-xl border border-dashed border-black/[0.1] px-3 py-8 text-center text-xs text-slate-400 dark:border-white/[0.12]">
                还没有路由组，点右上角新建
              </div>
            )}
          </div>
        </aside>

        {selected ? (
          <section className="mac-card space-y-5 p-5">
            <div className="flex flex-wrap items-start justify-between gap-3 border-b border-black/[0.06] pb-4 dark:border-white/[0.08]">
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-2.5">
                  <input
                    value={selected.name}
                    onChange={(event) => updateSelected({ ...selected, name: event.target.value })}
                    placeholder="路由组名称"
                    className="border-0 bg-transparent p-0 text-[16px] font-semibold outline-none focus:ring-0"
                  />
                  <span
                    className={`rounded-full px-2.5 py-0.5 text-[11px] font-medium ${
                      selected.enabled
                        ? "bg-emerald-500/12 text-emerald-700 dark:text-emerald-300"
                        : "bg-black/[0.05] text-slate-500 dark:bg-white/[0.08]"
                    }`}
                  >
                    {selected.enabled ? "已启用" : "已停用"}
                  </span>
                </div>
                <div className="mt-1.5 flex flex-wrap items-center gap-2 text-xs text-slate-500">
                  <code className="rounded-md bg-black/[0.04] px-2 py-0.5 font-mono text-[11px] dark:bg-white/[0.07]">route/{selected.id}</code>
                  <button
                    type="button"
                    onClick={() => void copyExternalName()}
                    className="inline-flex items-center gap-1 rounded-full border border-black/[0.08] px-2 py-0.5 text-[11px] transition-colors hover:bg-black/[0.04] dark:border-white/[0.1] dark:hover:bg-white/[0.06]"
                  >
                    {copied ? <Check className="h-3 w-3 text-emerald-500" /> : <Copy className="h-3 w-3" />}
                    {copied ? "已复制" : "复制模型名"}
                  </button>
                </div>
              </div>
              <div className="flex items-center gap-3">
                <button
                  type="button"
                  role="switch"
                  aria-checked={selected.enabled}
                  aria-label="启用此路由组"
                  onClick={() => updateSelected({ ...selected, enabled: !selected.enabled })}
                  className="inline-flex items-center gap-2 text-xs font-medium text-stone-600 dark:text-stone-300"
                >
                  <span className={`relative inline-flex h-5 w-9 items-center rounded-full transition-colors ${selected.enabled ? "bg-[#34c759]" : "bg-stone-300 dark:bg-stone-600"}`}>
                    <span className={`inline-block h-4 w-4 rounded-full bg-white shadow transition-transform ${selected.enabled ? "translate-x-[18px]" : "translate-x-[2px]"}`} />
                  </span>
                  {selected.enabled ? "已开启" : "已暂停"}
                </button>
                <button
                  type="button"
                  onClick={deleteSelected}
                  className="inline-flex items-center gap-1 rounded-xl px-2.5 py-1.5 text-xs font-medium text-rose-600 transition-colors hover:bg-rose-500/10 dark:text-rose-400"
                >
                  <Trash2 className="h-3.5 w-3.5" /> 删除
                </button>
              </div>
            </div>

            {/* Visual Live Routing Pipeline Strip */}
            <div className="flex flex-wrap items-center gap-1.5 rounded-2xl border border-[#efe5d8] bg-gradient-to-r from-[#fff8f1] via-[#fff5f5] to-[#f4f7ff] px-3.5 py-2.5 text-[11px] font-medium dark:border-white/[0.08] dark:from-[#2b231e] dark:via-[#292123] dark:to-[#222430]">
              <button type="button" onClick={() => setActiveSection("advanced")} className="inline-flex items-center gap-1.5 rounded-full bg-white/90 px-2.5 py-1 text-orange-700 shadow-sm ring-1 ring-orange-500/15 transition-transform hover:scale-[1.02] dark:bg-white/10 dark:text-orange-300">
                <span className="h-1.5 w-1.5 rounded-full bg-orange-500" />
                强制规则 · {selectedHardRules.length}
              </button>
              <ArrowRight className="h-3.5 w-3.5 text-stone-400" />
              <button type="button" onClick={() => setActiveSection("roles")} className="inline-flex items-center gap-1.5 rounded-full bg-white/90 px-2.5 py-1 text-indigo-700 shadow-sm ring-1 ring-indigo-500/15 transition-transform hover:scale-[1.02] dark:bg-white/10 dark:text-indigo-300">
                <span className="h-1.5 w-1.5 rounded-full bg-indigo-500" />
                按任务分工 · {selected.roles?.length ?? 0}
              </button>
              <ArrowRight className="h-3.5 w-3.5 text-stone-400" />
              <button type="button" onClick={() => setActiveSection("advanced")} className={`inline-flex items-center gap-1.5 rounded-full bg-white/90 px-2.5 py-1 shadow-sm ring-1 transition-transform hover:scale-[1.02] dark:bg-white/10 ${selected.classifier?.enabled ? "text-purple-700 ring-purple-500/20 dark:text-purple-300" : "text-stone-500 ring-black/[0.06] dark:text-stone-400"}`}>
                <Sparkles className="h-3 w-3" />
                小模型分拣 · {selected.classifier?.enabled ? "已开" : "未开"}
              </button>
              <ArrowRight className="h-3.5 w-3.5 text-stone-400" />
              <span className="inline-flex items-center gap-1.5 rounded-full bg-white/90 px-2.5 py-1 text-emerald-700 shadow-sm ring-1 ring-emerald-500/15 dark:bg-white/10 dark:text-emerald-300">
                <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
                {selected.on_no_match === "default" ? `默认兜底 · ${selected.default_member.id.split("/").pop()}` : "分不清就拒绝"}
              </span>
            </div>

            {/* macOS Segmented Control + Compact Warnings Pill */}
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="inline-flex rounded-xl bg-[#efe9e1]/80 p-1 dark:bg-white/[0.08]">
                {(
                  [
                    ["roles", `模型与分工 (${selected.roles?.length ?? 0})`],
                    ["advanced", `进阶设置与 AI 帮配${selectedHardRules.length ? ` (${selectedHardRules.length})` : ""}`],
                    ["preview", "试试看效果"],
                  ] as const
                ).map(([tabId, label]) => (
                  <button
                    key={tabId}
                    type="button"
                    onClick={() => setActiveSection(tabId)}
                    className={`rounded-lg px-3.5 py-1.5 text-xs font-medium transition-all ${
                      activeSection === tabId
                        ? "bg-white text-[#1f1b18] shadow-sm dark:bg-[#3e3936] dark:text-white"
                        : "text-stone-600 hover:text-[#1f1b18] dark:text-stone-400 dark:hover:text-white"
                    }`}
                  >
                    {label}
                  </button>
                ))}
              </div>
              {configurationCheck && configurationCheck.key === configurationKey && !configurationCheck.error && configurationCheck.warnings.length > 0 && (
                <details className="group relative text-xs">
                  <summary className="inline-flex cursor-pointer list-none items-center gap-1.5 rounded-full border border-amber-500/25 bg-amber-500/10 px-3 py-1 font-medium text-amber-800 hover:bg-amber-500/15 dark:text-amber-200">
                    <span className="h-1.5 w-1.5 rounded-full bg-amber-500" />
                    {configurationCheck.warnings.length} 条配置提示 ▾
                  </summary>
                  <div className="mt-2 space-y-1.5 rounded-xl border border-amber-500/20 bg-[#fffaf0] p-3 text-xs text-amber-900 shadow-sm dark:bg-[#2a241b] dark:text-amber-100">
                    {configurationCheck.warnings.map((w, i) => <p key={i}>• {formatConfigWarning(w)}</p>)}
                  </div>
                </details>
              )}
            </div>

            {configurationCheck && configurationCheck.key === configurationKey && configurationCheck.error && (
              <div className="rounded-xl border border-rose-500/25 bg-rose-500/10 px-3.5 py-2.5 text-xs font-medium text-rose-800 dark:text-rose-200">
                {configurationCheck.error}
              </div>
            )}

            {activeSection === "roles" && (
              <div className="space-y-5">
                <div className="grid grid-cols-1 gap-3 text-xs sm:grid-cols-2">
                  <label className="space-y-1">
                    <span className="text-slate-500 dark:text-slate-400">调用代号（客户端里填：route/代号）</span>
                    <input
                      value={selected.id}
                      onChange={(event) => {
                        updateSelected({ ...selected, id: event.target.value.toLowerCase() });
                      }}
                      className={`font-mono ${inputClass}`}
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="text-slate-500 dark:text-slate-400">用途备注（选填）</span>
                    <input
                      value={selected.description}
                      onChange={(event) => updateSelected({ ...selected, description: event.target.value })}
                      placeholder="例如：写代码用强的，写文案用文笔好的，日常闲聊用便宜的"
                      className={inputClass}
                    />
                  </label>
                </div>

                <section className="space-y-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <h2 className="text-[14px] font-semibold">本组可用模型</h2>
                      <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">至少勾 2 个模型，之后所有提问只会在这几个模型里分配。</p>
                    </div>
                    <label className="flex items-center gap-2 text-xs">
                      <span className="text-slate-500 dark:text-slate-400">分不清该给谁时</span>
                      <select
                        value={selected.on_no_match}
                        onChange={(event) => updateSelected({ ...selected, on_no_match: event.target.value as "default" | "reject" })}
                        className={selectClass}
                      >
                        <option value="default">交给默认兜底模型</option>
                        <option value="reject">直接拒绝</option>
                      </select>
                    </label>
                  </div>
                  <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                    {models.map((model) => {
                      const value = { provider: model.provider, id: model.id };
                      const checked = selected.members.some((member) => memberKey(member) === memberKey(value));
                      return (
                        <label
                          key={memberKey(value)}
                          className={`flex cursor-pointer items-center gap-2.5 rounded-xl border px-3 py-2.5 text-xs transition-all ${
                            checked
                              ? "border-[#ff7a45]/40 bg-gradient-to-r from-[#fff5ef] to-[#fff9f5] shadow-[0_2px_8px_rgba(255,122,69,0.08)] dark:border-[#fb923c]/40 dark:from-[#33241d] dark:to-[#2c221d]"
                              : "border-[#e7dfd5] bg-white/60 hover:bg-white dark:border-white/[0.08] dark:bg-white/[0.03] dark:hover:bg-white/[0.06]"
                          }`}
                        >
                          <input type="checkbox" className="sr-only" checked={checked} disabled={!!pendingCandidate} onChange={() => toggleMember(model)} />
                          <span className={`flex h-4 w-4 shrink-0 items-center justify-center rounded-full transition-colors ${checked ? "bg-gradient-to-br from-[#ff7a45] to-[#f25533] text-white shadow-sm" : "border border-stone-300 bg-white dark:border-stone-600 dark:bg-transparent"}`}>
                            {checked && <Check className="h-2.5 w-2.5 stroke-[3]" />}
                          </span>
                          <span className="min-w-0 flex-1 truncate font-mono font-medium">{model.id}</span>
                          <span className="shrink-0 rounded-full bg-black/[0.04] px-2 py-0.5 text-[10px] text-stone-500 dark:bg-white/[0.08] dark:text-stone-400">{model.provider}</span>
                        </label>
                      );
                    })}
                  </div>
                  <label className="flex max-w-md items-center gap-2.5 pt-1 text-xs">
                    <span className="shrink-0 text-slate-500 dark:text-slate-400">默认兜底模型</span>
                    <RouteMemberSelect
                      value={selected.default_member}
                      members={selected.members}
                      models={models}
                      onChange={(default_member) => updateSelected({ ...selected, default_member,
                        default_fallbacks: selected.default_fallbacks?.filter((member) => memberKey(member) !== memberKey(default_member)),
                      })}
                    />
                  </label>
                  {selected.allow_member_fallback && <FallbackMemberEditor
                    primary={selected.default_member} value={selected.default_fallbacks ?? []}
                    members={selected.members} models={models} label="默认备选成员"
                    onChange={(default_fallbacks) => updateSelected({ ...selected, default_fallbacks })} />}
                </section>

                <div className="border-t border-black/[0.06] pt-4 dark:border-white/[0.08]">
                  <RolePanel group={selected} config={previewDraft} onChange={updateSelected} />
                </div>
              </div>
            )}

            {activeSection === "advanced" && (
              <div className="space-y-4">
                <section className="mac-inset space-y-3 p-4">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <h2 className="text-[14px] font-semibold">强制指定规则（{selectedHardRules.length} 条）</h2>
                      <p className="mt-0.5 text-xs text-stone-500 dark:text-stone-400">优先级最高。适合铁律条件，比如「只要发了图片就交给 A」「只要工具报错就交给 B」。</p>
                    </div>
                    <button
                      type="button"
                      onClick={() => updateHardRules([...selectedHardRules, blankRule(selected.members[0] ?? { provider: "", id: "" })])}
                      className="mac-btn-secondary !py-1 !text-xs"
                    >
                      <Plus className="h-3.5 w-3.5" /> 添加一条
                    </button>
                  </div>
                  <div className="space-y-3">
                    {selectedHardRules.map((rule, index) => (
                      <RuleEditor
                        key={index}
                        hybrid
                        rule={rule}
                        index={index}
                        total={selectedHardRules.length}
                        models={models}
                        members={selected.members}
                        allowFallback={selected.allow_member_fallback ?? false}
                        onChange={(next) => updateHardRules(selectedHardRules.map((item, i) => (i === index ? next : item)))}
                        onMove={(direction) => {
                          const destination = index + direction;
                          if (destination < 0 || destination >= selectedHardRules.length) return;
                          const nextRules = [...selectedHardRules];
                          [nextRules[index], nextRules[destination]] = [nextRules[destination], nextRules[index]];
                          updateHardRules(nextRules);
                        }}
                        onRemove={() => updateHardRules(selectedHardRules.filter((_, i) => i !== index))}
                      />
                    ))}
                    {selectedHardRules.length === 0 && <p className="rounded-xl border border-dashed border-black/[0.1] p-4 text-center text-xs text-stone-400 dark:border-white/[0.12]">还没有强制规则，提问会直接按「模型与分工」来分配。</p>}
                  </div>
                </section>

                <div className="mac-inset space-y-1 p-4 text-xs">
                  <label className="flex cursor-pointer items-center gap-2.5 text-[13px] font-semibold">
                    <input type="checkbox" checked={selected.allow_member_fallback ?? false}
                      onChange={(event) => updateSelected({ ...selected, allow_member_fallback: event.target.checked })} />
                    主模型用不了时，自动切到备用模型（默认关闭）
                  </label>
                  <p className="text-stone-500 dark:text-stone-400">如果原本选中的模型不支持图片、字数超限或连不上，就按顺序换本组的备用模型顶上；遇到限流或报错不会乱重试。</p>
                </div>

                <ClassifierPanel value={selected.classifier} models={models}
                  onChange={(classifier) => updateSelected({ ...selected, classifier })} />

                {baseSelected && <AiDraftPanel
                  config={draft} base={baseSelected} candidate={pendingCandidate}
                  instruction={aiInstruction} onInstruction={setAiInstruction}
                  assistant={assistant} onAssistant={setAssistantKey}
                  busy={aiBusy} waitWarning={aiWaitWarning} consent={aiConsent} onConsent={setAiConsent}
                  warnings={aiWarnings} onGenerate={() => void generateAiDraft()}
                  onAccept={acceptAiDraft}
                  onDiscard={() => { setAiCandidate(null); candidateContext.current = null; setAiWarnings([]); }}
                />}
              </div>
            )}

            {activeSection === "preview" && (
              <section className="space-y-3.5">
                <div>
                  <h2 className="text-[14px] font-semibold">试试看会分给哪个模型</h2>
                  <p className="mt-0.5 text-xs text-stone-500 dark:text-stone-400">随便输入一句你平时会问的话，立刻在本地看分配结果，不花钱也不发网络请求。</p>
                  {selected.classifier?.enabled && <p className="mt-1.5 text-xs font-medium text-amber-700 dark:text-amber-300">提示：这里只测本地规则和分工，不会真的去问远程小模型。</p>}
                </div>
                <textarea
                  value={previewText}
                  onChange={(event) => setPreviewText(event.target.value)}
                  rows={3}
                  placeholder="输入一句平时会发的提问，例如：帮我修复这段 Rust 报错并解释原因"
                  className={inputClass}
                />
                <div className="flex flex-wrap items-center gap-3 text-xs">
                  <label className="flex items-center gap-1.5">
                    <span className="text-slate-500">协议</span>
                    <select value={previewProtocol} onChange={(event) => setPreviewProtocol(event.target.value as PreviewInbound)} className={selectClass}>
                      <option value="responses">Responses</option>
                      <option value="messages">Messages</option>
                      <option value="chat">Chat Completions</option>
                    </select>
                  </label>
                  <label className="flex cursor-pointer items-center gap-1.5"><input type="checkbox" checked={previewImages} onChange={(event) => setPreviewImages(event.target.checked)} />含图片</label>
                  <label className="flex cursor-pointer items-center gap-1.5"><input type="checkbox" checked={previewToolError} onChange={(event) => setPreviewToolError(event.target.checked)} />工具报错</label>
                  <label className="flex cursor-pointer items-center gap-1.5"><input type="checkbox" checked={previewStructured} onChange={(event) => setPreviewStructured(event.target.checked)} />结构化输出</label>
                  <button type="button" disabled={previewBusy} onClick={() => void runPreview()} className="mac-btn-primary ml-auto">
                    {previewBusy ? "测试中..." : "运行测试"}
                  </button>
                </div>
                {preview && previewForKey === previewKey && <PreviewDecision result={preview} group={selected} />}
              </section>
            )}
          </section>
        ) : (
          <div className="mac-card flex min-h-[420px] items-center justify-center text-center text-xs text-slate-400">
            <div><Route className="mx-auto mb-2.5 h-8 w-8 opacity-40" /><p>点击左侧「新建」创建第一个路由组</p></div>
          </div>
        )}
      </div>
    </fieldset>
  );
}
