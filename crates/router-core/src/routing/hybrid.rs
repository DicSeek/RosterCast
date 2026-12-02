//! Pure hybrid_v1 stages 0–2. No classifier, filesystem, clock, affinity store,
//! default selection or dispatch lives here. Callers supply a request-scoped,
//! already-checked eligibility/binding snapshot. Runtime/preview are NOT wired
//! to this module yet; eventual dispatch must still use the existing selector's
//! protocol, cross-provider, retry and binding restrictions.

use std::ops::Range;

use crate::config::{
    DifficultyPolicy, RoleActionObjectPattern, RoleBuiltinTemplate, RoleLocalEvidence,
    RouteCondition, RouteDifficulty, RouteGroup, RouteMatchMode, RouteMember, RouteRoleConfig,
    RouteRule, Tier,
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
        let classifier_has_history = group
            .classifier
            .as_ref()
            .is_some_and(|c| c.enabled && c.recent_history_turns > 0);
        let has_substantive_prior = req.difficulty.prior_user_texts.iter().rev().any(|text| {
            let norm = normalize(text);
            !norm.is_empty() && !is_continuation(&norm)
        });
        let skip_remote = !(classifier_has_history && has_substantive_prior);
        return undecided(
            HybridUndecidedReason::AmbiguousHistory,
            skip_remote,
            Vec::new(),
        );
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

mod frame;
pub use frame::boundary_contains;
use frame::{
    any_spans, clause_break, has, instruction_frame, overlaps, role_terms, spans, InstructionFrame,
};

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
    use crate::routing::lexicon::{
        ENGINEERING_ROLE_PATTERNS, ENGINEERING_ROLE_SIGNALS, WRITING_ROLE_PATTERNS,
        WRITING_ROLE_SIGNALS,
    };
    let (raw_patterns, signals): (&[crate::routing::lexicon::BuiltinRolePattern], &[&str]) =
        match template {
            RoleBuiltinTemplate::EngineeringAnalysis => {
                (ENGINEERING_ROLE_PATTERNS, ENGINEERING_ROLE_SIGNALS)
            }
            RoleBuiltinTemplate::WritingTranslation => {
                (WRITING_ROLE_PATTERNS, WRITING_ROLE_SIGNALS)
            }
            RoleBuiltinTemplate::GeneralLight => (&[], &[]),
        };
    evidence
        .action_object_patterns
        .extend(raw_patterns.iter().map(|p| pattern(p.actions, p.objects)));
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
mod tests;
