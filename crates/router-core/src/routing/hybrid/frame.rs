use std::ops::Range;

use super::*;

fn identifier(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// ASCII case-folding plus identifier boundaries at either ASCII end of the
/// literal. Chinese adjacency is a boundary; underscores and digits are not.
pub fn boundary_contains(text: &str, literal: &str) -> bool {
    !spans(text, literal).is_empty()
}

pub(super) fn spans(text: &str, literal: &str) -> Vec<Range<usize>> {
    if literal.trim().is_empty() {
        return Vec::new();
    }
    let text = text.to_ascii_lowercase();
    let literal = literal.to_ascii_lowercase();
    text.match_indices(&literal)
        .filter_map(|(start, _)| {
            let end = start + literal.len();
            let left_ok = !identifier(literal.as_bytes()[0])
                || start == 0
                || !identifier(text.as_bytes()[start - 1]);
            let right_ok = !identifier(*literal.as_bytes().last().unwrap())
                || end == text.len()
                || !identifier(text.as_bytes()[end]);
            (left_ok && right_ok).then_some(start..end)
        })
        .collect()
}

pub(super) fn any_spans(text: &str, words: &[String]) -> Vec<Range<usize>> {
    words.iter().flat_map(|word| spans(text, word)).collect()
}
pub(super) fn has(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| boundary_contains(text, word))
}
pub(super) fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}
pub(super) fn clause_break(c: char) -> bool {
    matches!(
        c,
        ',' | '，' | ';' | '；' | '.' | '。' | '!' | '！' | '?' | '？' | '\n'
    )
}

#[derive(Default)]
pub(super) struct InstructionFrame {
    pub(super) text: String,
    pub(super) material_anchors: Vec<Range<usize>>,
    pub(super) ambiguous: bool,
    pub(super) tags: Vec<HybridEvidenceTag>,
}

/// Blanking keeps UTF-8 byte offsets stable and cannot leak material into role
/// scoring. Ambiguous block/quote scopes fail closed; unmatched inline double
/// quotes remain ordinary text, while an open code fence masks through EOF.
pub(super) fn role_terms(group: &RouteGroup) -> (Vec<String>, Vec<String>) {
    let mut objects = Vec::new();
    let mut actions = vec![
        "写",
        "实现",
        "翻译",
        "总结",
        "分析",
        "排查",
        "write",
        "implement",
        "translate",
        "summarize",
        "diagnose",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<Vec<_>>();
    for role in &group.roles {
        let mut evidence = role.evidence.clone();
        if let Some(template) = evidence.builtin_template {
            add_builtin(&mut evidence, template);
        }
        objects.extend(evidence.deliverables);
        actions.extend(evidence.actions);
        for pattern in evidence.action_object_patterns {
            objects.extend(pattern.objects);
            actions.extend(pattern.actions);
        }
    }
    objects.sort_by_key(|term| std::cmp::Reverse(term.len()));
    objects.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    actions.sort_by_key(|term| std::cmp::Reverse(term.len()));
    actions.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    (objects, actions)
}

fn transform_delimiter(text: &str) -> Option<usize> {
    let lower = text.to_ascii_lowercase();
    let verbs = [
        "翻译",
        "译成",
        "翻成",
        "总结",
        "摘要",
        "概括",
        "translate",
        "summarize",
        "summarise",
    ];
    let verb_end = verbs
        .iter()
        .filter_map(|verb| lower.find(verb).map(|start| (start, start + verb.len())))
        .min_by_key(|(start, _)| *start)
        .map(|(_, end)| end)?;

    for (offset, character) in text[verb_end..].char_indices() {
        let index = verb_end + offset;
        if !matches!(character, ':' | '：' | '\n') {
            continue;
        }
        if character == ':' {
            let after = &text[index + character.len_utf8()..];
            let before = text[..index].chars().next_back();
            let after_first = after.chars().next();
            let url_scheme = after.starts_with("//");
            let time = before.is_some_and(|c| c.is_ascii_digit())
                && after_first.is_some_and(|c| c.is_ascii_digit());
            if url_scheme || time {
                continue;
            }
        }
        return Some(index);
    }
    None
}

fn is_standalone_chinese_bie(clause: &str, start: usize, end: usize) -> bool {
    let prev = clause[..start].chars().next_back();
    let next = clause[end..].chars().next();
    let compound_prev = prev.is_some_and(|c| {
        "区特分识级辨类差个告离判鉴甄性派国省市组班系科门种道辞送永惜阔久临话作拜挥吻".contains(c)
    });
    let compound_next = next.is_some_and(|c| "的人处名称号样致墅针具出开扭离过".contains(c));
    !compound_prev && !compound_next
}

pub(super) fn instruction_frame(raw: &str, group: &RouteGroup) -> InstructionFrame {
    let mut frame = InstructionFrame {
        text: raw.to_owned(),
        ..Default::default()
    };
    let mut bytes = raw.as_bytes().to_vec();
    let mut pos = 0;
    while pos < raw.len() {
        let rest = &raw[pos..];
        let (open, close, is_block_fence) = if rest.starts_with("```") {
            ("```", "```", true)
        } else if rest.starts_with("~~~") {
            ("~~~", "~~~", true)
        } else if rest.starts_with('`') {
            ("`", "`", false)
        } else if rest.starts_with('"') {
            ("\"", "\"", false)
        } else if rest.starts_with('“') {
            ("“", "”", false)
        } else if rest.starts_with('「') {
            ("「", "」", false)
        } else {
            pos += rest.chars().next().unwrap().len_utf8();
            continue;
        };
        let content_start = pos + open.len();
        let Some(offset) = raw[content_start..].find(close) else {
            if is_block_fence {
                frame.material_anchors.push(pos..raw.len());
                bytes[pos..].fill(b' ');
            } else if open != "\"" {
                frame.ambiguous = true;
            }
            break;
        };
        let end = content_start + offset + close.len();
        frame.material_anchors.push(pos..end);
        bytes[pos..end].fill(b' ');
        pos = end;
    }
    frame.text = String::from_utf8(bytes).expect("only entire UTF-8 spans were blanked");
    // Find a legal delimiter only after the transform verb. URL scheme and
    // clock-time colons are part of the operand, not the transform boundary.
    if let Some(delimiter) = transform_delimiter(&frame.text) {
        let prefix = &frame.text[..delimiter];
        if !has(
            prefix,
            &["然后", "再写", "并实现", "and implement", "then write"],
        ) {
            frame.material_anchors.push(delimiter..raw.len());
            frame.text.truncate(delimiter);
        }
    }
    if !frame.material_anchors.is_empty() {
        frame.tags.push(HybridEvidenceTag::MaterialIsolated);
    }
    // Explicit primary/secondary wording is the only supported local precedence
    // cue. Merely saying "first ... then ..." never establishes priority.
    for (primary, secondary) in [
        ("主要任务是", "次要任务是"),
        ("primary task:", "secondary task:"),
    ] {
        let lower = frame.text.to_ascii_lowercase();
        if let (Some(start), Some(end)) = (lower.find(primary), lower.find(secondary)) {
            if start < end {
                frame.text = frame.text[start + primary.len()..end].to_owned();
                frame.material_anchors.clear();
                frame.tags.push(HybridEvidenceTag::ExplicitPrimaryTask);
                break;
            }
        }
    }
    let (objects, actions) = role_terms(group);
    let mut cleaned = String::new();
    for clause in frame.text.split_inclusive(clause_break) {
        let markers = [
            "不要", "别", "无需", "不用", "don't", "do not", "never", "not",
        ];
        let lower = clause.to_ascii_lowercase();
        let lower_ref = lower.as_str();
        let negative = markers
            .iter()
            .flat_map(|marker| {
                spans(lower_ref, marker).into_iter().filter(move |span| {
                    *marker != "别" || is_standalone_chinese_bie(lower_ref, span.start, span.end)
                })
            })
            .min_by_key(|span| span.start);
        let Some(negative) = negative else {
            cleaned.push_str(clause);
            continue;
        };
        let tail = &clause[negative.end..];
        let contrast = ["而是", "但是", "instead", "but"]
            .iter()
            .flat_map(|word| spans(tail, word))
            .min_by_key(|span| span.start);
        let end = contrast.as_ref().map_or(tail.len(), |span| span.start);
        let scope = &tail[..end];
        let mut action_spans = any_spans(scope, &actions);
        action_spans.sort_by_key(|span| (span.start, span.end));
        action_spans.dedup();
        let action_count = action_spans.len();
        let known_object = !any_spans(scope, &objects).is_empty();
        if action_count >= 2 || (action_count == 1 && !known_object) {
            frame.ambiguous = true;
        }
        cleaned.push_str(&clause[..negative.start]);
        // Preserve offsets of all surviving instruction evidence. A zero-action
        // negation without a role deliverable is only a constraint/style clause.
        cleaned.extend(std::iter::repeat_n(' ', negative.len() + end));
        if let Some(contrast) = contrast {
            cleaned.push_str(&tail[contrast.start..]);
        }
        frame.tags.push(HybridEvidenceTag::LocalNegation);
    }
    frame.text = cleaned;
    frame.tags.sort_by_key(|tag| *tag as u8);
    frame.tags.dedup();
    frame
}
