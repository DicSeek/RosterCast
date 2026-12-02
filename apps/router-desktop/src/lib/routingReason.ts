const DIFFICULTY_REASON_LABELS: Record<string, string> = {
  tool_replan: "工具结果异常，需要旗舰模型重新规划",
  tool_continuation: "工具轮次尚未完成，保持旗舰模型",
  complex_task: "检测到明确复杂任务，使用旗舰模型",
  complex_and_narrow_conflict: "复杂信号与窄任务冲突，使用旗舰模型",
  troubleshooting: "报错、故障或异常排查请求，使用旗舰模型",
  long_context_complex: "长上下文或多文件输入，使用旗舰模型",
  high_complexity: "复杂度评分达到旗舰阈值",
  inherited_complex: "承接最近复杂任务的短追问，使用旗舰模型",
  trivial_chat: "寒暄、确认或开场消息，使用 Flash",
  narrow_task: "窄范围文本任务，使用 Flash",
  simple_task: "单点小修改，使用 Flash",
  simple_qa: "简短问答，使用 Flash",
  short_chat: "短句闲聊或确认，未包含工程任务意图，使用 Flash",
  cost_first_default: "省钱优先策略默认使用 Flash",
  uncertain_task: "请求难度不明确，使用旗舰模型兜底",
};

const HYBRID_LABELS: Record<string, string> = {
  pending_remote_classifier: "本地未决，真实请求将询问分类器",
  hard_rule_matched: "命中用户硬规则",
  local_role_selected: "按本地职责证据选定成员",
  semantic_memory_hit: "命中本地语义反馈记忆库",
  semantic_role_matched: "按本地语义原型选定成员",
  unrecognized_default: "未识别，使用默认",
  classifier_selected: "远程分类器选定成员",
  classifier_undecided: "远程分类器主动弃权，遵循未命中策略",
  classifier_failed: "远程分类器调用失败，按失败策略处理",
  classifier_not_needed: "本地已有决定，未调用分类器",
  classifier_disabled: "分类器未开启",
  classifier_skipped_budget_unestimable: "严格预算无法估算上界或缺少定价，已跳过分类器",
  classifier_skipped_budget_exceeded: "分类与业务费用上界超过严格预算，已跳过分类器",
  classifier_skipped_context_limit: "分类输入超过上下文上限，已跳过分类器",
  classifier_skipped_no_eligible_members: "无合格成员，已跳过分类器",
  classifier_skipped_invalid_config: "分类器配置无效，已跳过",
  insufficient_evidence: "本地证据不足",
  member_margin_too_small: "不同成员的证据分差不足",
  conflicting_deliverables: "多个交付物指向不同成员，无法确定主次",
  ambiguous_instruction: "任务指令有歧义",
  missing_history: "缺少必要历史，不发送无信息分类请求",
  ambiguous_history: "历史任务不明确",
  binding_reused: "状态绑定沿用原成员",
  binding_invalid: "状态绑定无效，拒绝重新分配",
  wrong_strategy: "策略不匹配",
  group_disabled: "路由组已停用",
  budget_unestimable: "无法可靠估算请求预算",
  no_eligible_members: "没有符合资格的组内成员",
  selected_target_unavailable: "指定目标不可用，仅允许显式授权备选",
  explicit_deliverable: "交付物：识别到明确交付物",
  aligned_action: "动作：与交付物相符",
  independent_signal: "领域：存在独立辅助信号（不单独分流）",
  light_task_affirmative: "有明确轻任务的肯定证据",
  material_isolated: "已隔离被处理材料；题材词不作为任务指令",
  local_negation: "已排除局部否定的动作",
  inherited_user_task: "承接请求携带的最近明确用户任务",
  explicit_primary_task: "请求已明确主任务",
  authorized_fallback: "已使用显式授权备选",
  later_hard_rules_overridden: "后续匹配的硬规则被优先规则覆盖",
};

export function decisionLabel(code: string | null | undefined): string {
  return code ? HYBRID_LABELS[code] ?? code : "未提供";
}

export function decisionLayerLabel(layer: string | null | undefined): string {
  return ({ protection: "资格与状态保护", hard_rule: "用户硬规则", local_role: "本地职责判断", semantic_memory: "本地语义记忆库", semantic_role: "本地语义原型", remote_classifier: "远程分类裁决", no_match: "未命中策略" } as Record<string, string>)[layer ?? ""] ?? layer ?? "传统规则 / 基础路由";
}

export function routingReasonLabel(reasonCode: string): string {
  if (reasonCode.startsWith("group:")) {
    const [, , reason, fallback] = reasonCode.split(":");
    const label = HYBRID_LABELS[reason] ?? (reason === "default" ? "未命中规则，使用默认成员" : reason === "llm" ? "远程分类器选定成员" : "命中自定义路由规则");
    return `${label}${fallback === "fallback" ? "，已触发组内备选" : ""}`;
  }
  if (reasonCode === "state_affinity") return "状态亲和性固定原模型";
  return HYBRID_LABELS[reasonCode] ?? DIFFICULTY_REASON_LABELS[reasonCode] ?? reasonCode;
}

export function usedMemberFallback(item: { used_fallback?: boolean | null; reason_code: string }): boolean {
  return item.used_fallback ?? (item.reason_code.startsWith("group:") && item.reason_code.split(":")[3] === "fallback");
}

export function classifierStatusLabel(item: { classifier_invoked?: boolean | null; decision_reason?: string | null; reason_code: string; matched_rule?: string | null }): string {
  const reason = item.decision_reason;
  if (reason && (reason.startsWith("classifier_") || reason === "missing_history" || reason === "ambiguous_history"))
    return `${item.classifier_invoked === true ? "已调用；" : ""}${decisionLabel(reason)}`;
  if (item.classifier_invoked != null) return item.classifier_invoked ? "已调用远程分类器" : "未调用分类器";
  if (item.matched_rule === "llm_classifier" || /^group:[^:]+:llm(?::fallback)?$/.test(item.reason_code)) return "LLM 分类器";
  return "未提供调用记录（旧版遥测）";
}
