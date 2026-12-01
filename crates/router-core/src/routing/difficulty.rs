use crate::config::{DifficultyPolicy, Tier};
use crate::routing::{DifficultyDecision, DifficultyInput};

const COMPLEX_EN: &[&str] = &[
    "debug",
    "diagnose",
    "intermittent",
    "flaky",
    "race condition",
    "deadlock",
    "root cause",
    "cross-file",
    "cross file",
    "cross-module",
    "cross module",
    "multi-file",
    "multiple files",
    "refactor",
    "architecture",
    "architectural",
    "migrate",
    "migration",
    "replan",
    "contradict",
    "inconsistent",
    "memory leak",
    "concurrency",
    "security audit",
    "security review",
    "vulnerability",
    "investigate",
    "regression",
    "stack trace",
    "traceback",
    "failing test",
    "failed test",
    "trade-off",
    "tradeoff",
    "step-by-step plan",
    "design a ",
    "design the ",
    "root-cause",
    "performance optimization",
    "optimize performance",
    "concurrent",
    "enterprise compliance",
];

const COMPLEX_ZH: &[&str] = &[
    "排错",
    "排查",
    "定位问题",
    "定位原因",
    "间歇性",
    "偶现",
    "竞态",
    "死锁",
    "根因",
    "跨文件",
    "跨模块",
    "多文件",
    "重构",
    "架构",
    "设计方案",
    "系统设计",
    "迁移",
    "重新规划",
    "矛盾",
    "冲突",
    "内存泄漏",
    "并发",
    "安全审计",
    "安全评估",
    "漏洞",
    "回归",
    "堆栈",
    "测试失败",
    "权衡",
    "性能优化",
    "性能瓶颈",
    "复杂算法",
    "推导",
    "多步骤",
    "根本原因",
];

/// Something is wrong and the user wants it fixed. These are troubleshooting
/// requests even when written as one short sentence ("这里有个 bug").
const TROUBLE_EN: &[&str] = &[
    "bug",
    "error",
    "crash",
    "broke",
    "broken",
    "fails",
    "failed",
    "failing",
    "doesn't work",
    "does not work",
    "not working",
    "exception",
    "panic",
    "traceback",
    "stack trace",
    "wrong",
    "debug",
    "error handling",
    "issue",
    "problem",
    "stuck",
    "blocked",
    "blocking",
    "deadlock",
];

const TROUBLE_ZH: &[&str] = &[
    "报错",
    "出错",
    "错误",
    "崩溃",
    "故障",
    "异常",
    "调试",
    "不工作",
    "没反应",
    "失败",
    "不生效",
    "不起作用",
    "有问题",
    "什么问题",
    "出问题",
    "不对",
    "闪退",
    "卡死",
    "挂了",
    "坏了",
    "这么慢",
    "很慢",
    "太慢",
    "卡顿",
    "阻塞",
    "卡住",
    "不兼容",
    "死锁",
];

const TOOL_ERROR_MARKERS: &[&str] = &[
    "exit code",
    "exit status",
    "panic",
    "traceback",
    "assertion failed",
    "command failed",
    "error:",
    "exception",
    "contradict",
    "timed out",
    "报错",
    "失败",
    "超时",
    "异常",
    "矛盾",
];

const NARROW_EN: &[&str] = &[
    "polish",
    "proofread",
    "rewrite",
    "rephrase",
    "grammar",
    "typo",
    "fix spelling",
    "convert",
    "format",
    "reformat",
    "to json",
    "to yaml",
    "to toml",
    "to csv",
    "to markdown",
    "extract",
    "translate",
    "summarize",
    "summary",
    "tldr",
    "tl;dr",
    "classify",
    "categorize",
    "rename",
    "explain this snippet",
    "what does this regex",
];

const NARROW_ZH: &[&str] = &[
    "润色",
    "改写",
    "纠错",
    "错别字",
    "通顺",
    "格式化",
    "转换",
    "转为",
    "转成",
    "提取",
    "抽取",
    "整理成",
    "翻译",
    "译成",
    "翻成",
    "总结",
    "摘要",
    "概括",
    "归类",
    "分类",
    "起名",
    "解释这段",
    "什么意思",
    "语法检查",
];

const AMBIGUOUS_EXACT: &[&str] = &[
    "continue",
    "proceed",
    "go on",
    "keep going",
    "fix it",
    "fix this",
    "why",
    "retry",
    "try again",
    "check again",
    "what happened",
    "help",
    "继续",
    "接着做",
    "接着",
    "修一下",
    "为什么",
    "帮我看看",
    "怎么办",
    "重试",
    "再试一次",
    "解决一下",
];

const TRIVIAL_EXACT: &[&str] = &[
    "1",
    "hi",
    "hello",
    "hey",
    "hello there",
    "你好",
    "嗨",
    "在吗",
    "ok",
    "okay",
    "好的",
    "好",
    "谢谢",
    "感谢",
    "test",
    "测试",
    "ping",
    "我交给你一个任务",
    "我有个任务给你",
    "先别改代码",
    "先不要改代码",
    "稍等",
    "收到",
    "明白",
];

const SIMPLE_TASK_EN: &[&str] = &[
    "change the button text to",
    "change the button label to",
    "change the text to",
    "set the port to",
    "rename this",
    "add a comment",
    "add a doc comment",
    "update the label to",
];

const SIMPLE_TASK_ZH: &[&str] = &[
    "把按钮文字改成",
    "把按钮文字改为",
    "把端口改成",
    "把端口改为",
    "改成保存",
    "改为保存",
    "给这个函数加注释",
    "给函数加注释",
    "添加注释",
    "加个注释",
];

/// Short prompts are not evidence of a small task: "实现一个分布式锁" is nine
/// characters. Any task-intent verb keeps the request on Flagship regardless of
/// length, so length alone can never downgrade work.
const TASK_INTENT_EN: &[&str] = &[
    "design ",
    "implement",
    "build ",
    "develop",
    "refactor",
    "optimize",
    "architect",
    "integrate",
    "deploy",
    "migrate",
    "write a ",
    "create a ",
    "add support",
    "set up ",
    "fix the ",
    "fix a ",
    "debug",
    "analyze",
    "analyse",
    "plan ",
    "strategy",
];

const TASK_INTENT_ZH: &[&str] = &[
    "设计",
    "实现",
    "开发",
    "编写",
    "搭建",
    "构建",
    "集成",
    "部署",
    "修复",
    "优化",
    "分析",
    "评估",
    "规划",
    "制定",
    "方案",
    "架构",
    "系统",
    "分布式",
    "高可用",
    "并发",
    "安全",
    "算法",
    "性能",
    "数据库",
    "接口",
    "重构",
    "迁移",
    "排查",
    "写一个",
    "写个",
    "做一个",
    "做个",
];

/// Domain nouns make a short question look like trivia while actually being a
/// hard engineering question, so they disqualify the simple-QA shortcut.
const ENGINEERING_NOUNS_ZH: &[&str] = &[
    "服务",
    "数据库",
    "接口",
    "部署",
    "集群",
    "锁",
    "内存",
    "线程",
    "进程",
    "网络",
    "性能",
    "安全",
    "架构",
    "系统",
    "模块",
    "后端",
    "服务端",
    "并发",
    "缓存",
    "索引",
    "算法",
    "事务",
    "连接池",
    "代码",
    "函数",
    "程序",
    "代码块",
    "报错",
    "错误",
    "爬虫",
    "网站",
    "接口",
    "组件",
    "脚本",
];

const ENGINEERING_NOUNS_EN: &[&str] = &[
    "server",
    "service",
    "database",
    "thread",
    "lock",
    "memory",
    "cluster",
    "network",
    "api",
    "deploy",
    "concurrency",
    "cache",
    "index",
    "algorithm",
    "latency",
    "throughput",
    "transaction",
    "connection",
    "pool",
    "code",
    "function",
    "program",
    "script",
    "bug",
    "error",
    "crash",
];

const FILE_SUFFIXES: &[&str] = &[".rs", ".ts", ".tsx", ".js", ".py", ".toml", ".json", ".md"];

/// Keeps the historical API deterministic and uses the default balanced policy.
pub fn assess_difficulty(input: &DifficultyInput) -> DifficultyDecision {
    assess_difficulty_with_policy(input, DifficultyPolicy::default())
}

/// Deterministically classifies user work and tool signals. Fixed system prompts
/// and mounted tool counts are deliberately ignored. Prompt text is never emitted
/// in logs or telemetry; only the reason code leaves this function.
pub fn assess_difficulty_with_policy(
    input: &DifficultyInput,
    policy: DifficultyPolicy,
) -> DifficultyDecision {
    // Hard safety guards are policy-independent.
    for result in &input.tool_results {
        if result.is_error
            || contains_any(
                &result.text_snippet.to_ascii_lowercase(),
                TOOL_ERROR_MARKERS,
            )
        {
            return decision(Tier::Flagship, "tool_replan");
        }
    }
    if input.has_unanswered_tool_results && !input.has_new_user_turn {
        return decision(Tier::Flagship, "tool_continuation");
    }

    let raw = input.latest_user_text.trim();
    if raw.is_empty() {
        return match policy {
            DifficultyPolicy::CostFirst => decision(Tier::Flash, "cost_first_default"),
            DifficultyPolicy::Balanced | DifficultyPolicy::Conservative => {
                decision(Tier::Flagship, "uncertain_task")
            }
        };
    }

    let lower = raw.to_ascii_lowercase();
    let has_complex = contains_complex_signal(&lower, raw);
    let has_narrow = contains_narrow_signal(&lower, raw);
    let is_trivial = is_trivial_chat(&lower, raw);
    let is_narrow = has_narrow;
    let is_simple_task = is_simple_task(&lower, raw);
    let is_simple_qa = is_simple_qa(&lower, raw);
    let asks_for_work = has_task_intent(&lower, raw);
    let has_trouble = contains_ascii_word(&lower, TROUBLE_EN) || contains_any(raw, TROUBLE_ZH);

    if has_complex && (is_trivial || is_narrow || is_simple_task || is_simple_qa) {
        return decision(Tier::Flagship, "complex_and_narrow_conflict");
    }
    if has_complex {
        return decision(Tier::Flagship, "complex_task");
    }

    // A failure report is troubleshooting even when it is a short sentence:
    // "这里有个 bug" / "it broke" carry no task verb but still need diagnosis.
    if has_trouble && !is_trivial && !is_narrow {
        return decision(Tier::Flagship, "troubleshooting");
    }

    // Large user-supplied context is an escalation signal, but a plainly bounded
    // transform (translation/summary/format conversion) remains narrow.
    if !is_narrow && has_long_context_signal(raw) {
        return decision(Tier::Flagship, "long_context_complex");
    }
    if !is_narrow && complexity_score(raw) >= 3 {
        return decision(Tier::Flagship, "high_complexity");
    }

    // An explicit new lightweight request always resets inherited complexity.
    if is_trivial {
        return decision(Tier::Flash, "trivial_chat");
    }
    if is_narrow {
        return decision(Tier::Flash, "narrow_task");
    }

    let recent_complex = input.prior_user_texts.iter().rev().take(2).any(|text| {
        let prior_lower = text.to_ascii_lowercase();
        contains_complex_signal(&prior_lower, text)
    });
    if policy == DifficultyPolicy::Balanced
        && recent_complex
        && (is_ambiguous_followup(&lower, raw) || is_short_referential_followup(raw))
    {
        return decision(Tier::Flagship, "inherited_complex");
    }

    match policy {
        DifficultyPolicy::Conservative => decision(Tier::Flagship, "uncertain_task"),
        DifficultyPolicy::Balanced => {
            if is_simple_task {
                decision(Tier::Flash, "simple_task")
            } else if is_simple_qa {
                decision(Tier::Flash, "simple_qa")
            } else if is_short_chat(raw, asks_for_work) {
                decision(Tier::Flash, "short_chat")
            } else {
                // No explicit lightweight evidence: never let brevity alone pick
                // Flash, because hard tasks are routinely written in one line.
                decision(Tier::Flagship, "uncertain_task")
            }
        }
        DifficultyPolicy::CostFirst => {
            if is_simple_task {
                decision(Tier::Flash, "simple_task")
            } else if is_simple_qa {
                decision(Tier::Flash, "simple_qa")
            } else {
                decision(Tier::Flash, "cost_first_default")
            }
        }
    }
}

fn decision(tier: Tier, reason_code: &'static str) -> DifficultyDecision {
    DifficultyDecision { tier, reason_code }
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

/// English signals must match at word boundaries. Plain substring matching made
/// "information" hit "format" and turned any English sentence containing it into
/// a narrow task. Chinese has no spaces, so Chinese lists keep plain `contains`.
fn contains_ascii_word(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| {
        if needle.is_empty() {
            return false;
        }
        // Require the match to start at a word boundary, so "format" no longer
        // hits "information" and "lock" no longer hits "block". Suffixes stay
        // allowed on purpose: "formatting" and "debugging" are the same signal.
        let mut from = 0;
        while let Some(pos) = haystack[from..].find(needle) {
            let start = from + pos;
            let at_word_start = haystack[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_ascii_alphanumeric());
            if at_word_start {
                return true;
            }
            from = start + needle.chars().next().map_or(1, char::len_utf8);
        }
        false
    })
}

pub(crate) fn contains_complex_signal(lower: &str, raw: &str) -> bool {
    contains_ascii_word(lower, COMPLEX_EN) || contains_any(raw, COMPLEX_ZH)
}

fn contains_narrow_signal(lower: &str, raw: &str) -> bool {
    contains_ascii_word(lower, NARROW_EN) || contains_any(raw, NARROW_ZH)
}

pub(crate) fn contains_trouble_signal(lower: &str, raw: &str) -> bool {
    contains_ascii_word(lower, TROUBLE_EN) || contains_any(raw, TROUBLE_ZH)
}

pub(crate) fn is_trivial_chat(lower: &str, raw: &str) -> bool {
    let lower_stripped = strip_punctuation(lower);
    let raw_stripped = strip_punctuation(raw);
    raw.chars().count() <= 40
        && TRIVIAL_EXACT
            .iter()
            .any(|phrase| lower_stripped == *phrase || raw_stripped == *phrase)
}

pub(crate) fn is_ambiguous_followup(lower: &str, raw: &str) -> bool {
    let lower_stripped = strip_punctuation(lower);
    let raw_stripped = strip_punctuation(raw);
    AMBIGUOUS_EXACT
        .iter()
        .any(|phrase| lower_stripped == *phrase || raw_stripped == *phrase)
}

fn strip_punctuation(text: &str) -> &str {
    text.trim_matches(|character: char| {
        character.is_ascii_punctuation()
            || character.is_whitespace()
            || "。！？，、".contains(character)
    })
}

fn is_short_referential_followup(raw: &str) -> bool {
    if raw.chars().count() > 32 {
        return false;
    }
    let lower = raw.to_ascii_lowercase();
    contains_any(
        &lower,
        &["see ", "check ", "look at", "next", "module", "file"],
    ) || contains_any(
        raw,
        &[
            "看看",
            "看下",
            "另一个文件",
            "下一个模块",
            "模块",
            "这个文件",
        ],
    )
}

fn is_simple_task(lower: &str, raw: &str) -> bool {
    raw.chars().count() <= 120
        && (contains_any(lower, SIMPLE_TASK_EN) || contains_any(raw, SIMPLE_TASK_ZH))
}

pub(crate) fn has_task_intent(lower: &str, raw: &str) -> bool {
    contains_ascii_word(lower, TASK_INTENT_EN) || contains_any(raw, TASK_INTENT_ZH)
}

/// A short prompt may take the Flash shortcut only when nothing in it asks for
/// engineering work. Any task-intent verb, engineering noun, code block, file
/// reference, or long-context signal disqualifies it.
fn is_short_chat(raw: &str, asks_for_work: bool) -> bool {
    if asks_for_work || raw.chars().count() > 180 {
        return false;
    }
    let lower = raw.to_ascii_lowercase();
    // An ambiguous follow-up ("继续", "fix it", "why") refers to work already in
    // flight; it is never a fresh lightweight chat.
    if is_ambiguous_followup(&lower, raw) {
        return false;
    }
    if count_code_blocks(raw) >= 1
        || count_file_references(&lower) >= 1
        || has_long_context_signal(raw)
    {
        return false;
    }
    !contains_ascii_word(&lower, ENGINEERING_NOUNS_EN) && !contains_any(raw, ENGINEERING_NOUNS_ZH)
}

pub(crate) fn is_simple_qa(lower: &str, raw: &str) -> bool {
    if raw.chars().count() > 180 || raw.contains('\n') {
        return false;
    }
    // Bare "为什么" / "怎么办" are ambiguous follow-ups, not trivia questions;
    // the question-word prefix below must not swallow them.
    if is_ambiguous_followup(lower, raw) {
        return false;
    }
    // A one-line question about a lock, a database, or concurrency is not trivia.
    if contains_ascii_word(lower, ENGINEERING_NOUNS_EN) || contains_any(raw, ENGINEERING_NOUNS_ZH) {
        return false;
    }
    // "如何实现一个 X？" / "how do I build X?" is a build request phrased as a
    // question. A trailing question mark must not turn it into trivia.
    if has_task_intent(lower, raw) {
        return false;
    }
    let question_mark_count = raw
        .chars()
        .filter(|character| matches!(character, '?' | '？'))
        .count();
    if question_mark_count > 1 {
        return false;
    }
    question_mark_count == 1
        || [
            "what is ",
            "what does ",
            "which ",
            "where is ",
            "when is ",
            "how do i ",
            "how to ",
            "why is ",
            "why does ",
            "is there ",
            "can i ",
            "how many ",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        || [
            "什么是",
            "怎么",
            "如何",
            "为什么",
            "哪一个",
            "哪个",
            "多少",
            "语法",
        ]
        .iter()
        .any(|prefix| raw.starts_with(prefix))
}

/// Recognize only a single bounded numeric binary operation, optionally framed
/// as a short question. This is an intent signal, not an arithmetic evaluator.
pub(crate) fn is_simple_arithmetic(lower: &str, raw: &str) -> bool {
    if raw.chars().count() > 80 || raw.contains('\n') || has_task_intent(lower, raw) {
        return false;
    }

    let mut expression = raw.trim();
    let lower_expression = expression.to_ascii_lowercase();
    for prefix in ["what is ", "what's ", "calculate ", "计算", "算一下"] {
        if lower_expression.starts_with(prefix) {
            expression = &expression[prefix.len()..];
            break;
        }
    }
    expression = expression.trim();
    loop {
        let trimmed = expression
            .trim_end_matches(['?', '？', '。', '！', '='])
            .trim_end();
        if trimmed.len() == expression.len() {
            break;
        }
        expression = trimmed;
    }
    for suffix in ["等于几", "等于多少", "是多少"] {
        if let Some(stripped) = expression.strip_suffix(suffix) {
            expression = stripped;
            break;
        }
    }

    let compact: String = expression.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() || compact.len() > 32 {
        return false;
    }
    let operators: Vec<_> = compact
        .char_indices()
        .filter(|(_, c)| matches!(*c, '+' | '-' | '*' | '×' | '/' | '÷'))
        .collect();
    let [(operator_index, operator)] = operators.as_slice() else {
        let mut chars = compact.chars();
        let Some(left) = chars.next() else {
            return false;
        };
        let Some(operator) = chars.next() else {
            return false;
        };
        let Some(right) = chars.next() else {
            return false;
        };
        let numeral = |c| {
            matches!(
                c,
                '零' | '一' | '二' | '三' | '四' | '五' | '六' | '七' | '八' | '九' | '两' | '十'
            )
        };
        return chars.next().is_none()
            && numeral(left)
            && matches!(operator, '加' | '减' | '乘' | '除')
            && numeral(right);
    };
    let operator_len = operator.len_utf8();
    let left = &compact[..*operator_index];
    let right = &compact[*operator_index + operator_len..];
    let numeric_operand = |operand: &str| {
        !operand.is_empty()
            && operand.chars().any(|c| c.is_ascii_digit())
            && operand.chars().all(|c| c.is_ascii_digit() || c == '.')
            && operand.chars().filter(|c| *c == '.').count() <= 1
    };
    numeric_operand(left) && numeric_operand(right)
}

fn count_code_blocks(raw: &str) -> usize {
    raw.matches("```").count() / 2
}

fn count_file_references(lower: &str) -> usize {
    FILE_SUFFIXES
        .iter()
        .map(|suffix| lower.matches(suffix).count())
        .sum()
}

fn has_long_context_signal(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    raw.chars().count() >= 1200 || count_code_blocks(raw) >= 2 || count_file_references(&lower) >= 3
}

/// Scores structural complexity signals rather than relying on one keyword.
/// User-authored text is only inspected in memory and never included in output.
fn complexity_score(raw: &str) -> usize {
    let lower = raw.to_ascii_lowercase();
    let mut score = 0;
    if raw.chars().count() >= 500 {
        score += 1;
    }
    if count_code_blocks(raw) >= 1 {
        score += 1;
    }
    if count_file_references(&lower) >= 2 {
        score += 1;
    }
    if raw
        .chars()
        .filter(|character| matches!(character, '?' | '？'))
        .count()
        >= 3
    {
        score += 1;
    }
    if raw.lines().count() >= 8 {
        score += 1;
    }
    score
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::ToolResultSignal;

    fn classify(text: &str) -> DifficultyDecision {
        assess_difficulty(&DifficultyInput {
            latest_user_text: text.into(),
            has_new_user_turn: true,
            ..Default::default()
        })
    }

    #[test]
    fn common_trivial_messages_route_flash() {
        for text in [
            "1",
            "hi",
            "hello",
            "你好",
            "在吗",
            "ok",
            "好的",
            "谢谢",
            "我交给你一个任务",
            "先别改代码",
        ] {
            let result = classify(text);
            assert_eq!(result.tier, Tier::Flash, "{text}: {result:?}");
            assert_eq!(result.reason_code, "trivial_chat", "{text}");
        }
    }

    #[test]
    fn narrow_and_simple_requests_route_flash_without_material_length_gate() {
        for (text, expected_reason) in [
            ("翻译 hello", "narrow_task"),
            ("润色：明天开会", "narrow_task"),
            ("把按钮文字改成保存", "simple_task"),
            ("给这个函数加注释", "simple_task"),
            ("把端口改成 8080", "simple_task"),
            ("What is the past tense of go?", "simple_qa"),
            ("Rust 中 vec! 宏如何创建空向量？", "simple_qa"),
        ] {
            let result = classify(text);
            assert_eq!(result.tier, Tier::Flash, "{text}: {result:?}");
            assert_eq!(result.reason_code, expected_reason, "{text}");
        }
    }

    #[test]
    fn complex_signals_conflicts_and_long_context_are_hard_guards() {
        let conflict =
            classify("Debug the deadlock across modules and format the root cause report as JSON.");
        assert_eq!(conflict.tier, Tier::Flagship);
        assert_eq!(conflict.reason_code, "complex_and_narrow_conflict");

        for text in [
            "请排查这个跨文件并发死锁的根因，并设计安全的锁顺序重构方案。",
            "Diagnose this intermittent race condition across modules.",
        ] {
            let result = classify(text);
            assert_eq!(result.tier, Tier::Flagship, "{text}");
            assert_eq!(result.reason_code, "complex_task");
        }

        let long = format!(
            "请仔细阅读这段项目上下文并给出结论。{}",
            "补充背景信息。".repeat(230)
        );
        let result = classify(&long);
        assert_eq!(result.tier, Tier::Flagship);
        assert_eq!(result.reason_code, "long_context_complex");

        let narrow_long = format!("请总结以下材料：{}", "普通背景材料。".repeat(150));
        assert_eq!(classify(&narrow_long).tier, Tier::Flash);

        let scored = format!(
            "请结合下列信息考虑方案？还要评估什么？有哪些结果？\n{}",
            "普通背景信息。\n".repeat(80)
        );
        let result = classify(&scored);
        assert_eq!(result.tier, Tier::Flagship);
        assert_eq!(result.reason_code, "high_complexity");
    }

    #[test]
    fn recent_complex_context_only_inherits_for_ambiguous_or_referential_followups() {
        for text in ["继续", "看看 B 模块"] {
            let result = assess_difficulty(&DifficultyInput {
                latest_user_text: text.into(),
                prior_user_texts: vec!["请排查这个跨模块竞态条件".into()],
                has_new_user_turn: true,
                ..Default::default()
            });
            assert_eq!(result.tier, Tier::Flagship, "{text}");
            assert_eq!(result.reason_code, "inherited_complex");
        }

        let fresh_request = assess_difficulty(&DifficultyInput {
            latest_user_text: "翻译 hello".into(),
            prior_user_texts: vec![
                "请排查这个跨模块死锁的根因".into(),
                "谢谢".into(),
                "在吗".into(),
            ],
            has_new_user_turn: true,
            ..Default::default()
        });
        assert_eq!(fresh_request.tier, Tier::Flash);
        assert_eq!(fresh_request.reason_code, "narrow_task");

        let three_rounds_old = assess_difficulty(&DifficultyInput {
            latest_user_text: "继续".into(),
            prior_user_texts: vec![
                "请排查这个跨模块死锁的根因".into(),
                "继续看一下日志".into(),
                "给我简要说明".into(),
            ],
            has_new_user_turn: true,
            ..Default::default()
        });
        assert_eq!(three_rounds_old.tier, Tier::Flagship);
        assert_eq!(three_rounds_old.reason_code, "uncertain_task");
    }

    #[test]
    fn short_engineering_requests_are_not_downgraded_by_length() {
        // Hard tasks are routinely written as one short line. Brevity alone must
        // never be treated as evidence of a small task.
        for text in [
            "实现一个分布式锁",
            "设计一个缓存方案",
            "帮我做个高可用架构",
            "排查一下这个死锁",
            "重构配置加载模块",
            "为什么 Redis 集群会脑裂？",
            "这个数据库索引怎么优化",
            "Implement a distributed lock",
            "Design the retry strategy",
            "Why does the connection pool starve?",
        ] {
            let result = classify(text);
            assert_eq!(result.tier, Tier::Flagship, "{text}: {result:?}");
        }
    }

    #[test]
    fn short_failure_reports_are_troubleshooting_not_chat() {
        // A one-line failure report needs diagnosis even without a task verb.
        for text in [
            "帮我看看这个错误",
            "这里有个bug",
            "这个崩溃怎么解决",
            "线上出故障了",
            "这个函数返回类型不对",
            "报错了怎么办",
            "it broke",
            "fix the bug",
            "why is it crashing",
            "blocking issue",
            "there is a problem here",
        ] {
            let result = classify(text);
            assert_eq!(result.tier, Tier::Flagship, "{text}: {result:?}");
        }
        // Bare ambiguous follow-ups stay Flagship instead of falling into simple_qa.
        for text in ["为什么", "为什么？", "怎么办"] {
            assert_eq!(classify(text).tier, Tier::Flagship, "{text}");
        }
    }

    #[test]
    fn short_chat_without_task_intent_still_uses_flash() {
        for text in [
            "今天天气怎么样？",
            "讲个笑话",
            "What is the past tense of go?",
        ] {
            let result = classify(text);
            assert_eq!(result.tier, Tier::Flash, "{text}: {result:?}");
        }
        // ...but a one-line question touching engineering nouns is not trivia.
        assert_eq!(classify("这个锁是做什么的？").tier, Tier::Flagship);
        assert_eq!(classify("What does this lock do?").tier, Tier::Flagship);
    }

    #[test]
    fn strategy_policies_have_distinct_fallback_behaviors_and_share_hard_guards() {
        let simple_edit = DifficultyInput {
            latest_user_text: "把按钮文字改成保存".into(),
            has_new_user_turn: true,
            ..Default::default()
        };
        assert_eq!(
            assess_difficulty_with_policy(&simple_edit, DifficultyPolicy::Balanced).tier,
            Tier::Flash
        );
        assert_eq!(
            assess_difficulty_with_policy(&simple_edit, DifficultyPolicy::Conservative).tier,
            Tier::Flagship
        );

        let medium_unknown = DifficultyInput {
            latest_user_text: "请先了解当前的情况和背景，我还没有确定具体方向，希望你给我一些建议并说明接下来可以怎样继续处理。".repeat(5),
            has_new_user_turn: true,
            ..Default::default()
        };
        assert_eq!(
            assess_difficulty_with_policy(&medium_unknown, DifficultyPolicy::Balanced).tier,
            Tier::Flagship
        );
        assert_eq!(
            assess_difficulty_with_policy(&medium_unknown, DifficultyPolicy::CostFirst).tier,
            Tier::Flash
        );
        let inherited_ambiguous = DifficultyInput {
            latest_user_text: "继续".into(),
            prior_user_texts: vec!["请排查这个跨模块死锁的根因".into()],
            has_new_user_turn: true,
            ..Default::default()
        };
        assert_eq!(
            assess_difficulty_with_policy(&inherited_ambiguous, DifficultyPolicy::CostFirst).tier,
            Tier::Flash
        );

        let tool_error = DifficultyInput {
            latest_user_text: "ok".into(),
            tool_results: vec![ToolResultSignal {
                is_error: true,
                text_snippet: "failed".into(),
            }],
            has_new_user_turn: true,
            ..Default::default()
        };
        for policy in [
            DifficultyPolicy::Conservative,
            DifficultyPolicy::Balanced,
            DifficultyPolicy::CostFirst,
        ] {
            let result = assess_difficulty_with_policy(&tool_error, policy);
            assert_eq!(result.tier, Tier::Flagship);
            assert_eq!(result.reason_code, "tool_replan");
        }
    }

    #[test]
    fn tool_continuation_and_tool_error_trigger_flagship() {
        let continuation = assess_difficulty(&DifficultyInput {
            has_unanswered_tool_results: true,
            has_new_user_turn: false,
            ..Default::default()
        });
        assert_eq!(continuation.tier, Tier::Flagship);
        assert_eq!(continuation.reason_code, "tool_continuation");

        let error = assess_difficulty(&DifficultyInput {
            latest_user_text: "format output".into(),
            tool_results: vec![ToolResultSignal {
                is_error: true,
                text_snippet: "exit code 101".into(),
            }],
            has_new_user_turn: true,
            ..Default::default()
        });
        assert_eq!(error.tier, Tier::Flagship);
        assert_eq!(error.reason_code, "tool_replan");
    }
}
