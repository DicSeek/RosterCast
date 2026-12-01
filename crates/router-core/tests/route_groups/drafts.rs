use super::*;
use router_core::config::RoleBuiltinTemplate;
use router_core::routing::drafts::{check_route_group_examples, ExampleExpectation};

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

fn candidate(base: &RouteGroup) -> RouteGroup {
    let mut group = base.clone();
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
