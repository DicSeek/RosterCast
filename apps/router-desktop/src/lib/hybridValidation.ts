import type { RoleLocalEvidence, RouteCondition, RouteGroup, RouteMember, RouteRule } from "./types";

const key = (m: RouteMember) => JSON.stringify([m.provider, m.id]);
const idValid = (id: string) => /^[a-z0-9-]{1,64}$/.test(id);
const termsValid = (terms: string[] = []) => terms.length <= 64
  && terms.every((s) => s.trim() && Array.from(s).length <= 256);

export function evidenceError(e: RoleLocalEvidence): string | null {
  if (![e.deliverables, e.actions, e.independent_signals, e.exclusions].every(termsValid))
    return "每类本地特征最多 64 项，每项为 1–256 字符，不能有空项";
  const patterns = e.action_object_patterns ?? [];
  if (patterns.length > 64) return "最多 64 个动作与对象组合";
  if (patterns.some((p) => !termsValid(p.actions) || !termsValid(p.objects)
    || !p.actions.length || !p.objects.length || !Number.isSafeInteger(p.max_gap_chars)
    || p.max_gap_chars < 0 || p.max_gap_chars > 64))
    return "动作与对象组合都需要非空词项，间隔必须为 0–64 的整数";
  return null;
}

function disjoint(a: RouteCondition, b: RouteCondition): boolean {
  if (a.type === "difficulty" && b.type === "difficulty") return a.difficulty !== b.difficulty;
  return a.type === "input_length" && b.type === "input_length"
    && Math.max(a.min ?? 0, b.min ?? 0) > Math.min(a.max ?? Infinity, b.max ?? Infinity);
}

/** Complements legacy validation with exactly the active hybrid constraints in Rust.
 * Inert legacy_snapshot and inactive roles/hard_rules are deliberately not validated.
 * URL/security/global-config validation remains authoritative in validate_config IPC.
 */
export function validateHybridGroup(group: RouteGroup): string | null {
  if (group.strategy !== "hybrid_v1") return null;
  const members = new Set(group.members.map(key));
  const fallbacksError = (primary: RouteMember, list: RouteMember[] = []) => {
    if (list.length > 8) return "每条备选列表最多 8 个成员";
    if (list.some((m) => !members.has(key(m)) || key(m) === key(primary))
      || new Set(list.map(key)).size !== list.length) return "备选必须是互不重复的组内成员，且不能包含主目标";
    return null;
  };
  const ids = new Set<string>();
  for (const role of group.roles ?? []) {
    if (!idValid(role.id) || ids.has(role.id)) return "职责 ID 需为唯一的 1–64 个小写字母、数字或连字符";
    ids.add(role.id);
    if (!role.name.trim()) return "每条职责都需要名称";
    if (!members.has(key(role.target))) return `职责「${role.name}」的目标成员不在组内，请显式修复`;
    const error = fallbacksError(role.target, role.fallback_members) ?? evidenceError(role.evidence);
    if (error) return `职责「${role.name}」：${error}`;
  }
  const rules = group.hard_rules ?? [];
  if (rules.length > 64) return "最多 64 条用户硬规则";
  ids.clear();
  for (const rule of rules) {
    if (!idValid(rule.id) || ids.has(rule.id)) return "硬规则 ID 需为唯一的 1–64 个小写字母、数字或连字符";
    ids.add(rule.id);
    if (!rule.name.trim()) return "每条硬规则都需要名称";
    if (!members.has(key(rule.target))) return `硬规则「${rule.name}」目标不在组内`;
    const error = fallbacksError(rule.target, rule.fallback_members);
    if (error) return error;
    if (!rule.conditions.length || rule.conditions.length > 16) return "每条硬规则需要 1–16 个条件";
    for (const c of rule.conditions) {
      if (c.type === "keywords" && (!c.keywords.length || !termsValid(c.keywords))) return "硬规则关键词需要 1–64 项，每项 1–256 字符";
      if (c.type === "action_object") {
        const error = evidenceError({ light_task_mode: false, action_object_patterns: [c.pattern] });
        if (error) return error;
      }
      if (c.type === "input_length") {
        if (c.min == null && c.max == null) return "输入长度至少需要一个边界";
        if ([c.min, c.max].some((v) => v != null && (!Number.isSafeInteger(v) || v < 0))) return "长度边界必须是非负安全整数";
        if ((c.min ?? 0) > (c.max ?? Infinity)) return "输入长度最小值不能超过最大值";
      }
    }
    if (rule.match_mode === "all" && rule.conditions.some((c, i) => rule.conditions.slice(i + 1).some((d) => disjoint(c, d))))
      return `硬规则「${rule.name}」存在矛盾的难度或长度条件`;
  }
  return null;
}

export function broadHardRuleWarning(rule: RouteRule): boolean {
  return rule.conditions.some((c) => c.type === "keywords"
    && c.keywords.some((s) => /^(写|分析|快速|write|analyze|analyse|quick|fast)$/i.test(s.trim())));
}
