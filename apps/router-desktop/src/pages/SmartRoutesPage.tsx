import { useEffect, useMemo, useRef, useState } from "react";
import { Check, Copy, Plus, Route, Save, ShieldAlert, Trash2 } from "lucide-react";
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

  const deleteSelected = () => {
    if (!selected) return;
    if (!window.confirm(`确定删除路由组「${selected.name || selected.id}」？`)) return;
    const nextGroups = groups.filter((_, index) => index !== selectedIndex);
    updateGroups(nextGroups);
    setSelectedIndex(nextGroups.length ? Math.min(selectedIndex ?? 0, nextGroups.length - 1) : null);
    setFeedback(null);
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
        <div className="flex items-center gap-3">
          <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-[#007aff]/10 text-[#007aff] dark:bg-[#0a84ff]/20 dark:text-[#64d2ff]">
            <Route className="h-5 w-5" />
          </div>
          <div>
            <h1 className="text-[16px] font-semibold tracking-tight">智能路由</h1>
            <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
              把多个模型编成一个路由组，按任务类型在本地自动分流；远程分类器默认关闭，零额外费用。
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
                    ? "bg-[#007aff]/10 text-[#007aff] dark:bg-[#0a84ff]/20 dark:text-[#64d2ff]"
                    : "hover:bg-black/[0.04] dark:hover:bg-white/[0.06]"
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
              <div className="flex items-center gap-2.5">
                <label className="flex cursor-pointer items-center gap-1.5 text-xs font-medium text-slate-600 dark:text-slate-300">
                  <input
                    type="checkbox"
                    checked={selected.enabled}
                    onChange={(event) => updateSelected({ ...selected, enabled: event.target.checked })}
                  />
                  启用
                </label>
                <button
                  type="button"
                  onClick={deleteSelected}
                  className="inline-flex items-center gap-1 rounded-lg px-2.5 py-1.5 text-xs font-medium text-rose-600 transition-colors hover:bg-rose-500/10 dark:text-rose-400"
                >
                  <Trash2 className="h-3.5 w-3.5" /> 删除
                </button>
              </div>
            </div>

            {/* macOS Segmented Control */}
            <div className="inline-flex rounded-xl bg-black/[0.05] p-1 dark:bg-white/[0.07]">
              {(
                [
                  ["roles", `分工与成员 (${selected.roles?.length ?? 0})`],
                  ["advanced", `规则与分类器${selectedHardRules.length ? ` (${selectedHardRules.length})` : ""}`],
                  ["preview", "离线测试"],
                ] as const
              ).map(([tabId, label]) => (
                <button
                  key={tabId}
                  type="button"
                  onClick={() => setActiveSection(tabId)}
                  className={`rounded-lg px-3.5 py-1.5 text-xs font-medium transition-all ${
                    activeSection === tabId
                      ? "bg-white text-[#1d1d1f] shadow-sm dark:bg-[#3a3a3c] dark:text-white"
                      : "text-slate-600 hover:text-[#1d1d1f] dark:text-slate-400 dark:hover:text-white"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>

            {configurationCheck && configurationCheck.key === configurationKey && (configurationCheck.error || configurationCheck.warnings.length > 0) && (
              <div className={`rounded-xl border px-3.5 py-2.5 text-xs ${configurationCheck.error ? "border-rose-500/25 bg-rose-500/10 text-rose-800 dark:text-rose-200" : "border-amber-500/25 bg-amber-500/10 text-amber-800 dark:text-amber-200"}`}>
                {configurationCheck.error && <p className="font-medium">{configurationCheck.error}</p>}
                {configurationCheck.warnings.map((w, i) => <p key={i}>{w}</p>)}
              </div>
            )}

            {activeSection === "roles" && (
              <div className="space-y-5">
                <div className="grid grid-cols-1 gap-3 text-xs sm:grid-cols-2">
                  <label className="space-y-1">
                    <span className="text-slate-500 dark:text-slate-400">组 ID（对外调用名：route/组ID）</span>
                    <input
                      value={selected.id}
                      onChange={(event) => {
                        updateSelected({ ...selected, id: event.target.value.toLowerCase() });
                      }}
                      className={`font-mono ${inputClass}`}
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="text-slate-500 dark:text-slate-400">备注说明（选填）</span>
                    <input
                      value={selected.description}
                      onChange={(event) => updateSelected({ ...selected, description: event.target.value })}
                      placeholder="例如：日常编码与写作自动分流"
                      className={inputClass}
                    />
                  </label>
                </div>

                <section className="space-y-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <h2 className="text-[14px] font-semibold">参与模型</h2>
                      <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">勾选至少 2 个模型，分流只会在这里面选。</p>
                    </div>
                    <label className="flex items-center gap-2 text-xs">
                      <span className="text-slate-500 dark:text-slate-400">无法判断时</span>
                      <select
                        value={selected.on_no_match}
                        onChange={(event) => updateSelected({ ...selected, on_no_match: event.target.value as "default" | "reject" })}
                        className={selectClass}
                      >
                        <option value="default">交给默认模型</option>
                        <option value="reject">拒绝请求</option>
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
                          className={`flex cursor-pointer items-center gap-2.5 rounded-xl border px-3 py-2 text-xs transition-all ${
                            checked
                              ? "border-[#007aff]/35 bg-[#007aff]/[0.06] dark:border-[#0a84ff]/40 dark:bg-[#0a84ff]/12"
                              : "border-black/[0.07] hover:bg-black/[0.02] dark:border-white/[0.08] dark:hover:bg-white/[0.04]"
                          }`}
                        >
                          <input type="checkbox" checked={checked} disabled={!!pendingCandidate} onChange={() => toggleMember(model)} />
                          <span className="min-w-0 flex-1 truncate font-mono font-medium">{model.id}</span>
                          <span className="shrink-0 text-[11px] text-slate-400">{model.provider}</span>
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
                      <h2 className="text-[14px] font-semibold">优先硬规则（{selectedHardRules.length} 条）</h2>
                      <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">最先匹配，适合 100% 确定的强制条件（如带图、结构化输出或固定关键词）。</p>
                    </div>
                    <button
                      type="button"
                      onClick={() => updateHardRules([...selectedHardRules, blankRule(selected.members[0] ?? { provider: "", id: "" })])}
                      className="mac-btn-secondary !py-1 !text-xs"
                    >
                      <Plus className="h-3.5 w-3.5" /> 添加规则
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
                    {selectedHardRules.length === 0 && <p className="rounded-xl border border-dashed border-black/[0.1] p-4 text-center text-xs text-slate-400 dark:border-white/[0.12]">暂无优先硬规则，请求将直接进入任务分工判定。</p>}
                  </div>
                </section>

                <div className="mac-inset space-y-1 p-4 text-xs">
                  <label className="flex cursor-pointer items-center gap-2.5 text-[13px] font-semibold">
                    <input type="checkbox" checked={selected.allow_member_fallback ?? false}
                      onChange={(event) => updateSelected({ ...selected, allow_member_fallback: event.target.checked })} />
                    允许同组故障转移（默认关闭）
                  </label>
                  <p className="text-slate-500 dark:text-slate-400">仅在主模型不满足能力/上下文要求或无法建立连接时，按顺序切到已配置的同组备选模型；不会对 429/5xx 盲目重试。</p>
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
                  <h2 className="text-[14px] font-semibold">离线路由测试</h2>
                  <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">使用当前草稿在本地模拟分流结果，不写磁盘、不发网络请求。</p>
                  {selected.classifier?.enabled && <p className="mt-1.5 text-xs font-medium text-amber-700 dark:text-amber-300">提示：离线测试仅演练本地规则与分工，不会调用远程分类器。</p>}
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
