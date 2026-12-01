//! Pure hybrid_v1 stages 0–2. No classifier, filesystem, clock, affinity store,
//! default selection or dispatch lives here. Callers supply a request-scoped,
//! already-checked eligibility/binding snapshot. Runtime/preview are NOT wired
//! to this module yet; eventual dispatch must still use the existing selector's
//! protocol, cross-provider, retry and binding restrictions.

use std::ops::Range;

use crate::config::{
    DifficultyPolicy, RoleActionObjectPattern, RoleBuiltinTemplate, RoleLocalEvidence,
    RouteCondition, RouteDifficulty, RouteGroup, RouteGroupStrategy, RouteMatchMode, RouteMember,
    RouteRoleConfig, RouteRule, Tier,
};
use crate::routing::difficulty::{
    assess_difficulty_with_policy, contains_complex_signal, contains_trouble_signal,
    has_task_intent, is_ambiguous_followup, is_simple_arithmetic, is_simple_qa, is_trivial_chat,
};
use crate::routing::{DifficultyInput, RouteErrorKind, RouteRequest};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HybridBinding {
    Unbound,
    Bound(RouteMember),
    /// Includes expired, conflicting and protocol-invalid bindings. Never
    /// reinterpret a failed binding as an unbound/new task.
    Rejected(RouteErrorKind),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HybridMemberEligibility {
    pub member: RouteMember,
    /// None means qualified for this exact request, including protocol,
    /// capabilities, context and budget. Missing/duplicate entries fail closed.
    pub rejection: Option<RouteErrorKind>,
}

#[derive(Debug, Clone)]
pub struct HybridPreflight {
    pub binding: HybridBinding,
    pub members: Vec<HybridMemberEligibility>,
    pub max_request_cost_usd: Option<f64>,
    pub difficulty_policy: DifficultyPolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HybridStage {
    Protection,
    HardRule,
    LocalRole,
}

/// Finite telemetry labels, never snippets of request/material/config prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HybridEvidenceTag {
    BindingReused,
    HardRuleMatched,
    LaterHardRulesOverridden,
    ExplicitDeliverable,
    AlignedAction,
    IndependentSignal,
    LightTaskAffirmative,
    MaterialIsolated,
    LocalNegation,
    InheritedUserTask,
    ExplicitPrimaryTask,
    AuthorizedFallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HybridUndecidedReason {
    InsufficientEvidence,
    MemberMarginTooSmall,
    ConflictingDeliverables,
    AmbiguousInstruction,
    MissingHistory,
    AmbiguousHistory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HybridRejectionReason {
    WrongStrategy,
    GroupDisabled,
    BindingInvalid,
    BudgetUnestimable,
    NoEligibleMembers,
    SelectedTargetUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HybridDecisionMeta {
    pub stage: HybridStage,
    pub rule_id: Option<String>,
    pub role_id: Option<String>,
    pub evidence: Vec<HybridEvidenceTag>,
    pub skip_remote_classifier: bool,
    pub shadowed_rules: Vec<String>,
}

impl HybridDecisionMeta {
    fn new(stage: HybridStage) -> Self {
        Self {
            stage,
            rule_id: None,
            role_id: None,
            evidence: Vec::new(),
            skip_remote_classifier: true,
            shadowed_rules: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HybridLocalOutcome {
    Selected {
        /// The responsibility/rule's owner is retained even on failover.
        primary_member: RouteMember,
        member: RouteMember,
        /// Eligible, explicitly authorized remaining alternatives only.
        fallback_members: Vec<RouteMember>,
        score: Option<u8>,
        meta: HybridDecisionMeta,
    },
    Undecided {
        reason: HybridUndecidedReason,
        meta: HybridDecisionMeta,
    },
    Rejected {
        reason: HybridRejectionReason,
        error_kind: RouteErrorKind,
        primary_member: Option<RouteMember>,
        meta: HybridDecisionMeta,
    },
}

impl HybridLocalOutcome {
    pub fn meta(&self) -> &HybridDecisionMeta {
        match self {
            Self::Selected { meta, .. }
            | Self::Undecided { meta, .. }
            | Self::Rejected { meta, .. } => meta,
        }
    }
}

fn eligibility(
    group: &RouteGroup,
    checks: &HybridPreflight,
    member: &RouteMember,
) -> Result<(), RouteErrorKind> {
    if !group.members.contains(member) {
        return Err(RouteErrorKind::NoQualifiedCandidate);
    }
    let mut entries = checks
        .members
        .iter()
        .filter(|entry| &entry.member == member);
    let Some(entry) = entries.next() else {
        return Err(RouteErrorKind::NoQualifiedCandidate);
    };
    if entries.next().is_some() {
        return Err(RouteErrorKind::NoQualifiedCandidate);
    }
    entry.rejection.clone().map_or(Ok(()), Err)
}

fn rejected(
    reason: HybridRejectionReason,
    error_kind: RouteErrorKind,
    primary_member: Option<RouteMember>,
    meta: HybridDecisionMeta,
) -> HybridLocalOutcome {
    HybridLocalOutcome::Rejected {
        reason,
        error_kind,
        primary_member,
        meta,
    }
}

fn undecided(
    reason: HybridUndecidedReason,
    skip_remote: bool,
    evidence: Vec<HybridEvidenceTag>,
) -> HybridLocalOutcome {
    let mut meta = HybridDecisionMeta::new(HybridStage::LocalRole);
    meta.skip_remote_classifier = skip_remote;
    meta.evidence = evidence;
    HybridLocalOutcome::Undecided { reason, meta }
}

/// Runs only protections, explicit hard rules and finite local role evidence.
/// Undecided is NOT a default/light classification: the caller owns stages 3/4.
pub fn decide_hybrid_local(
    group: &RouteGroup,
    req: &RouteRequest,
    checks: &HybridPreflight,
) -> HybridLocalOutcome {
    let protection = HybridDecisionMeta::new(HybridStage::Protection);
    if group.strategy != RouteGroupStrategy::HybridV1 {
        return rejected(
            HybridRejectionReason::WrongStrategy,
            RouteErrorKind::NoQualifiedCandidate,
            None,
            protection,
        );
    }
    if !group.enabled {
        return rejected(
            HybridRejectionReason::GroupDisabled,
            RouteErrorKind::NoQualifiedCandidate,
            None,
            protection,
        );
    }
    if let HybridBinding::Rejected(error) = &checks.binding {
        return rejected(
            HybridRejectionReason::BindingInvalid,
            error.clone(),
            None,
            protection,
        );
    }
    if matches!(checks.binding, HybridBinding::Unbound) && !req.affinity_keys.is_empty() {
        return rejected(
            HybridRejectionReason::BindingInvalid,
            RouteErrorKind::StateExpiredOrUnknown,
            None,
            protection,
        );
    }
    if let HybridBinding::Bound(member) = &checks.binding {
        if !group.members.contains(member) {
            return rejected(
                HybridRejectionReason::BindingInvalid,
                RouteErrorKind::StateConflict,
                Some(member.clone()),
                protection,
            );
        }
    }
    if req.unestimable_for_budget && checks.max_request_cost_usd.is_some() {
        return rejected(
            HybridRejectionReason::BudgetUnestimable,
            RouteErrorKind::BudgetUnestimable,
            None,
            protection,
        );
    }
    if let HybridBinding::Bound(member) = &checks.binding {
        let mut meta = protection;
        meta.evidence.push(HybridEvidenceTag::BindingReused);
        return match eligibility(group, checks, member) {
            Ok(()) => HybridLocalOutcome::Selected {
                primary_member: member.clone(),
                member: member.clone(),
                fallback_members: Vec::new(),
                score: None,
                meta,
            },
            Err(error) => rejected(
                HybridRejectionReason::BindingInvalid,
                error,
                Some(member.clone()),
                meta,
            ),
        };
    }
    if !group
        .members
        .iter()
        .any(|member| eligibility(group, checks, member).is_ok())
    {
        return rejected(
            HybridRejectionReason::NoEligibleMembers,
            RouteErrorKind::NoQualifiedCandidate,
            None,
            protection,
        );
    }

    let matches = matching_hard_rule_ids(group, req, checks.difficulty_policy);
    if let Some(first) = matches.first() {
        let rule = group
            .hard_rules
            .iter()
            .find(|rule| &rule.id == first)
            .expect("matched rule exists");
        let mut meta = HybridDecisionMeta::new(HybridStage::HardRule);
        meta.rule_id = Some(rule.id.clone());
        meta.evidence.push(HybridEvidenceTag::HardRuleMatched);
        meta.shadowed_rules = matches.iter().skip(1).cloned().collect();
        if matches.len() > 1 {
            meta.evidence
                .push(HybridEvidenceTag::LaterHardRulesOverridden);
        }
        return finalize_selection(
            group,
            checks,
            &rule.target,
            &rule.fallback_members,
            None,
            meta,
        );
    }

    let current = normalize(&req.difficulty.latest_user_text);
    if is_continuation(&current) {
        return undecided(HybridUndecidedReason::AmbiguousHistory, true, Vec::new());
    }
    if is_revision(group, &current) {
        let previous = req
            .difficulty
            .prior_user_texts
            .iter()
            .rev()
            .find(|text| !text.trim().is_empty());
        let Some(previous) = previous else {
            return undecided(HybridUndecidedReason::MissingHistory, true, Vec::new());
        };
        if is_revision(group, &normalize(previous)) || is_continuation(&normalize(previous)) {
            return undecided(HybridUndecidedReason::AmbiguousHistory, true, Vec::new());
        }
        return decide_roles(group, req, checks, previous, true);
    }
    decide_roles(group, req, checks, &req.difficulty.latest_user_text, false)
}

fn finalize_selection(
    group: &RouteGroup,
    checks: &HybridPreflight,
    target: &RouteMember,
    fallbacks: &[RouteMember],
    score: Option<u8>,
    mut meta: HybridDecisionMeta,
) -> HybridLocalOutcome {
    let primary = eligibility(group, checks, target);
    let mut eligible = Vec::new();
    if group.allow_member_fallback {
        for member in fallbacks.iter().take(crate::config::MAX_ROUTE_FALLBACKS) {
            if member != target
                && !eligible.contains(member)
                && eligibility(group, checks, member).is_ok()
            {
                eligible.push(member.clone());
            }
        }
    }
    let member = match primary {
        Ok(()) => target.clone(),
        Err(error) => {
            if eligible.is_empty() {
                return rejected(
                    HybridRejectionReason::SelectedTargetUnavailable,
                    error,
                    Some(target.clone()),
                    meta,
                );
            }
            meta.evidence.push(HybridEvidenceTag::AuthorizedFallback);
            eligible.remove(0)
        }
    };
    HybridLocalOutcome::Selected {
        primary_member: target.clone(),
        member,
        fallback_members: eligible,
        score,
        meta,
    }
}

/// Exact request-specific coverage diagnostics. First match wins; every later
/// returned ID is overridden, including matches aimed at the same member.
pub fn matching_hard_rule_ids(
    group: &RouteGroup,
    req: &RouteRequest,
    policy: DifficultyPolicy,
) -> Vec<String> {
    if group.strategy != RouteGroupStrategy::HybridV1 {
        return Vec::new();
    }
    let tier = assess_difficulty_with_policy(&req.difficulty, policy).tier;
    let tool_error = tool_error(req, policy);
    group
        .hard_rules
        .iter()
        .filter(|rule| hard_rule_matches(rule, req, tier, tool_error))
        .map(|rule| rule.id.clone())
        .collect()
}

fn tool_error(req: &RouteRequest, policy: DifficultyPolicy) -> bool {
    let signals = DifficultyInput {
        tool_results: req.difficulty.tool_results.clone(),
        ..Default::default()
    };
    assess_difficulty_with_policy(&signals, policy).reason_code == "tool_replan"
}

fn hard_rule_matches(rule: &RouteRule, req: &RouteRequest, tier: Tier, tool_error: bool) -> bool {
    let matches = |condition: &RouteCondition| match condition {
        RouteCondition::Keywords { keywords } => keywords
            .iter()
            .any(|word| boundary_contains(&req.difficulty.latest_user_text, word)),
        RouteCondition::ActionObject { pattern } => {
            let text = &req.difficulty.latest_user_text;
            any_spans(text, &pattern.actions).iter().any(|action| {
                any_spans(text, &pattern.objects).iter().any(|object| {
                    pair_in_clause(
                        text,
                        action,
                        object,
                        pattern.max_gap_chars,
                        pattern.allow_object_before_action,
                    )
                })
            })
        }
        RouteCondition::HasImages => req.required_capabilities.images,
        RouteCondition::InputLength { min, max } => {
            let chars = req.difficulty.latest_user_text.chars().count() as u64;
            min.is_none_or(|min| chars >= min) && max.is_none_or(|max| chars <= max)
        }
        RouteCondition::ToolError => tool_error,
        RouteCondition::StructuredOutput => req.required_capabilities.structured_output,
        RouteCondition::Difficulty { difficulty } => matches!(
            (difficulty, tier),
            (RouteDifficulty::Simple, Tier::Flash) | (RouteDifficulty::Complex, Tier::Flagship)
        ),
    };
    !rule.conditions.is_empty()
        && match rule.match_mode {
            RouteMatchMode::Any => rule.conditions.iter().any(matches),
            RouteMatchMode::All => rule.conditions.iter().all(matches),
        }
}

fn identifier(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// ASCII case-folding plus identifier boundaries at either ASCII end of the
/// literal. Chinese adjacency is a boundary; underscores and digits are not.
pub fn boundary_contains(text: &str, literal: &str) -> bool {
    !spans(text, literal).is_empty()
}

fn spans(text: &str, literal: &str) -> Vec<Range<usize>> {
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

fn any_spans(text: &str, words: &[String]) -> Vec<Range<usize>> {
    words.iter().flat_map(|word| spans(text, word)).collect()
}
fn has(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| boundary_contains(text, word))
}
fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}
fn clause_break(c: char) -> bool {
    matches!(
        c,
        ',' | '，' | ';' | '；' | '.' | '。' | '!' | '！' | '?' | '？' | '\n'
    )
}

#[derive(Default)]
struct InstructionFrame {
    text: String,
    material_anchors: Vec<Range<usize>>,
    ambiguous: bool,
    tags: Vec<HybridEvidenceTag>,
}

/// Blanking keeps UTF-8 byte offsets stable and cannot leak material into role
/// scoring. Ambiguous block/quote scopes fail closed; unmatched inline double
/// quotes remain ordinary text, while an open code fence masks through EOF.
fn role_terms(group: &RouteGroup) -> (Vec<String>, Vec<String>) {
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

fn instruction_frame(raw: &str, group: &RouteGroup) -> InstructionFrame {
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
        let negative = markers
            .iter()
            .flat_map(|marker| spans(&lower, marker))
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

#[derive(Debug, Clone)]
struct RoleScore<'a> {
    role: &'a RouteRoleConfig,
    score: u8,
    aligned: bool,
    tags: Vec<HybridEvidenceTag>,
}

fn pair_in_clause(
    text: &str,
    action: &Range<usize>,
    object: &Range<usize>,
    gap: usize,
    reverse: bool,
) -> bool {
    if overlaps(action, object) {
        return false;
    }
    let between = if action.end <= object.start {
        &text[action.end..object.start]
    } else if reverse && object.end <= action.start {
        &text[object.end..action.start]
    } else {
        return false;
    };
    between.chars().count() <= gap
        && !between.chars().any(clause_break)
        && !has(between, &["然后", "再", "then", "and", "但是", "but"])
}

fn score_role<'a>(
    role: &'a RouteRoleConfig,
    frame: &InstructionFrame,
    light_allowed: bool,
) -> RoleScore<'a> {
    let mut evidence = role.evidence.clone();
    if let Some(template) = evidence.builtin_template {
        add_builtin(&mut evidence, template);
    }
    let text = &frame.text;
    let mut result = RoleScore {
        role,
        score: 0,
        aligned: false,
        tags: Vec::new(),
    };
    if evidence
        .exclusions
        .iter()
        .any(|term| boundary_contains(text, term))
    {
        return result;
    }
    let mut objects = any_spans(text, &evidence.deliverables);
    let mut actions = any_spans(text, &evidence.actions);
    let mut aligned = actions.iter().any(|a| {
        objects
            .iter()
            .any(|o| pair_in_clause(text, a, o, 16, false))
    });
    for pattern in &evidence.action_object_patterns {
        let pattern_objects = any_spans(text, &pattern.objects);
        let pattern_actions = any_spans(text, &pattern.actions);
        aligned |= pattern_actions.iter().any(|a| {
            pattern_objects.iter().any(|o| {
                pair_in_clause(
                    text,
                    a,
                    o,
                    pattern.max_gap_chars,
                    pattern.allow_object_before_action,
                )
            })
        });
        objects.extend(pattern_objects);
        actions.extend(pattern_actions);
    }
    // Transforms have an explicit requested operation AND an independently
    // identifiable operand (pointer/material/language); quoted code is only an
    // operand, never an engineering deliverable/action.
    if evidence.builtin_template == Some(RoleBuiltinTemplate::WritingTranslation) {
        let transform = [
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
        let ops: Vec<_> = transform
            .iter()
            .flat_map(|word| spans(text, word))
            .collect();
        let pointers: Vec<_> = [
            "这段",
            "这封",
            "以下内容",
            "一下",
            "成中文",
            "成英文",
            "the following",
            "following",
            "this",
            "into chinese",
            "into english",
        ]
        .iter()
        .flat_map(|word| spans(text, word))
        .collect();
        let pair = ops.iter().any(|op| {
            pointers
                .iter()
                .any(|p| !overlaps(op, p) && pair_in_clause(text, op, p, 32, true))
        });
        if !ops.is_empty() && (pair || !frame.material_anchors.is_empty()) {
            aligned = true;
            objects.extend(pointers);
            objects.extend(frame.material_anchors.iter().cloned());
            actions.extend(ops);
        }
    }
    let mut tags = Vec::new();
    if !objects.is_empty() {
        result.score += 3;
        tags.push(HybridEvidenceTag::ExplicitDeliverable);
    }
    if aligned {
        result.score += 2;
        tags.push(HybridEvidenceTag::AlignedAction);
    }
    let independent = evidence
        .independent_signals
        .iter()
        .filter(|term| {
            // The same configured literal cannot become a second evidence family,
            // even if repeated elsewhere in the sentence.
            !evidence
                .deliverables
                .iter()
                .chain(&evidence.actions)
                .any(|other| other.eq_ignore_ascii_case(term))
                && !evidence.action_object_patterns.iter().any(|p| {
                    p.objects
                        .iter()
                        .chain(&p.actions)
                        .any(|other| other.eq_ignore_ascii_case(term))
                })
        })
        .flat_map(|term| spans(text, term))
        .any(|span| {
            objects
                .iter()
                .chain(&actions)
                .all(|used| !overlaps(used, &span))
        });
    if independent {
        result.score += 1;
        tags.push(HybridEvidenceTag::IndependentSignal);
    }
    if (evidence.light_task_mode
        || evidence.builtin_template == Some(RoleBuiltinTemplate::GeneralLight))
        && light_allowed
        && affirmative_light(text)
    {
        result.score = result.score.max(5);
        aligned = true;
        tags.push(HybridEvidenceTag::LightTaskAffirmative);
    }
    result.aligned = aligned;
    result.tags = tags;
    result
}

fn decide_roles(
    group: &RouteGroup,
    req: &RouteRequest,
    checks: &HybridPreflight,
    text: &str,
    inherited: bool,
) -> HybridLocalOutcome {
    let mut frame = instruction_frame(text, group);
    if inherited {
        frame.tags.push(HybridEvidenceTag::InheritedUserTask);
    }
    if frame.ambiguous {
        return undecided(
            HybridUndecidedReason::AmbiguousInstruction,
            inherited,
            frame.tags,
        );
    }
    let lower = frame.text.to_ascii_lowercase();
    let light_allowed = !req.required_capabilities.images
        && !req.required_capabilities.structured_output
        && !tool_error(req, checks.difficulty_policy)
        && !contains_trouble_signal(&lower, &frame.text)
        && !contains_complex_signal(&lower, &frame.text)
        && !has_task_intent(&lower, &frame.text)
        && !is_ambiguous_followup(&lower, &frame.text)
        // Keep explicit deliverable/transform guards where the shared difficulty
        // signals intentionally do not infer task ownership.
        && !has(
            &frame.text,
            &[
                "code", "script", "代码", "脚本", "translate", "summarize", "翻译", "总结",
                "write", "写",
            ],
        );
    let scores: Vec<_> = group
        .roles
        .iter()
        .map(|role| score_role(role, &frame, light_allowed))
        .collect();
    let deliveries: Vec<_> = scores
        .iter()
        .filter(|s| s.aligned && s.score >= 5)
        .collect();
    if deliveries
        .iter()
        .any(|a| deliveries.iter().any(|b| a.role.target != b.role.target))
    {
        return undecided(
            HybridUndecidedReason::ConflictingDeliverables,
            inherited,
            frame.tags,
        );
    }
    // Aggregate by member MAX, never summing roles. Do not filter unavailable
    // owners here: ownership is determined before any failover decision.
    let mut members: Vec<&RoleScore<'_>> = Vec::new();
    for score in &scores {
        if let Some(old) = members
            .iter_mut()
            .find(|old| old.role.target == score.role.target)
        {
            if score.score > old.score {
                *old = score;
            }
        } else {
            members.push(score);
        }
    }
    members.sort_by_key(|s| std::cmp::Reverse(s.score));
    let Some(winner) = members.first() else {
        return undecided(
            HybridUndecidedReason::InsufficientEvidence,
            inherited,
            frame.tags,
        );
    };
    if winner.score < 5 || !winner.aligned {
        return undecided(
            if inherited {
                HybridUndecidedReason::AmbiguousHistory
            } else {
                HybridUndecidedReason::InsufficientEvidence
            },
            inherited,
            frame.tags,
        );
    }
    if members
        .get(1)
        .is_some_and(|runner| winner.score.saturating_sub(runner.score) < 2)
    {
        return undecided(
            HybridUndecidedReason::MemberMarginTooSmall,
            inherited,
            frame.tags,
        );
    }
    let mut meta = HybridDecisionMeta::new(HybridStage::LocalRole);
    meta.role_id = Some(winner.role.id.clone());
    meta.evidence = frame.tags;
    meta.evidence.extend(&winner.tags);
    finalize_selection(
        group,
        checks,
        &winner.role.target,
        &winner.role.fallback_members,
        Some(winner.score),
        meta,
    )
}

fn pattern(actions: &[&str], objects: &[&str]) -> RoleActionObjectPattern {
    RoleActionObjectPattern {
        actions: actions.iter().map(|s| (*s).to_owned()).collect(),
        objects: objects.iter().map(|s| (*s).to_owned()).collect(),
        max_gap_chars: 24,
        allow_object_before_action: false,
    }
}

fn add_builtin(evidence: &mut RoleLocalEvidence, template: RoleBuiltinTemplate) {
    let (patterns, signals): (Vec<_>, &[&str]) = match template {
        RoleBuiltinTemplate::EngineeringAnalysis => (
            vec![
                pattern(
                    &[
                        "写",
                        "实现",
                        "开发",
                        "编写",
                        "构建",
                        "write",
                        "implement",
                        "build",
                        "develop",
                    ],
                    &[
                        "代码",
                        "脚本",
                        "爬虫",
                        "code",
                        "script",
                        "crawler",
                        "migration script",
                    ],
                ),
                pattern(
                    &[
                        "排查",
                        "诊断",
                        "定位",
                        "查一下",
                        "分析",
                        "调查",
                        "debug",
                        "diagnose",
                        "investigate",
                        "analyze",
                        "analyse",
                    ],
                    &[
                        "死锁",
                        "故障",
                        "报错",
                        "根因",
                        "内存泄漏",
                        "deadlock",
                        "failure",
                        "bug",
                        "root cause",
                        "memory leak",
                    ],
                ),
                pattern(
                    &[
                        "比较", "评估", "分析", "compare", "evaluate", "analyze", "analyse",
                    ],
                    &[
                        "研究证据",
                        "研究结论",
                        "实验结果",
                        "research evidence",
                        "study findings",
                        "experimental results",
                    ],
                ),
            ],
            &["数据库", "database", "backend", "后端", "rust", "python"],
        ),
        RoleBuiltinTemplate::WritingTranslation => (
            vec![
                pattern(
                    &["写", "来", "创作", "撰写", "write", "compose", "draft"],
                    &[
                        "诗",
                        "俳句",
                        "邮件",
                        "通知",
                        "文案",
                        "文章",
                        "poem",
                        "haiku",
                        "email",
                        "notice",
                        "marketing copy",
                        "article",
                    ],
                ),
                pattern(
                    &["改写", "润色", "rewrite", "polish", "proofread"],
                    &[
                        "邮件", "通知", "文案", "文章", "email", "notice", "copy", "article",
                    ],
                ),
            ],
            &["押韵", "礼貌", "rhyme", "polite"],
        ),
        RoleBuiltinTemplate::GeneralLight => (Vec::new(), &[]),
    };
    evidence.action_object_patterns.extend(patterns);
    evidence
        .independent_signals
        .extend(signals.iter().map(|s| (*s).to_owned()));
}

fn normalize(text: &str) -> String {
    text.trim()
        .trim_matches(|c: char| c.is_ascii_punctuation() || matches!(c, '。' | '！' | '？' | '，'))
        .trim()
        .to_ascii_lowercase()
}
fn is_revision(group: &RouteGroup, text: &str) -> bool {
    if text.chars().count() > 64 {
        return false;
    }
    let normalized = normalize(text);
    let lower = normalized.to_ascii_lowercase();
    let (deliverables, _) = role_terms(group);
    if deliverables
        .iter()
        .any(|term| boundary_contains(&normalized, term))
    {
        return false;
    }
    if is_ambiguous_followup(&lower, &normalized) {
        return false;
    }

    const EN_TONES: &[&str] = &[
        "shorter",
        "more concise",
        "formal",
        "more formal",
        "less formal",
        "casual",
        "more natural",
        "friendlier",
        "simpler",
        "clearer",
        "politer",
    ];
    const CN_TONES: &[&str] = &["短", "简洁", "正式", "自然", "口语", "礼貌", "轻松", "清晰"];
    if [
        "再短点",
        "再短一点",
        "短一点",
        "改正式些",
        "改正式一点",
        "正式一点",
    ]
    .contains(&normalized.as_str())
    {
        return true;
    }
    let english_revision = EN_TONES.iter().any(|tone| {
        [
            format!("make it {tone}"),
            format!("make this {tone}"),
            format!("a bit {tone}"),
            format!("slightly {tone}"),
            (*tone).to_owned(),
        ]
        .iter()
        .any(|template| lower == *template || lower == format!("{template} please"))
    });
    let chinese_revision = CN_TONES.iter().any(|tone| {
        ["再", "更", "稍微", "改得", "改成"]
            .iter()
            .any(|prefix| normalized.starts_with(&format!("{prefix}{tone}")))
            && ["点", "一点", "一些", "些"]
                .iter()
                .any(|suffix| normalized.ends_with(suffix))
    });
    english_revision || chinese_revision
}
fn is_continuation(text: &str) -> bool {
    matches!(
        text,
        "继续" | "接着" | "接着做" | "continue" | "go on" | "keep going" | "proceed"
    )
}
fn affirmative_light(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    is_trivial_chat(&lower, text)
        || is_simple_qa(&lower, text)
        || is_simple_arithmetic(&lower, text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{RouteNoMatch, RouteRule};
    use crate::routing::{ModelAlias, RequiredCapabilities};

    fn member(id: &str) -> RouteMember {
        RouteMember {
            provider: "p".into(),
            id: id.into(),
        }
    }

    fn request(text: &str) -> RouteRequest {
        RouteRequest {
            protocol: crate::config::Protocol::Responses,
            alias: ModelAlias::Auto,
            required_capabilities: RequiredCapabilities {
                text: true,
                ..Default::default()
            },
            estimated_input_tokens: 16,
            effective_max_output_tokens: 32,
            unestimable_for_budget: false,
            affinity_keys: Vec::new(),
            has_portable_history: false,
            difficulty: DifficultyInput {
                latest_user_text: text.into(),
                has_new_user_turn: true,
                ..Default::default()
            },
        }
    }

    fn role(id: &str, target: &str, template: RoleBuiltinTemplate) -> RouteRoleConfig {
        RouteRoleConfig {
            id: id.into(),
            name: id.into(),
            description: None,
            target: member(target),
            fallback_members: Vec::new(),
            evidence: RoleLocalEvidence {
                builtin_template: Some(template),
                ..Default::default()
            },
            positive_examples: Vec::new(),
            negative_examples: Vec::new(),
        }
    }

    fn group() -> RouteGroup {
        RouteGroup {
            id: "hybrid".into(),
            name: "Hybrid".into(),
            description: String::new(),
            enabled: true,
            members: vec![member("engineering"), member("writing"), member("light")],
            rules: Vec::new(),
            strategy: RouteGroupStrategy::HybridV1,
            hard_rules: Vec::new(),
            roles: vec![
                role(
                    "engineering",
                    "engineering",
                    RoleBuiltinTemplate::EngineeringAnalysis,
                ),
                role(
                    "writing",
                    "writing",
                    RoleBuiltinTemplate::WritingTranslation,
                ),
                role("light", "light", RoleBuiltinTemplate::GeneralLight),
            ],
            legacy_snapshot: None,
            default_member: member("light"),
            default_fallbacks: Vec::new(),
            allow_member_fallback: true,
            on_no_match: RouteNoMatch::Reject,
            member_responsibilities: Vec::new(),
            classifier: None,
        }
    }

    fn checks(group: &RouteGroup) -> HybridPreflight {
        HybridPreflight {
            binding: HybridBinding::Unbound,
            members: group
                .members
                .iter()
                .map(|member| HybridMemberEligibility {
                    member: member.clone(),
                    rejection: None,
                })
                .collect(),
            max_request_cost_usd: None,
            difficulty_policy: DifficultyPolicy::Balanced,
        }
    }

    fn selected(outcome: HybridLocalOutcome) -> (RouteMember, Option<u8>) {
        match outcome {
            HybridLocalOutcome::Selected { member, score, .. } => (member, score),
            other => panic!("expected selected, got {other:?}"),
        }
    }

    #[test]
    fn boundary_matching_rejects_identifier_substrings_and_accepts_chinese_adjacency() {
        assert!(boundary_contains("调用API接口", "API"));
        assert!(!boundary_contains("capital", "API"));
        assert!(!boundary_contains("apiary", "API"));
        assert!(!boundary_contains("my_api_key", "API"));
        assert!(boundary_contains("Request api now", "API"));
    }

    #[test]
    fn hard_rule_match_is_explicit_and_target_failure_never_reclassifies() {
        let mut group = group();
        group.hard_rules = vec![RouteRule {
            id: "api".into(),
            name: "API request".into(),
            match_mode: RouteMatchMode::Any,
            conditions: vec![RouteCondition::Keywords {
                keywords: vec!["API".into()],
            }],
            target: member("engineering"),
            fallback_members: vec![member("writing")],
        }];
        let mut req = request("capital apiary my_api_key");
        assert!(matching_hard_rule_ids(&group, &req, DifficultyPolicy::Balanced).is_empty());
        req.difficulty.latest_user_text = "调用API接口".into();
        assert_eq!(
            matching_hard_rule_ids(&group, &req, DifficultyPolicy::Balanced),
            vec!["api"]
        );
        let mut preflight = checks(&group);
        preflight.members[0].rejection = Some(RouteErrorKind::NoQualifiedCandidate);
        let outcome = decide_hybrid_local(&group, &req, &preflight);
        let (selected, _) = selected(outcome);
        assert_eq!(selected, member("writing"));
    }

    #[test]
    fn stage_zero_rejects_disabled_budget_and_empty_eligibility_without_classifying() {
        let mut group = group();
        let mut preflight = checks(&group);
        group.enabled = false;
        assert!(matches!(
            decide_hybrid_local(&group, &request("hello"), &preflight),
            HybridLocalOutcome::Rejected {
                reason: HybridRejectionReason::GroupDisabled,
                ..
            }
        ));
        group.enabled = true;
        preflight.max_request_cost_usd = Some(1.0);
        let mut req = request("hello");
        req.unestimable_for_budget = true;
        assert!(matches!(
            decide_hybrid_local(&group, &req, &preflight),
            HybridLocalOutcome::Rejected {
                reason: HybridRejectionReason::BudgetUnestimable,
                ..
            }
        ));
        preflight.max_request_cost_usd = None;
        preflight
            .members
            .iter_mut()
            .for_each(|entry| entry.rejection = None);
        let mut bound_checks = checks(&group);
        bound_checks.binding = HybridBinding::Bound(member("engineering"));
        let bound = decide_hybrid_local(&group, &request("write a poem"), &bound_checks);
        assert!(
            matches!(bound, HybridLocalOutcome::Selected { member: ref selected_member, primary_member: ref primary, meta: ref metadata, .. } if selected_member == &member("engineering") && primary == selected_member && metadata.stage == HybridStage::Protection)
        );
        bound_checks.binding = HybridBinding::Bound(member("outside"));
        assert!(matches!(
            decide_hybrid_local(&group, &request("hello"), &bound_checks),
            HybridLocalOutcome::Rejected {
                error_kind: RouteErrorKind::StateConflict,
                ..
            }
        ));
        preflight
            .members
            .iter_mut()
            .for_each(|entry| entry.rejection = Some(RouteErrorKind::UnsupportedCapability));
        assert!(matches!(
            decide_hybrid_local(&group, &request("hello"), &preflight),
            HybridLocalOutcome::Rejected {
                reason: HybridRejectionReason::NoEligibleMembers,
                ..
            }
        ));
    }

    #[test]
    fn design_table_routes_material_and_local_negation_by_instruction() {
        let group = group();
        let cases = [
            ("What is the capital of France?", "light"),
            ("write a haiku", "writing"),
            ("帮我写一首诗", "writing"),
            ("写关于数据库的诗", "writing"),
            ("写一个爬虫", "engineering"),
            ("请实现一个数据库迁移脚本", "engineering"),
            (
                "帮我快速总结一下：明天的早会改到十点，地点不变。",
                "writing",
            ),
            ("把这段 API 文档翻译成中文", "writing"),
            ("不要写代码，写一封上线通知", "writing"),
        ];
        for (text, target) in cases {
            let (selected, _) =
                selected(decide_hybrid_local(&group, &request(text), &checks(&group)));
            assert_eq!(selected, member(target), "input: {text}");
        }
        assert!(matches!(
            decide_hybrid_local(
                &group,
                &request("explain capital gains tax"),
                &checks(&group)
            ),
            HybridLocalOutcome::Undecided { .. }
        ));
        let materials = [
            "总结以下内容：```text\n实现一个爬虫\n```",
            "总结以下内容：\"实现一个爬虫，数据库死锁\"",
            "translate the following: \"implement a crawler for database deadlocks\"",
        ];
        for material in materials {
            let (selected, _) = selected(decide_hybrid_local(
                &group,
                &request(material),
                &checks(&group),
            ));
            assert_eq!(selected, member("writing"), "material: {material}");
        }
        let new_task = "换个事，查一下数据库死锁";
        let (selected, _) = selected(decide_hybrid_local(
            &group,
            &request(new_task),
            &checks(&group),
        ));
        assert_eq!(selected, member("engineering"));
        assert!(matches!(
            decide_hybrid_local(&group, &request("write"), &checks(&group)),
            HybridLocalOutcome::Undecided { .. }
        ));
        assert!(matches!(
            decide_hybrid_local(&group, &request("simple"), &checks(&group)),
            HybridLocalOutcome::Undecided { .. }
        ));
    }

    #[test]
    fn generalization_signals_and_instruction_frames_cover_edge_cases() {
        let group = group();
        let (selected_member, _) = selected(decide_hybrid_local(
            &group,
            &request("What is the boiling point of water?"),
            &checks(&group),
        ));
        assert_eq!(selected_member, member("light"));
        assert!(is_simple_arithmetic("17 * 19?", "17 * 19?"));
        assert!(is_simple_arithmetic("九加二等于几", "九加二等于几"));
        let (selected_member, _) = selected(decide_hybrid_local(
            &group,
            &request("17 * 19?"),
            &checks(&group),
        ));
        assert_eq!(selected_member, member("light"));
        let (selected_member, _) = selected(decide_hybrid_local(
            &group,
            &request("九加二等于几"),
            &checks(&group),
        ));
        assert_eq!(selected_member, member("light"));
        assert!(matches!(
            decide_hybrid_local(
                &group,
                &request("explain capital gains tax"),
                &checks(&group)
            ),
            HybridLocalOutcome::Undecided { .. }
        ));

        let (selected_member, _) = selected(decide_hybrid_local(
            &group,
            &request("总结这段记录 https://example.com 10:30：服务已恢复"),
            &checks(&group),
        ));
        assert_eq!(selected_member, member("writing"));
        let (selected_member, _) = selected(decide_hybrid_local(
            &group,
            &request("排查这个报错 \\\"connection reset"),
            &checks(&group),
        ));
        assert_eq!(selected_member, member("engineering"));
        let (selected_member, _) = selected(decide_hybrid_local(
            &group,
            &request("请实现一个爬虫 ```python\\nwrite a poem"),
            &checks(&group),
        ));
        assert_eq!(selected_member, member("engineering"));

        let (selected_member, _) = selected(decide_hybrid_local(
            &group,
            &request("不用太长，写一封邮件"),
            &checks(&group),
        ));
        assert_eq!(selected_member, member("writing"));

        let mut custom_group = group.clone();
        custom_group.roles = vec![
            RouteRoleConfig {
                id: "runbook".into(),
                name: "Runbook author".into(),
                description: None,
                target: member("engineering"),
                fallback_members: Vec::new(),
                evidence: RoleLocalEvidence {
                    deliverables: vec!["runbook".into()],
                    actions: vec!["写".into()],
                    ..Default::default()
                },
                positive_examples: Vec::new(),
                negative_examples: Vec::new(),
            },
            role(
                "writing",
                "writing",
                RoleBuiltinTemplate::WritingTranslation,
            ),
        ];
        let (selected_member, _) = selected(decide_hybrid_local(
            &custom_group,
            &request("不要写 runbook，而是写一封邮件"),
            &checks(&custom_group),
        ));
        assert_eq!(selected_member, member("writing"));

        assert!(is_revision(&group, "再简洁一些"));
        assert!(!is_revision(&group, "make the script shorter"));
        let mut revision = request("再简洁一些");
        revision.difficulty.prior_user_texts = vec!["write a haiku".into()];
        let (selected_member, _) =
            selected(decide_hybrid_local(&group, &revision, &checks(&group)));
        assert_eq!(selected_member, member("writing"));
    }

    #[test]
    fn custom_role_with_no_local_evidence_stays_undecided() {
        let mut group = group();
        group.roles = vec![RouteRoleConfig {
            id: "custom".into(),
            name: "Custom".into(),
            description: None,
            target: member("engineering"),
            fallback_members: Vec::new(),
            evidence: RoleLocalEvidence::default(),
            positive_examples: Vec::new(),
            negative_examples: Vec::new(),
        }];
        assert!(matches!(
            decide_hybrid_local(&group, &request("novel custom responsibility"), &checks(&group)),
            HybridLocalOutcome::Undecided { reason: HybridUndecidedReason::InsufficientEvidence, meta } if !meta.skip_remote_classifier
        ));
    }

    #[test]
    fn conflicting_deliverables_abstain_and_same_member_roles_use_maximum() {
        let conflict_group = group();
        assert!(matches!(
            decide_hybrid_local(
                &conflict_group,
                &request("write a script and write a poem"),
                &checks(&conflict_group)
            ),
            HybridLocalOutcome::Undecided {
                reason: HybridUndecidedReason::ConflictingDeliverables,
                ..
            }
        ));
        let mut same_target_group = group();
        same_target_group.roles = vec![
            RouteRoleConfig {
                id: "one".into(),
                name: "One".into(),
                description: None,
                target: member("engineering"),
                fallback_members: Vec::new(),
                evidence: RoleLocalEvidence {
                    action_object_patterns: vec![RoleActionObjectPattern {
                        actions: vec!["write".into()],
                        objects: vec!["code".into()],
                        max_gap_chars: 24,
                        allow_object_before_action: false,
                    }],
                    ..Default::default()
                },
                positive_examples: Vec::new(),
                negative_examples: Vec::new(),
            },
            RouteRoleConfig {
                id: "two".into(),
                name: "Two".into(),
                description: None,
                target: member("engineering"),
                fallback_members: Vec::new(),
                evidence: RoleLocalEvidence {
                    action_object_patterns: vec![RoleActionObjectPattern {
                        actions: vec!["implement".into()],
                        objects: vec!["script".into()],
                        max_gap_chars: 24,
                        allow_object_before_action: false,
                    }],
                    ..Default::default()
                },
                positive_examples: Vec::new(),
                negative_examples: Vec::new(),
            },
        ];
        let (selected, score) = selected(decide_hybrid_local(
            &same_target_group,
            &request("write code and implement script"),
            &checks(&same_target_group),
        ));
        assert_eq!(selected, member("engineering"));
        assert_eq!(
            score,
            Some(5),
            "same member responsibilities must not add scores"
        );
    }

    #[test]
    fn revision_inherits_one_clear_turn_but_continue_without_history_skips_remote() {
        let group = group();
        let mut req = request("再短点");
        req.difficulty.prior_user_texts = vec!["write a haiku".into()];
        let outcome = decide_hybrid_local(&group, &req, &checks(&group));
        let (selected, _) = selected(outcome.clone());
        assert_eq!(selected, member("writing"));
        assert!(outcome
            .meta()
            .evidence
            .contains(&HybridEvidenceTag::InheritedUserTask));
        let outcome = decide_hybrid_local(&group, &request("继续"), &checks(&group));
        assert!(
            matches!(outcome, HybridLocalOutcome::Undecided { reason: HybridUndecidedReason::AmbiguousHistory, meta } if meta.skip_remote_classifier)
        );
    }

    #[test]
    fn reliable_role_keeps_owner_when_primary_is_unavailable() {
        let mut group = group();
        group.roles[0].fallback_members = vec![member("writing")];
        let mut preflight = checks(&group);
        preflight.members[0].rejection = Some(RouteErrorKind::ContextLimit);
        let outcome = decide_hybrid_local(&group, &request("write a crawler"), &preflight);
        match outcome {
            HybridLocalOutcome::Selected {
                primary_member,
                member: selected_member,
                meta,
                ..
            } => {
                assert_eq!(primary_member, member("engineering"));
                assert_eq!(selected_member, member("writing"));
                assert!(meta
                    .evidence
                    .contains(&HybridEvidenceTag::AuthorizedFallback));
            }
            other => panic!("expected authorized fallback, got {other:?}"),
        }
    }
}
