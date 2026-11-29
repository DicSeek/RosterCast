use crate::config::Tier;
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
    "漏洞",
    "回归",
    "堆栈",
    "测试失败",
    "权衡",
    "深层原因",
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

/// Deterministically classifies request difficulty using ONLY user task,
/// conversation progress, and tool result signals. Fixed system prompts and
/// mounted tool counts are deliberately ignored.
pub fn assess_difficulty(input: &DifficultyInput) -> DifficultyDecision {
    // 1. Tool execution failure or contradictory output -> Flagship replanning
    for tr in &input.tool_results {
        if tr.is_error || contains_any(&tr.text_snippet.to_ascii_lowercase(), TOOL_ERROR_MARKERS) {
            return DifficultyDecision {
                tier: Tier::Flagship,
                reason_code: "tool_replan",
            };
        }
    }

    let latest_trimmed = input.latest_user_text.trim();
    let latest_lower = latest_trimmed.to_ascii_lowercase();

    // 2. Tool-result continuation without a fresh user prompt -> Flagship
    if input.has_unanswered_tool_results && !input.has_new_user_turn {
        return DifficultyDecision {
            tier: Tier::Flagship,
            reason_code: "tool_continuation",
        };
    }

    // 3. Missing or ambiguous short follow-up -> Flagship
    if latest_trimmed.is_empty() || is_ambiguous_followup(&latest_lower, latest_trimmed) {
        return DifficultyDecision {
            tier: Tier::Flagship,
            reason_code: "uncertain_task",
        };
    }

    let has_complex = contains_complex_signal(&latest_lower, latest_trimmed);
    let has_narrow = contains_narrow_signal(&latest_lower, latest_trimmed);

    // 4. Explicit conflict between narrow and complex signals -> Flagship
    if has_complex && has_narrow {
        return DifficultyDecision {
            tier: Tier::Flagship,
            reason_code: "uncertain_task",
        };
    }

    // 5. Explicit complex task -> Flagship
    if has_complex {
        return DifficultyDecision {
            tier: Tier::Flagship,
            reason_code: "complex_task",
        };
    }

    // 6. Ongoing complex conversation must NOT drop to Flash just because
    //    the newest follow-up message is short or referential.
    let prior_complex = input.prior_user_texts.iter().any(|p| {
        let p_lower = p.to_ascii_lowercase();
        contains_complex_signal(&p_lower, p)
    });
    if prior_complex && (!has_narrow || !has_sufficient_material(latest_trimmed, false)) {
        return DifficultyDecision {
            tier: Tier::Flagship,
            reason_code: "complex_task",
        };
    }

    // 7. Narrow, bounded task with sufficient provided material -> Flash
    if has_narrow {
        let has_prior_material = input
            .prior_user_texts
            .iter()
            .any(|p| p.chars().count() >= 24);
        if has_sufficient_material(latest_trimmed, has_prior_material) {
            return DifficultyDecision {
                tier: Tier::Flash,
                reason_code: "narrow_task",
            };
        }
        return DifficultyDecision {
            tier: Tier::Flagship,
            reason_code: "uncertain_task",
        };
    }

    // 8. Anything not clearly narrow and bounded defaults safely to Flagship
    DifficultyDecision {
        tier: Tier::Flagship,
        reason_code: "uncertain_task",
    }
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

fn contains_complex_signal(lower: &str, raw: &str) -> bool {
    contains_any(lower, COMPLEX_EN) || contains_any(raw, COMPLEX_ZH)
}

fn contains_narrow_signal(lower: &str, raw: &str) -> bool {
    contains_any(lower, NARROW_EN) || contains_any(raw, NARROW_ZH)
}

fn is_ambiguous_followup(lower: &str, raw: &str) -> bool {
    let stripped = lower.trim_matches(|c: char| {
        c.is_ascii_punctuation() || c.is_whitespace() || "。！？，、".contains(c)
    });
    let raw_stripped = raw.trim_matches(|c: char| {
        c.is_ascii_punctuation() || c.is_whitespace() || "。！？，、".contains(c)
    });
    AMBIGUOUS_EXACT
        .iter()
        .any(|p| stripped == *p || raw_stripped == *p)
}

fn has_sufficient_material(raw: &str, has_prior_material: bool) -> bool {
    if raw.contains('\n') || raw.contains("```") || raw.contains(':') || raw.contains('：') {
        return raw.chars().count() >= 14;
    }
    if has_prior_material && raw.chars().count() >= 8 {
        return true;
    }
    raw.chars().count() >= 20
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::ToolResultSignal;

    #[test]
    fn narrow_polish_with_huge_system_prompt_and_many_tools_stays_flash() {
        let d = assess_difficulty(&DifficultyInput {
            latest_user_text:
                "请帮我润色下面这段话，使其更正式：\n今天接口已经上线，欢迎大家试用并反馈问题。"
                    .into(),
            system_prompt_chars: 50_000,
            mounted_tool_count: 42,
            has_new_user_turn: true,
            ..Default::default()
        });
        assert_eq!(d.tier, Tier::Flash);
        assert_eq!(d.reason_code, "narrow_task");
    }

    #[test]
    fn ambiguous_continue_after_complex_work_stays_flagship() {
        let d = assess_difficulty(&DifficultyInput {
            latest_user_text: "继续".into(),
            prior_user_texts: vec!["排查这个跨模块竞态条件".into()],
            prior_assistant_turns: 2,
            has_new_user_turn: true,
            ..Default::default()
        });
        assert_eq!(d.tier, Tier::Flagship);
        assert_eq!(d.reason_code, "uncertain_task");
    }

    #[test]
    fn short_followup_in_complex_session_stays_flagship() {
        let d = assess_difficulty(&DifficultyInput {
            latest_user_text: "看看 B 模块".into(),
            prior_user_texts: vec!["请排查间歇性测试失败的根因并设计跨文件修复方案".into()],
            prior_assistant_turns: 1,
            has_new_user_turn: true,
            ..Default::default()
        });
        assert_eq!(d.tier, Tier::Flagship);
        assert_eq!(d.reason_code, "complex_task");
    }

    #[test]
    fn tool_error_triggers_flagship_replan() {
        let d = assess_difficulty(&DifficultyInput {
            latest_user_text: "format output".into(),
            tool_results: vec![ToolResultSignal {
                is_error: true,
                text_snippet: "exit code 101".into(),
            }],
            has_new_user_turn: true,
            ..Default::default()
        });
        assert_eq!(d.tier, Tier::Flagship);
        assert_eq!(d.reason_code, "tool_replan");
    }

    #[test]
    fn conflicting_signals_go_to_flagship() {
        let d = assess_difficulty(&DifficultyInput {
            latest_user_text:
                "Debug this intermittent race condition and format the report as JSON".into(),
            has_new_user_turn: true,
            ..Default::default()
        });
        assert_eq!(d.tier, Tier::Flagship);
        assert_eq!(d.reason_code, "uncertain_task");
    }
}
