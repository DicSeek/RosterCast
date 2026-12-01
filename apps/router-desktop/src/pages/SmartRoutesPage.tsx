import { useEffect, useMemo, useRef, useState } from "react";
import { Check, Copy, Plus, Route, Save, ShieldAlert, Trash2 } from "lucide-react";
import { api } from "../lib/tauri";
import { validateHybridGroup } from "../lib/hybridValidation";
import { MigrationPanel } from "./smart/MigrationPanel";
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
  RouteGroupStrategy,
  RouteMember,
  RouteRule,
} from "../lib/types";

interface SmartRoutesPageProps {
  config: Config;
  onSaveConfig: (next: Config) => Promise<string[]>;
}

const inputClass =
  "w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 text-xs outline-none focus:border-blue-500 dark:border-slate-700 dark:bg-slate-950";
const selectClass =
  "rounded-md border border-slate-200 bg-white px-2.5 py-1.5 text-xs dark:border-slate-700 dark:bg-slate-800";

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

function blankGroup(config: Config, strategy: RouteGroupStrategy): RouteGroup {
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
    strategy,
    hard_rules: [],
    roles: [],
    members: [first, second],
    rules: [],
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
  const described = new Set<string>();
  for (const role of group.member_responsibilities ?? []) {
    const key = memberKey(role.member);
    if (!seen.has(key) || described.has(key)) return "成员职责必须引用互不重复的组内成员";
    if (!role.responsibility.trim() || Array.from(role.responsibility).length > 2000) return "成员职责需要 1-2000 字符";
    described.add(key);
  }
  if (!seen.has(memberKey(group.default_member))) return "默认成员必须属于当前路由组";
  if (group.rules.length > 64) return "每个路由组最多 64 条规则";
  for (const [primary, fallbacks] of [
    [group.default_member, group.default_fallbacks ?? []] as const,
    ...group.rules.map((rule) => [rule.target, rule.fallback_members ?? []] as const),
  ]) {
    if (fallbacks.length > 8) return "每条备选列表最多 8 个成员";
    const fallbackKeys = new Set<string>();
    for (const member of fallbacks) {
      const key = memberKey(member);
      if (!seen.has(key)) return "备选成员必须属于当前路由组";
      if (key === memberKey(primary)) return "备选成员不能包含对应主目标";
      if (fallbackKeys.has(key)) return "备选成员不能重复";
      fallbackKeys.add(key);
    }
  }
  const ruleIds = new Set<string>();
  for (const rule of group.rules) {
    if (!/^[a-z0-9-]{1,64}$/.test(rule.id)) return "规则 ID 需为 1-64 个小写字母、数字或连字符";
    if (ruleIds.has(rule.id)) return `规则 ID 重复：${rule.id}`;
    ruleIds.add(rule.id);
    if (!rule.name.trim()) return "每条规则都需要名称";
    if (rule.conditions.length > 16) return `规则「${rule.name}」最多 16 个条件`;
    if (!seen.has(memberKey(rule.target))) return `规则「${rule.name}」的目标成员不在组内`;
    if (rule.conditions.length === 0) return `规则「${rule.name}」至少需要一个条件`;
    for (const condition of rule.conditions) {
      if (condition.type === "action_object") return "动作对象条件仅支持新版 hard_rules，不支持传统 rules";
      if (condition.type === "keywords") {
        const words = condition.keywords;
        if (!words.length || words.some((word) => !word.trim())) return `规则「${rule.name}」的关键词不能为空`;
        if (words.length > 64) return "每个关键词条件最多 64 个关键词";
        if (words.some((word) => Array.from(word).length > 256)) return "单个关键词不能超过 256 个字符";
      }
      if (condition.type === "input_length") {
        if (condition.min === null && condition.max === null) return "输入长度至少需要一个边界";
        if ([condition.min, condition.max].some((bound) => bound !== null && (!Number.isSafeInteger(bound) || bound < 0))) return "输入长度边界必须为非负安全整数";
      }
      if (
        condition.type === "input_length" &&
        condition.min !== null &&
        condition.max !== null &&
        condition.min > condition.max
      ) {
        return `规则「${rule.name}」的输入长度范围无效`;
      }
    }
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
  const [newStrategy, setNewStrategy] = useState<RouteGroupStrategy>("hybrid_v1");
  const [migrationPending, setMigrationPending] = useState(false);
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
  const hybrid = selected?.strategy === "hybrid_v1";
  const selectedRules = selected ? (hybrid ? selected.hard_rules ?? [] : selected.rules) : [];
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
    if (!baseSelected || !assistant || !aiConsent || pendingCandidate || aiBusy || migrationPending) return;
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

  const updateRules = (rules: RouteRule[]) => {
    if (selected) updateSelected({ ...selected, ...(hybrid ? { hard_rules: rules } : { rules }) });
  };

  const addGroup = () => {
    const group = blankGroup(draft, newStrategy);
    let id = group.id;
    let suffix = 2;
    while (groups.some((item) => item.id === id)) id = `new-route-group-${suffix++}`;
    const next = { ...group, id, rules: group.rules.map((rule) => ({ ...rule, target: group.members[0] })) };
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
    const default_member = selected.rules.length === 0 && !selected.hard_rules?.length && !selected.roles?.length && members.length
      && !members.some((member) => memberKey(member) === memberKey(selected.default_member))
      ? members[0] : selected.default_member;
    updateSelected({
      ...selected,
      members,
      default_member,
      default_fallbacks: selected.default_fallbacks?.filter((fallback) =>
        memberKey(fallback) !== memberKey(default_member)
        && members.some((member) => memberKey(member) === memberKey(fallback))),
      rules: selected.rules.map((rule) => ({ ...rule,
        fallback_members: rule.fallback_members?.filter((fallback) =>
          members.some((member) => memberKey(member) === memberKey(fallback))),
      })),
      // Never silently retarget a known responsibility/hard rule when removing a member.
      hard_rules: selected.hard_rules?.map((rule) => ({ ...rule, fallback_members: rule.fallback_members?.filter((m) => members.some((member) => memberKey(member) === memberKey(m))) })),
      roles: selected.roles?.map((role) => ({ ...role, fallback_members: role.fallback_members?.filter((m) => members.some((member) => memberKey(member) === memberKey(m))) })),
      member_responsibilities: selected.member_responsibilities?.filter((role) =>
        members.some((member) => memberKey(member) === memberKey(role.member)),
      ),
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
    if (pendingCandidate || aiBusy || migrationPending) {
      setFeedback({ ok: false, text: "请先明确确认采用或丢弃 AI / 迁移草案，再保存并应用" });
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
    <fieldset disabled={saving || aiBusy} className="mx-auto min-w-0 max-w-7xl space-y-5 border-0 p-0">
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
        <div className="flex items-start gap-3">
          <div className="rounded-lg bg-blue-100 p-2 text-blue-700 dark:bg-blue-950 dark:text-blue-300">
            <Route className="h-5 w-5" />
          </div>
          <div>
            <h1 className="text-base font-semibold">自定义智能路由</h1>
            <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
              支持传统规则与按任务分工的混合路由；只在选定组内分流，未识别不等于简单。草案确认后仍需保存并应用。
            </p>
          </div>
        </div>
        <button
          type="button"
          disabled={saving || !!pendingCandidate || aiBusy || migrationPending}
          data-testid="save-route-groups"
          onClick={() => void handleSave()}
          className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3.5 py-1.5 text-xs font-semibold text-white hover:bg-blue-700 disabled:opacity-60"
        >
          <Save className="h-3.5 w-3.5" />
          {saving ? "保存中..." : "保存并应用"}
        </button>
      </div>

      {feedback && (
        <div
          className={`flex items-center gap-2 rounded-xl border p-3 text-xs ${
            feedback.ok
              ? "border-emerald-300 bg-emerald-50 text-emerald-800 dark:border-emerald-800 dark:bg-emerald-950/40 dark:text-emerald-200"
              : "border-rose-300 bg-rose-50 text-rose-800 dark:border-rose-800 dark:bg-rose-950/40 dark:text-rose-200"
          }`}
        >
          {feedback.ok ? <Check className="h-4 w-4" /> : <ShieldAlert className="h-4 w-4" />}
          <span>{feedback.text}</span>
        </div>
      )}

      <div className="grid grid-cols-1 gap-5 lg:grid-cols-[280px_minmax(0,1fr)]">
        <aside className="h-fit rounded-xl border border-slate-200 bg-white p-3 shadow-sm dark:border-slate-800 dark:bg-slate-900">
          <div className="mb-2 flex items-center justify-between px-1">
            <h2 className="text-sm font-semibold">路由组</h2>
            <button
              type="button"
              onClick={addGroup}
              className="inline-flex items-center gap-1 rounded-md bg-blue-600 px-2 py-1 text-xs font-medium text-white hover:bg-blue-700"
            >
              <Plus className="h-3.5 w-3.5" /> 新建
            </button>
          </div>
          <label className="mb-3 block space-y-1 px-1 text-xs">新建策略
            <select aria-label="新建路由组策略" className={`w-full ${selectClass}`} value={newStrategy} onChange={(e) => setNewStrategy(e.target.value as RouteGroupStrategy)}>
              <option value="hybrid_v1">hybrid_v1 · 按任务分工混合路由</option><option value="legacy">legacy · 传统有序规则</option>
            </select>
            <span className="block text-[11px] text-slate-500">{newStrategy === "hybrid_v1" ? "硬规则 → 本地职责 → 可选远程 → 默认/拒绝；新组不启用远程。" : "保留传统子串匹配和可选的前置分类器。"}</span>
          </label>
          <div className="space-y-1.5">
            {groups.map((group, index) => (
              <button
                type="button"
                key={index}
                onClick={() => {
                  setSelectedIndex(index);
                  setPreview(null);
                  setFeedback(null);
                }}
                className={`w-full rounded-lg border px-3 py-2 text-left transition-colors ${
                  index === selectedIndex
                    ? "border-blue-300 bg-blue-50 dark:border-blue-800 dark:bg-blue-950/40"
                    : "border-transparent hover:border-slate-200 hover:bg-slate-50 dark:hover:border-slate-700 dark:hover:bg-slate-800"
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="truncate text-xs font-semibold">{group.name || "未命名路由组"}</span>
                  <span
                    className={`h-2 w-2 shrink-0 rounded-full ${
                      group.enabled ? "bg-emerald-500" : "bg-slate-400"
                    }`}
                    title={group.enabled ? "已启用" : "已停用"}
                  />
                </div>
                <div className="mt-1 truncate font-mono text-[11px] text-slate-500">route/{group.id}</div>
                <div className="mt-1 text-[11px] text-slate-400">
                  {group.strategy === "hybrid_v1" ? `混合分工 · ${group.roles?.length ?? 0} 个职责 · ${group.hard_rules?.length ?? 0} 条硬规则` : `传统规则 · ${group.rules.length} 条`}
                </div>
              </button>
            ))}
            {groups.length === 0 && (
              <div className="rounded-lg border border-dashed border-slate-200 px-3 py-8 text-center text-xs text-slate-400 dark:border-slate-700">
                还没有自定义路由组
              </div>
            )}
          </div>
        </aside>

        {selected ? (
          <section className="space-y-5 rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
            <div className="flex flex-wrap items-start justify-between gap-3 border-b border-slate-100 pb-4 dark:border-slate-800">
              <div>
                <div className="flex items-center gap-2">
                  <input
                    value={selected.name}
                    onChange={(event) => updateSelected({ ...selected, name: event.target.value })}
                    placeholder="路由组名称"
                    className="border-0 bg-transparent p-0 text-base font-semibold outline-none focus:ring-0"
                  />
                  <span
                    className={`rounded-full px-2 py-0.5 text-[11px] font-medium ${
                      selected.enabled
                        ? "bg-emerald-100 text-emerald-700 dark:bg-emerald-950 dark:text-emerald-300"
                        : "bg-slate-100 text-slate-500 dark:bg-slate-800"
                    }`}
                  >
                    {selected.enabled ? "已启用" : "已停用"}
                  </span>
                </div>
                <div className="mt-1 flex items-center gap-2 text-xs text-slate-500">
                  <code className="font-mono">route/{selected.id}</code>
                  <button
                    type="button"
                    onClick={() => void copyExternalName()}
                    className="inline-flex items-center gap-1 rounded border border-slate-200 px-1.5 py-0.5 text-[11px] hover:bg-slate-50 dark:border-slate-700 dark:hover:bg-slate-800"
                  >
                    {copied ? <Check className="h-3 w-3 text-emerald-500" /> : <Copy className="h-3 w-3" />}
                    {copied ? "已复制" : "复制对外模型名"}
                  </button>
                </div>
              </div>
              <div className="flex items-center gap-2">
                <label className="flex items-center gap-1.5 text-xs text-slate-600 dark:text-slate-300">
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
                  className="inline-flex items-center gap-1 rounded-lg border border-rose-200 px-2.5 py-1.5 text-xs font-medium text-rose-600 hover:bg-rose-50 dark:border-rose-900 dark:hover:bg-rose-950/40"
                >
                  <Trash2 className="h-3.5 w-3.5" /> 删除
                </button>
              </div>
            </div>

            <div className="grid grid-cols-1 gap-3 text-xs sm:grid-cols-2">
              <label className="space-y-1">
                <span className="text-[11px] text-slate-500">组 ID（小写字母、数字、连字符）</span>
                <input
                  value={selected.id}
                  onChange={(event) => {
                    updateSelected({ ...selected, id: event.target.value.toLowerCase() });
                  }}
                  className={`font-mono ${inputClass}`}
                />
              </label>
              <label className="space-y-1">
                <span className="text-[11px] text-slate-500">描述（保留用户原话）</span>
                <textarea
                  value={selected.description}
                  onChange={(event) => updateSelected({ ...selected, description: event.target.value })}
                  placeholder="这个路由组用于什么任务？"
                  rows={2}
                  className={inputClass}
                />
              </label>
            </div>

            <div className="space-y-1 rounded-lg border border-slate-200 p-3 text-xs dark:border-slate-700">
              <label className="flex items-center gap-2 font-medium">
                <input type="checkbox" checked={selected.allow_member_fallback ?? false}
                  onChange={(event) => updateSelected({ ...selected, allow_member_fallback: event.target.checked })} />
                允许组内备选回退
              </label>
              <p className="text-slate-500">默认关闭。开启后仅在能力/上下文/预算/入站协议预检不通过或连接未建立时按序切同组显式备选；连接回退还受同协议、跨供应商授权与重试次数限制。429/5xx、连接已接受后的流式中断仍不重试；状态绑定绝不切成员。</p>
            </div>
            <section className="space-y-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <h2 className="text-sm font-semibold">组成员</h2>
                  <p className="mt-0.5 text-[11px] text-slate-500">至少选择两个已配置模型；规则永远只会选择这里的成员。</p>
                </div>
                <label className="flex items-center gap-2 text-xs">
                  <span className="text-slate-500">无规则命中</span>
                  <select
                    value={selected.on_no_match}
                    onChange={(event) => updateSelected({ ...selected, on_no_match: event.target.value as "default" | "reject" })}
                    className={selectClass}
                  >
                    <option value="default">使用默认成员</option>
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
                      className={`flex cursor-pointer items-center gap-2 rounded-lg border px-3 py-2 text-xs ${
                        checked
                          ? "border-blue-300 bg-blue-50 dark:border-blue-800 dark:bg-blue-950/30"
                          : "border-slate-200 dark:border-slate-700"
                      }`}
                    >
                      <input type="checkbox" checked={checked} disabled={!!pendingCandidate} onChange={() => toggleMember(model)} />
                      <span className="min-w-0 flex-1 truncate font-mono">{model.id}</span>
                      <span className="shrink-0 text-[11px] text-slate-500">{model.provider}</span>
                    </label>
                  );
                })}
              </div>
              <label className="flex max-w-md items-center gap-2 text-xs">
                <span className="shrink-0 text-slate-500">默认成员</span>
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

            <ClassifierPanel value={selected.classifier} models={models}
              hasDeterministicRules={selected.rules.length > 0}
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

            <section className="space-y-2" aria-label="成员职责">
              <h2 className="text-sm font-semibold">成员职责（{selected.classifier?.enabled && selected.classifier.include_member_responsibilities ? "将作为分类依据发给运行时 LLM 分类器" : "仅说明，不参与运行时匹配"}）</h2>
              {selected.members.map((member) => {
                const roles = selected.member_responsibilities ?? [];
                const role = roles.find((item) => memberKey(item.member) === memberKey(member));
                const withoutRole = roles.filter((item) => memberKey(item.member) !== memberKey(member));
                return <div key={memberKey(member)} className="space-y-1 text-xs">
                  <div className="flex items-center justify-between gap-2">
                    <label htmlFor={`responsibility-${memberKey(member)}`}>{memberLabel(member, models)}</label>
                    {role && <button type="button" title={`删除职责 ${member.id}`} className="rounded p-1 text-rose-600"
                      onClick={() => updateSelected({ ...selected, member_responsibilities: withoutRole })}>
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>}
                  </div>
                  <textarea id={`responsibility-${memberKey(member)}`} aria-label={`职责 ${member.id}`} value={role?.responsibility ?? ""} maxLength={2000} rows={2} className={inputClass}
                    placeholder="尚无职责说明，可在此补充（选填）"
                    onChange={(e) => updateSelected({ ...selected, member_responsibilities: e.target.value.trim()
                      ? [...withoutRole, { member, responsibility: e.target.value }]
                      : withoutRole })} />
                </div>;
              })}
            </section>

            <section className="space-y-3 border-t border-slate-100 pt-4 dark:border-slate-800">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <h2 className="text-sm font-semibold">有序规则</h2>
                  <p className="mt-0.5 text-[11px] text-slate-500">从上到下检查，第一条命中的规则决定目标成员。</p>
                </div>
                <button
                  type="button"
                  onClick={() => updateSelected({ ...selected, rules: [...selected.rules, blankRule(selected.members[0] ?? { provider: "", id: "" })] })}
                  className="inline-flex items-center gap-1 rounded-lg border border-slate-200 px-2.5 py-1.5 text-xs font-medium hover:bg-slate-50 dark:border-slate-700 dark:hover:bg-slate-800"
                >
                  <Plus className="h-3.5 w-3.5" /> 添加规则
                </button>
              </div>
              <div className="space-y-3">
                {selected.rules.map((rule, index) => (
                  <RuleEditor
                    key={index}
                    rule={rule}
                    index={index}
                    total={selected.rules.length}
                    models={models}
                    members={selected.members}
                    allowFallback={selected.allow_member_fallback ?? false}
                    onChange={(next) => updateSelected({ ...selected, rules: selected.rules.map((item, i) => (i === index ? next : item)) })}
                    onMove={(direction) => {
                      const destination = index + direction;
                      if (destination < 0 || destination >= selected.rules.length) return;
                      const nextRules = [...selected.rules];
                      [nextRules[index], nextRules[destination]] = [nextRules[destination], nextRules[index]];
                      updateSelected({ ...selected, rules: nextRules });
                    }}
                    onRemove={() => updateSelected({ ...selected, rules: selected.rules.filter((_, i) => i !== index) })}
                  />
                ))}
                {selected.rules.length === 0 && <p className="rounded-lg border border-dashed border-slate-200 p-4 text-center text-xs text-slate-400 dark:border-slate-700">暂无规则，{selected.on_no_match === "default" ? "离线预演将路由至默认成员。" : "离线预演将被拒绝。"}</p>}
              </div>
            </section>

            <section className="space-y-3 border-t border-slate-100 pt-4 dark:border-slate-800">
              <div>
                <h2 className="text-sm font-semibold">路由预演</h2>
                {selected.classifier?.enabled && <p className="mt-1 text-xs font-semibold text-amber-700 dark:text-amber-300">当前为离线确定性预演，未调用运行时 LLM 分类器</p>}
                <p className="mt-0.5 text-[11px] text-slate-500">预演使用当前草稿，不写入磁盘或调用上游，也不模拟状态绑定。真实请求若有状态/未完成工具轮次绑定，会先保持组内原模型（state_affinity），不评估规则；工具报错也不能越过绑定。</p>
              </div>
              <textarea
                value={previewText}
                onChange={(event) => setPreviewText(event.target.value)}
                rows={3}
                placeholder="输入一段示例任务，例如：请修复这段 Rust 代码并解释原因"
                className={inputClass}
              />
              <div className="flex flex-wrap items-center gap-3 text-xs">
                <label className="flex items-center gap-1.5">
                  <span className="text-slate-500">入站协议</span>
                  <select value={previewProtocol} onChange={(event) => setPreviewProtocol(event.target.value as PreviewInbound)} className={selectClass}>
                    <option value="responses">Responses</option>
                    <option value="messages">Messages</option>
                    <option value="chat">Chat Completions</option>
                  </select>
                </label>
                <label className="flex items-center gap-1.5"><input type="checkbox" checked={previewImages} onChange={(event) => setPreviewImages(event.target.checked)} />含图片</label>
                <label className="flex items-center gap-1.5"><input type="checkbox" checked={previewToolError} onChange={(event) => setPreviewToolError(event.target.checked)} />工具报错</label>
                <label className="flex items-center gap-1.5"><input type="checkbox" checked={previewStructured} onChange={(event) => setPreviewStructured(event.target.checked)} />结构化输出</label>
                <button type="button" disabled={previewBusy} onClick={() => void runPreview()} className="ml-auto rounded-lg bg-slate-900 px-3 py-1.5 text-xs font-semibold text-white hover:bg-slate-700 disabled:opacity-60 dark:bg-slate-100 dark:text-slate-900 dark:hover:bg-white">
                  {previewBusy ? "预演中..." : "运行预演"}
                </button>
              </div>
              {preview && previewForKey === previewKey && (
                <div className={`rounded-lg border p-3 text-xs ${preview.ok ? "border-emerald-200 bg-emerald-50 dark:border-emerald-900 dark:bg-emerald-950/30" : "border-rose-200 bg-rose-50 dark:border-rose-900 dark:bg-rose-950/30"}`}>
                  {selected.classifier?.enabled && <p className="mb-2 font-semibold text-amber-700 dark:text-amber-300">当前为离线确定性预演，未调用运行时 LLM 分类器</p>}
                  <div className="flex flex-wrap items-center gap-x-5 gap-y-1 font-medium">
                    <span>{preview.ok ? "预演可路由" : "预演被拒绝"}</span>
                    {preview.reason_code.split(":")[3] === "fallback" && <span className="font-semibold text-amber-700 dark:text-amber-300">已触发组内备选回退</span>}
                    <span>组：{preview.route_group ?? `route/${selected.id}`}</span>
                    <span>规则：{preview.matched_rule ?? "无"}</span>
                    <span>目标成员：{preview.selected_provider ? `${preview.selected_provider}/` : ""}{preview.selected_model ?? "无"}</span>
                  </div>
                  <div className="mt-1 text-xs text-slate-600 dark:text-slate-300">
                    {routingReasonLabel(preview.reason_code)}
                  </div>
                  <div className="mt-1 font-mono text-[11px] text-slate-500">{preview.reason_code}</div>
                  {preview.error_message && <div className="mt-1 text-rose-700 dark:text-rose-300">{preview.error_message}</div>}
                </div>
              )}
            </section>
          </section>
        ) : (
          <div className="flex min-h-[420px] items-center justify-center rounded-xl border border-dashed border-slate-200 bg-white text-center text-xs text-slate-400 shadow-sm dark:border-slate-800 dark:bg-slate-900">
            <div><Route className="mx-auto mb-2 h-8 w-8" /><p>新建一个路由组开始配置</p></div>
          </div>
        )}
      </div>
    </fieldset>
  );
}
