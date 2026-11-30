const DIFFICULTY_REASON_LABELS: Record<string, string> = {
  tool_replan: "工具结果异常，需要旗舰模型重新规划",
  tool_continuation: "工具轮次尚未完成，保持旗舰模型",
  complex_task: "检测到明确复杂任务，使用旗舰模型",
  complex_and_narrow_conflict: "复杂信号与窄任务冲突，使用旗舰模型",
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

export function routingReasonLabel(reasonCode: string): string {
  if (reasonCode.startsWith("group:")) {
    return reasonCode.split(":")[3] === "fallback"
      ? "命中自定义路由规则，已触发组内备选"
      : "命中自定义路由规则";
  }
  if (reasonCode === "state_affinity") return "状态亲和性固定原模型";
  return DIFFICULTY_REASON_LABELS[reasonCode] ?? reasonCode;
}
