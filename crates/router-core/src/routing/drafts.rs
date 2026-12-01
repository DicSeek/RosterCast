//! Inert control-plane drafts and local-only regression checks. No IO, config
//! persistence, gateway reload, affinity writes or learning takes place here.
use serde::{Deserialize, Serialize};

use super::{
    selector::preview_route_decision, PreviewRouteInput, PreviewRouteResult, RuntimeModeOverride,
};
use crate::affinity::AffinityStore;
use crate::config::{
    ClassifierMode, Config, LegacyRouteGroupSnapshot, RoleLocalEvidence, RouteCondition,
    RouteGroup, RouteGroupStrategy, RouteMember, RouteRoleConfig,
};

#[derive(Clone, Serialize, Deserialize)]
pub struct MigrationDraftOutcome {
    /// Same logical group ID, independent value; never inserted into config.
    pub candidate_group: Option<RouteGroup>,
    pub diff_notices: Vec<String>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
}

fn config_for_group(config: &Config, group: &RouteGroup) -> Config {
    let mut isolated = config.clone();
    isolated.route_groups.retain(|g| g.id != group.id);
    isolated.route_groups.push(group.clone());
    isolated
}

pub fn build_hybrid_migration_draft(
    config: &Config,
    legacy_group: &RouteGroup,
) -> MigrationDraftOutcome {
    let mut result = MigrationDraftOutcome {
        candidate_group: None,
        diff_notices: Vec::new(),
        warnings: Vec::new(),
        error: None,
    };
    if legacy_group.strategy != RouteGroupStrategy::Legacy {
        result.error = Some("只能从 legacy 组生成迁移草案".into());
        return result;
    }
    if config_for_group(config, legacy_group)
        .validate_structure()
        .is_err()
    {
        result.error = Some("旧组未通过结构校验，请先修复配置（不回显规则正文）".into());
        return result;
    }
    let mut candidate = legacy_group.clone();
    candidate.strategy = RouteGroupStrategy::HybridV1;
    candidate.legacy_snapshot = Some(Box::new(LegacyRouteGroupSnapshot::from(legacy_group)));
    candidate.rules.clear();
    candidate.hard_rules.clear();
    candidate.roles.clear();
    result.diff_notices.extend([
        "strategy: legacy → hybrid_v1；这是独立候选草案，未保存、未启用".into(),
        "新顺序为资格/绑定保护 → 用户硬规则 → 本地职责 → 可选远程裁决 → on_no_match；难度不等于职责".into(),
        "旧规则的子串匹配不再执行；未识别不等于简单，使用原 on_no_match/default_member（或拒绝）".into(),
        "资格失败不会重新分类；可靠职责或硬规则的主成员不可用时，仅用显式授权备选，否则报错".into(),
        "远程裁决只接收最新用户文本白名单，可显式弃权；预算无法可靠估算或超限时跳过，失败按 on_error 处理且不重试".into(),
    ]);
    if let Some(classifier) = &mut candidate.classifier {
        if classifier.mode == ClassifierMode::BeforeRules {
            result.diff_notices.push("classifier.mode: before_rules → after_rules；分类器改为仅在本地硬规则与职责之后仍未决定时触发，原先的前置优先级不再保留（包括当前未启用的配置）".into());
        } else {
            result.diff_notices.push(
                "classifier.mode: after_rules 现在还要等待本地职责判断，只有未定时才可能外发"
                    .into(),
            );
        }
        classifier.mode = ClassifierMode::AfterRules;
    }
    // Only wholly structured constraints are unambiguous forced mappings. Never
    // split an OR/AND rule and silently widen it, nor promote a keyword/difficulty.
    for (index, rule) in legacy_group.rules.iter().enumerate() {
        if !rule.conditions.is_empty()
            && rule.conditions.iter().all(|condition| {
                matches!(
                    condition,
                    RouteCondition::HasImages
                        | RouteCondition::ToolError
                        | RouteCondition::StructuredOutput
                )
            })
        {
            candidate.hard_rules.push(rule.clone());
            result.diff_notices.push(format!("原规则第 {} 条：完整保留为硬规则；优先级为原结构化规则相对顺序，须确认与职责的覆盖关系", index + 1));
        } else {
            candidate.roles.push(RouteRoleConfig {
                id: format!("legacy-rule-{}", index + 1),
                name: rule.name.clone(),
                description: Some(
                    "原规则待审：原条件完整保留在 legacy_snapshot，未自动生成可执行本地特征".into(),
                ),
                target: rule.target.clone(),
                fallback_members: rule.fallback_members.clone(),
                evidence: RoleLocalEvidence::default(),
                positive_examples: Vec::new(),
                negative_examples: Vec::new(),
            });
            result.diff_notices.push(format!("原规则第 {} 条：转为职责待审草案，关键词/难度/长度未提升为硬规则，也未作为职责证据；本地可能未定", index + 1));
        }
    }
    for (index, role) in legacy_group.member_responsibilities.iter().enumerate() {
        candidate.roles.push(RouteRoleConfig {
            id: format!("legacy-responsibility-{}", index + 1),
            name: format!("原成员职责 {}", index + 1),
            description: Some(role.responsibility.clone()),
            target: role.member.clone(),
            fallback_members: Vec::new(),
            evidence: RoleLocalEvidence::default(),
            positive_examples: Vec::new(),
            negative_examples: Vec::new(),
        });
    }
    if candidate.roles.is_empty() && !legacy_group.description.trim().is_empty() {
        candidate.roles.push(RouteRoleConfig {
            id: "legacy-description-review".into(),
            name: "原组描述待分工".into(),
            description: Some(legacy_group.description.clone()),
            target: legacy_group.default_member.clone(),
            fallback_members: Vec::new(),
            evidence: RoleLocalEvidence::default(),
            positive_examples: Vec::new(),
            negative_examples: Vec::new(),
        });
    }
    if !candidate.roles.is_empty() {
        result.warnings.push("职责草案的本地特征与样例尚待用户确认，暂留空；不按模型名或描述猜模板。请确认成对边界：写数据库迁移脚本 / 写关于数据库的诗；缺证据依赖可选远程分类或未命中策略".into());
        result.diff_notices.push("原职责/组描述仅保留为说明与待审分工，不是运行时本地信号；不生成隐式关键词，不自动调整权重".into());
    }
    match config_for_group(config, &candidate).validate_structure() {
        Ok(warnings) => {
            result.warnings.extend(warnings);
            result.candidate_group = Some(candidate);
        }
        Err(_) => result.error = Some("迁移候选未通过结构校验，未生成可用草案".into()),
    }
    result
}

pub fn rollback_group_to_legacy(group: &RouteGroup) -> Result<RouteGroup, String> {
    let original = group
        .legacy_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.original_group.as_ref())
        .ok_or("缺少完整 legacy_snapshot，无法无损回退；请恢复原配置备份，未修改任何运行时绑定")?;
    if original.strategy != RouteGroupStrategy::Legacy {
        return Err("legacy_snapshot 不是 legacy 组，已拒绝回退".into());
    }
    Ok((**original).clone())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayChange {
    Outcome,
    SelectedMember,
    MatchedRule,
    DecisionLayer,
    RemoteClassifier,
    DecisionReason,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ReplayComparisonItem {
    pub case_index: usize,
    pub legacy: PreviewRouteResult,
    pub candidate: PreviewRouteResult,
    pub changed: bool,
    pub changes: Vec<ReplayChange>,
}

pub fn replay_route_group_comparison(
    config: &Config,
    affinity: &AffinityStore,
    legacy_group: &RouteGroup,
    candidate_group: &RouteGroup,
    cases: &[PreviewRouteInput],
) -> Vec<ReplayComparisonItem> {
    let old_config = config_for_group(config, legacy_group);
    let new_config = config_for_group(config, candidate_group);
    cases
        .iter()
        .enumerate()
        .map(|(case_index, input)| {
            let mut input = input.clone();
            input.requested_model = legacy_group.external_model();
            let legacy =
                preview_route_decision(&old_config, affinity, RuntimeModeOverride::Auto, &input);
            input.requested_model = candidate_group.external_model();
            let candidate =
                preview_route_decision(&new_config, affinity, RuntimeModeOverride::Auto, &input);
            let mut changes = Vec::new();
            if legacy.ok != candidate.ok {
                changes.push(ReplayChange::Outcome);
            }
            if (&legacy.selected_provider, &legacy.selected_model)
                != (&candidate.selected_provider, &candidate.selected_model)
            {
                changes.push(ReplayChange::SelectedMember);
            }
            if legacy.matched_rule != candidate.matched_rule {
                changes.push(ReplayChange::MatchedRule);
            }
            if legacy.decision_layer != candidate.decision_layer
                || legacy.matched_role != candidate.matched_role
            {
                changes.push(ReplayChange::DecisionLayer);
            }
            if legacy.pending_remote_classifier != candidate.pending_remote_classifier
                || legacy.classifier_skip_reason != candidate.classifier_skip_reason
            {
                changes.push(ReplayChange::RemoteClassifier);
            }
            if legacy.reason_code != candidate.reason_code
                || legacy.decision_reason != candidate.decision_reason
                || legacy.local_undecided_reason != candidate.local_undecided_reason
            {
                changes.push(ReplayChange::DecisionReason);
            }
            ReplayComparisonItem {
                case_index,
                legacy,
                candidate,
                changed: !changes.is_empty(),
                changes,
            }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExampleExpectation {
    Positive,
    Negative,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RouteExampleCheck {
    pub role_id: String,
    pub expectation: ExampleExpectation,
    pub example_index: usize,
    pub expected_member: RouteMember,
    /// None = unresolved/blocked, not a regression success.
    pub passed: Option<bool>,
    pub preview: PreviewRouteResult,
}

/// Supplied roles/examples are user-confirmed regression input, never training.
/// Empty input evidence cannot pass merely because default_member happens to fit.
pub fn check_route_group_examples(
    config: &Config,
    affinity: &AffinityStore,
    group: &RouteGroup,
) -> Vec<RouteExampleCheck> {
    let isolated = config_for_group(config, group);
    let mut results = Vec::new();
    for role in &group.roles {
        for (expectation, examples) in [
            (ExampleExpectation::Positive, &role.positive_examples),
            (ExampleExpectation::Negative, &role.negative_examples),
        ] {
            for (example_index, text) in examples.iter().enumerate() {
                let preview = preview_route_decision(
                    &isolated,
                    affinity,
                    RuntimeModeOverride::Auto,
                    &PreviewRouteInput {
                        requested_model: group.external_model(),
                        user_text: text.clone(),
                        ..Default::default()
                    },
                );
                let recognized = preview.ok
                    && matches!(
                        preview.decision_layer.as_deref(),
                        Some("local_role" | "hard_rule")
                    );
                let same_member = preview.selected_provider.as_ref() == Some(&role.target.provider)
                    && preview.selected_model.as_ref() == Some(&role.target.id);
                let passed = if recognized {
                    Some(if expectation == ExampleExpectation::Positive {
                        same_member
                    } else {
                        !same_member
                    })
                } else if expectation == ExampleExpectation::Negative
                    && preview.local_undecided_reason.is_some()
                {
                    // No local misclassification; says nothing about the remote/default outcome.
                    Some(true)
                } else {
                    None
                };
                results.push(RouteExampleCheck {
                    role_id: role.id.clone(),
                    expectation,
                    example_index,
                    expected_member: role.target.clone(),
                    passed,
                    preview,
                });
            }
        }
    }
    results
}
