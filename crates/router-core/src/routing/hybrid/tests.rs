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
        default_member: member("light"),
        default_fallbacks: Vec::new(),
        allow_member_fallback: true,
        on_no_match: RouteNoMatch::Reject,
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
        let (selected, _) = selected(decide_hybrid_local(&group, &request(text), &checks(&group)));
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
    let (selected_member, _) = selected(decide_hybrid_local(&group, &revision, &checks(&group)));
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

#[test]
fn chinese_compound_bie_words_do_not_trigger_false_negation_and_everyday_roles_route_accurately() {
    let group = group();
    let preflight = checks(&group);
    // Compound words containing "别" ("分别", "区别", "识别", "特别", "级别") must NOT
    // blank the rest of the clause as negation.
    for prompt in [
        "分别实现后端接口和单元测试",
        "分析这两个架构的区别并重构鉴权模块",
        "帮我识别一下日志里的内存泄漏原因",
        "特别需要优化一下这条 SQL 查询性能",
        "排查 P0 级别的性能瓶颈",
        "帮我写一个 Rust 异步 HTTP 接口",
    ] {
        let (member_selected, _) =
            selected(decide_hybrid_local(&group, &request(prompt), &preflight));
        assert_eq!(member_selected, member("engineering"), "{prompt}");
    }
    // Standalone "别" negation must still work as before.
    let (member_selected, _) = selected(decide_hybrid_local(
        &group,
        &request("别写代码，帮我润色邮件"),
        &preflight,
    ));
    assert_eq!(member_selected, member("writing"));

    // Everyday Chinese writing & greeting prompts route accurately.
    for prompt in [
        "帮我润色一下这段产品介绍",
        "起草一份本周工作周报",
        "帮我写一段发布说明",
    ] {
        let (member_selected, _) =
            selected(decide_hybrid_local(&group, &request(prompt), &preflight));
        assert_eq!(member_selected, member("writing"), "{prompt}");
    }
    for prompt in ["你好啊", "早上好", "辛苦了"] {
        let (member_selected, _) =
            selected(decide_hybrid_local(&group, &request(prompt), &preflight));
        assert_eq!(member_selected, member("light"), "{prompt}");
    }
}
