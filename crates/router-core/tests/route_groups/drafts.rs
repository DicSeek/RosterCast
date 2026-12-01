use super::*;
use router_core::affinity::AffinityLookup;
use router_core::config::{
    ClassifierFallback, ClassifierMode, MemberResponsibility, RoleBuiltinTemplate,
    RouteClassifierConfig,
};
use router_core::routing::drafts::{
    build_hybrid_migration_draft, check_route_group_examples, replay_route_group_comparison,
    rollback_group_to_legacy, ExampleExpectation, ReplayChange,
};

fn classifier(enabled: bool) -> RouteClassifierConfig {
    RouteClassifierConfig {
        enabled,
        model: member("third"),
        mode: ClassifierMode::BeforeRules,
        timeout_ms: 3000,
        max_input_chars: 2000,
        on_error: ClassifierFallback::FallbackToRulesOrDefault,
        include_member_responsibilities: true,
    }
}

fn role(id: &str, target: &str, template: RoleBuiltinTemplate) -> RouteRoleConfig {
    RouteRoleConfig {
        id: id.into(),
        name: id.into(),
        description: Some("PRIVATE_ROLE_DESCRIPTION".into()),
        target: member(target),
        fallback_members: vec![],
        evidence: RoleLocalEvidence {
            builtin_template: Some(template),
            ..Default::default()
        },
        positive_examples: vec![],
        negative_examples: vec![],
    }
}

fn candidate(legacy: &RouteGroup) -> RouteGroup {
    let mut group = legacy.clone();
    group.strategy = RouteGroupStrategy::HybridV1;
    group.rules.clear();
    group.hard_rules.clear();
    group.roles = vec![
        role(
            "engineering",
            "large",
            RoleBuiltinTemplate::EngineeringAnalysis,
        ),
        role("writing", "small", RoleBuiltinTemplate::WritingTranslation),
    ];
    group
}

#[test]
fn migration_is_independent_conservative_and_discloses_disabled_before_rules() {
    let mut cfg = config();
    let group = &mut cfg.route_groups[0];
    group.rules = vec![
        rule(
            "database",
            vec![keywords(&["数据库", "写", "分析", "快速"])],
            "large",
        ),
        rule("image", vec![RouteCondition::HasImages], "third"),
        rule(
            "mixed",
            vec![RouteCondition::HasImages, keywords(&["报告"])],
            "large",
        ),
        rule(
            "difficulty",
            vec![RouteCondition::Difficulty {
                difficulty: RouteDifficulty::Simple,
            }],
            "small",
        ),
    ];
    group.rules[2].match_mode = RouteMatchMode::All;
    group.classifier = Some(classifier(false));
    group.member_responsibilities = vec![MemberResponsibility {
        member: member("small"),
        responsibility: "PRIVATE_LEGACY_RESPONSIBILITY".into(),
    }];
    let before = cfg.clone();
    let legacy = &cfg.route_groups[0];
    let draft = build_hybrid_migration_draft(&cfg, legacy);
    assert!(draft.error.is_none(), "{:?}", draft.error);
    assert!(draft
        .diff_notices
        .iter()
        .any(|s| s.contains("before_rules → after_rules")));
    let migrated = draft.candidate_group.unwrap();
    assert_eq!(cfg, before);
    assert_eq!(migrated.id, legacy.id);
    assert_eq!(migrated.strategy, RouteGroupStrategy::HybridV1);
    assert!(migrated.rules.is_empty());
    assert_eq!(migrated.hard_rules, [legacy.rules[1].clone()]);
    assert_eq!(migrated.roles.len(), 4);
    assert!(migrated
        .roles
        .iter()
        .all(|r| r.evidence == RoleLocalEvidence::default()));
    assert!(migrated
        .roles
        .iter()
        .any(|r| r.description.as_deref() == Some("PRIVATE_LEGACY_RESPONSIBILITY")));
    let c = migrated.classifier.as_ref().unwrap();
    assert!(!c.enabled);
    assert_eq!(c.mode, ClassifierMode::AfterRules);
    assert!(!draft.warnings.is_empty());
    assert_eq!(rollback_group_to_legacy(&migrated).unwrap(), *legacy);
}

#[test]
fn full_snapshot_roundtrip_restores_every_field_even_after_candidate_edits() {
    let cfg = config();
    let original = cfg.route_groups[0].clone();
    let mut group = build_hybrid_migration_draft(&cfg, &original)
        .candidate_group
        .unwrap();
    group.id = "changed".into();
    group.name = "New name".into();
    group.description = "New prose".into();
    group.enabled = false;
    group.members.reverse();
    group.default_member = member("large");
    group.default_fallbacks = vec![member("third")];
    group.allow_member_fallback = true;
    group.on_no_match = RouteNoMatch::Reject;
    group.classifier = Some(classifier(true));
    let mut roundtrip_cfg = cfg.clone();
    roundtrip_cfg.route_groups = vec![group];
    let text = roundtrip_cfg.to_toml_string().unwrap();
    let restored = Config::from_toml_str(&text).unwrap();
    assert_eq!(restored, roundtrip_cfg);
    assert_eq!(
        rollback_group_to_legacy(&restored.route_groups[0]).unwrap(),
        original
    );
}

#[test]
fn rollback_rejects_missing_partial_or_nonlegacy_snapshot_without_mutating_group() {
    let cfg = config();
    let original = cfg.route_groups[0].clone();
    assert!(rollback_group_to_legacy(&original)
        .unwrap_err()
        .contains("无法无损回退"));
    let mut group = candidate(&original);
    let mut snapshot = LegacyRouteGroupSnapshot::from(&original);
    snapshot.original_group = None;
    group.legacy_snapshot = Some(Box::new(snapshot));
    let before = group.clone();
    assert!(rollback_group_to_legacy(&group)
        .unwrap_err()
        .contains("无法无损回退"));
    assert_eq!(group, before);
    group.legacy_snapshot = Some(Box::new(LegacyRouteGroupSnapshot::from(&candidate(
        &original,
    ))));
    assert!(rollback_group_to_legacy(&group)
        .unwrap_err()
        .contains("不是 legacy"));
}

#[test]
fn offline_replay_corrects_deliverable_boundary_without_changing_config_or_bindings() {
    // A listening socket with no server records any accidental attempt. These
    // synchronous APIs require no async runtime, secrets or upstream client.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut cfg = config();
    for provider in &mut cfg.providers {
        provider.base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        provider.allow_insecure_loopback = true;
    }
    cfg.route_groups[0].rules = vec![rule("database", vec![keywords(&["数据库"])], "large")];
    cfg.route_groups[0].classifier = Some(classifier(true));
    let legacy = cfg.route_groups[0].clone();
    let new = candidate(&legacy);
    let before = cfg.clone();
    let store = affinity();
    let key = AffinityKey::ResponseId("existing-response".into());
    let target = AffinityTarget {
        protocol: Protocol::Responses,
        provider: "p".into(),
        model_id: "third".into(),
        tier: Tier::Flash,
    };
    store.record(key.clone(), target.clone());
    let cases = [
        "写数据库迁移脚本",
        "写关于数据库的诗",
        "PRIVATE_UNDECIDED_INPUT",
    ]
    .map(|text| PreviewRouteInput {
        user_text: text.into(),
        ..Default::default()
    });
    let comparison = replay_route_group_comparison(&cfg, &store, &legacy, &new, &cases);
    assert_eq!(comparison.len(), 3);
    assert_eq!(
        comparison[0].candidate.selected_model.as_deref(),
        Some("large")
    );
    assert_eq!(
        comparison[1].legacy.selected_model.as_deref(),
        Some("large")
    );
    assert_eq!(
        comparison[1].candidate.selected_model.as_deref(),
        Some("small")
    );
    assert!(comparison[1]
        .changes
        .contains(&ReplayChange::SelectedMember));
    let pending = &comparison[2].candidate;
    assert_eq!(pending.pending_remote_classifier, Some(true));
    assert_eq!(pending.classifier_invoked, Some(false));
    assert!(pending.local_undecided_reason.is_some());
    assert!(pending.selected_model.is_none());
    assert_eq!(cfg, before);
    assert!(matches!(store.lookup(&key), AffinityLookup::Found(found) if found == target));
    let json = serde_json::to_string(&comparison).unwrap();
    assert!(!json.contains("PRIVATE_UNDECIDED_INPUT"));
    assert!(!json.contains("PRIVATE_ROLE_DESCRIPTION"));
    assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    assert_eq!(
        rollback_group_to_legacy(
            &build_hybrid_migration_draft(&cfg, &legacy)
                .candidate_group
                .unwrap()
        )
        .unwrap(),
        legacy
    );
    assert!(matches!(store.lookup(&key), AffinityLookup::Found(found) if found == target));
}

#[test]
fn replay_distinguishes_classifier_budget_skips_and_local_abstention() {
    for (missing, expected) in [
        (true, "classifier_skipped_budget_unestimable"),
        (false, "classifier_skipped_budget_exceeded"),
    ] {
        let mut cfg = config();
        cfg.routing.max_request_cost_usd = Some(0.001);
        cfg.models[2].input_price_per_million_usd = Some(0.0);
        cfg.models[2].output_price_per_million_usd = if missing { None } else { Some(100.0) };
        let legacy = cfg.route_groups[0].clone();
        let mut new = candidate(&legacy);
        new.classifier = Some(classifier(true));
        let cases = [PreviewRouteInput {
            user_text: "无法判定的定制任务".into(),
            ..Default::default()
        }];
        let replay = replay_route_group_comparison(&cfg, &affinity(), &legacy, &new, &cases);
        let preview = &replay[0].candidate;
        assert!(preview.ok, "{preview:?}");
        assert_eq!(preview.selected_model.as_deref(), Some("small"));
        assert_eq!(preview.pending_remote_classifier, Some(false));
        assert_eq!(preview.classifier_invoked, Some(false));
        assert_eq!(preview.classifier_skip_reason.as_deref(), Some(expected));
        assert!(preview.local_undecided_reason.is_some());
    }
}

#[test]
fn role_examples_are_regressions_not_training_and_default_cannot_pass_positive() {
    let cfg = config();
    let mut group = candidate(&cfg.route_groups[0]);
    group.roles[0].positive_examples = vec!["写数据库迁移脚本".into(), "写关于数据库的诗".into()];
    group.roles[0].negative_examples = vec!["写关于数据库的诗".into(), "写数据库迁移脚本".into()];
    let before = group.clone();
    let checks = check_route_group_examples(&cfg, &affinity(), &group);
    assert_eq!(checks.len(), 4);
    assert_eq!(
        checks.iter().map(|r| r.passed).collect::<Vec<_>>(),
        [Some(true), Some(false), Some(true), Some(false)]
    );
    assert_eq!(checks[0].expectation, ExampleExpectation::Positive);
    assert_eq!(checks[2].expectation, ExampleExpectation::Negative);
    assert_eq!(group, before);
    group.roles.truncate(1);
    group.roles[0].evidence = RoleLocalEvidence::default();
    group.default_member = member("large");
    let checks = check_route_group_examples(&cfg, &affinity(), &group);
    assert_eq!(checks[0].preview.selected_model.as_deref(), Some("large"));
    assert_eq!(
        checks[0].passed, None,
        "default selection must not masquerade as role recognition"
    );
}
