use std::time::Duration;

#[path = "route_groups/drafts.rs"]
mod drafts;

use router_core::affinity::{AffinityKey, AffinityStore, AffinityTarget};
use router_core::config::{
    Config, LegacyRouteGroupSnapshot, ModelAlias, Protocol, RoleLocalEvidence, RouteCondition,
    RouteDifficulty, RouteGroup, RouteGroupStrategy, RouteMatchMode, RouteMember, RouteNoMatch,
    RouteRoleConfig, RouteRule, Tier, UnrecognizedModelPolicy, MAX_ROUTE_CONDITIONS,
    MAX_ROUTE_ID_BYTES, MAX_ROUTE_KEYWORDS, MAX_ROUTE_KEYWORD_CHARS, MAX_ROUTE_RULES,
};
use router_core::routing::selector::{
    preview_route_decision, select_chat_route_for_model, select_messages_route_for_model,
    select_route_plan_for_model, select_route_plan_with_mode,
};
use router_core::routing::{
    DifficultyInput, PreviewRouteInput, PreviewRouteResult, RequiredCapabilities, RouteErrorKind,
    RouteRequest, RuntimeModeOverride, ToolResultSignal,
};

fn member(id: &str) -> RouteMember {
    RouteMember {
        provider: "p".into(),
        id: id.into(),
    }
}

fn rule(id: &str, conditions: Vec<RouteCondition>, target: &str) -> RouteRule {
    RouteRule {
        id: id.into(),
        name: id.into(),
        match_mode: RouteMatchMode::Any,
        conditions,
        target: member(target),
        fallback_members: Vec::new(),
    }
}

fn keywords(words: &[&str]) -> RouteCondition {
    RouteCondition::Keywords {
        keywords: words.iter().map(|word| (*word).into()).collect(),
    }
}

fn config() -> Config {
    let mut config = Config::from_toml_str(
        r#"
[server]
responses = true
messages = true
[routing]
default_max_output_tokens = 100
max_connect_retries = 4
[[providers]]
name = "p"
base_url = "https://example.invalid/v1"
protocol = "responses"
api_key_env = "UNUSED_OFFLINE_KEY"
[[providers]]
name = "messages"
base_url = "https://example.invalid/v1"
protocol = "messages"
api_key_env = "UNUSED_OFFLINE_KEY"
[[models]]
provider = "p"
id = "small"
tier = "flash"
context_window = 8000
max_output_tokens = 1000
input_price_per_million_usd = 1.0
output_price_per_million_usd = 1.0
[models.capabilities]
text = true
function_tools = true
upstream_state = true
[[models]]
provider = "p"
id = "large"
tier = "flagship"
context_window = 32000
max_output_tokens = 4000
input_price_per_million_usd = 2.0
output_price_per_million_usd = 2.0
[models.capabilities]
text = true
function_tools = true
images = true
structured_output = true
upstream_state = true
[[models]]
provider = "p"
id = "third"
tier = "flash"
context_window = 16000
max_output_tokens = 2000
input_price_per_million_usd = 1.0
output_price_per_million_usd = 1.0
[models.capabilities]
text = true
function_tools = true
images = true
structured_output = true
upstream_state = true
[[models]]
provider = "messages"
id = "native"
tier = "flagship"
context_window = 16000
max_output_tokens = 2000
[models.capabilities]
text = true
function_tools = true
images = true
structured_output = true
upstream_state = true
"#,
    )
    .unwrap();
    config.route_groups.push(RouteGroup {
        strategy: Default::default(),
        hard_rules: Vec::new(),
        roles: Vec::new(),
        legacy_snapshot: None,
        id: "work".into(),
        name: "Work".into(),
        description: "  用户原话\nKeep as written.  ".into(),
        enabled: true,
        members: vec![member("small"), member("large"), member("third")],
        rules: vec![
            rule("debug", vec![keywords(&["DEBUG", "排错"])], "large"),
            rule("image", vec![RouteCondition::HasImages], "third"),
        ],
        default_member: member("small"),
        default_fallbacks: Vec::new(),
        allow_member_fallback: false,
        on_no_match: RouteNoMatch::Default,
        member_responsibilities: Vec::new(),
        classifier: None,
    });
    config.validate_structure().unwrap();
    config
}

fn affinity() -> AffinityStore {
    AffinityStore::new(Duration::from_secs(60), 64)
}

fn request(text: &str) -> RouteRequest {
    RouteRequest {
        protocol: Protocol::Responses,
        alias: ModelAlias::Auto,
        required_capabilities: RequiredCapabilities {
            text: true,
            ..Default::default()
        },
        estimated_input_tokens: 100,
        effective_max_output_tokens: 100,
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

#[test]
fn rules_are_ordered_and_default_is_strict_with_no_fallbacks() {
    let mut config = config();
    let affinity = affinity();
    let mut req = request("Please debug this image");
    req.required_capabilities.images = true;
    let first = select_route_plan_for_model(
        &config,
        &affinity,
        &req,
        RuntimeModeOverride::ForceFlash,
        "route/work",
    )
    .unwrap();
    assert_eq!(first.primary.model_id, "large");
    assert_eq!(first.reason_code, "group:work:debug");
    assert_eq!(first.target_tier, Tier::Flagship);
    assert!(first.fallbacks.is_empty());
    config.route_groups[0].rules.swap(0, 1);
    let swapped = select_route_plan_for_model(
        &config,
        &affinity,
        &req,
        RuntimeModeOverride::ForceFlagship,
        "route/work",
    )
    .unwrap();
    assert_eq!(swapped.primary.model_id, "third");
    assert_eq!(swapped.reason_code, "group:work:image");
    let default = select_route_plan_for_model(
        &config,
        &affinity,
        &request("simple"),
        RuntimeModeOverride::ForceFlagship,
        "route/work",
    )
    .unwrap();
    assert_eq!(default.primary.model_id, "small");
    assert_eq!(default.reason_code, "group:work:default");
    config.route_groups[0].on_no_match = RouteNoMatch::Reject;
    let err = select_route_plan_for_model(
        &config,
        &affinity,
        &request("simple"),
        RuntimeModeOverride::Auto,
        "route/work",
    )
    .unwrap_err();
    assert_eq!(err.kind, RouteErrorKind::NoQualifiedCandidate);
    assert!(err.message.contains("on_no_match is reject"));
}

#[test]
fn all_five_condition_types_and_any_all_are_deterministic() {
    let mut config = config();
    let affinity = affinity();
    config.route_groups[0].rules = vec![rule(
        "combined",
        vec![
            keywords(&["ÉCOLE", "翻译"]),
            RouteCondition::HasImages,
            RouteCondition::InputLength {
                min: Some(2),
                max: Some(20),
            },
            RouteCondition::ToolError,
            RouteCondition::StructuredOutput,
        ],
        "large",
    )];
    config.route_groups[0].rules[0].match_mode = RouteMatchMode::All;
    let mut req = request("翻译 École");
    req.required_capabilities.images = true;
    req.required_capabilities.structured_output = true;
    req.difficulty.tool_results = vec![ToolResultSignal {
        is_error: true,
        text_snippet: String::new(),
    }];
    let plan = select_route_plan_for_model(
        &config,
        &affinity,
        &req,
        RuntimeModeOverride::Auto,
        "route/work",
    )
    .unwrap();
    assert_eq!(plan.reason_code, "group:work:combined");
    req.required_capabilities.images = false;
    // Select a capable default so the test isolates matching rather than eligibility.
    config.route_groups[0].default_member = member("third");
    let plan = select_route_plan_for_model(
        &config,
        &affinity,
        &req,
        RuntimeModeOverride::Auto,
        "route/work",
    )
    .unwrap();
    assert_eq!(plan.reason_code, "group:work:default");
    config.route_groups[0].rules[0].match_mode = RouteMatchMode::Any;
    for condition in config.route_groups[0].rules[0].conditions.clone() {
        config.route_groups[0].rules[0].conditions = vec![condition.clone()];
        let mut single = request("unrelated content well beyond length bounds");
        match condition {
            RouteCondition::Keywords { .. } => single.difficulty.latest_user_text = "école".into(),
            RouteCondition::ActionObject { .. } => unreachable!("hybrid-only condition"),
            RouteCondition::HasImages => single.required_capabilities.images = true,
            RouteCondition::InputLength { .. } => {
                single.difficulty.latest_user_text = "中文".into()
            }
            RouteCondition::ToolError => single.difficulty.tool_results.push(ToolResultSignal {
                is_error: false,
                text_snippet: "Traceback: synthetic failure".into(),
            }),
            RouteCondition::StructuredOutput => {
                single.required_capabilities.structured_output = true
            }
            RouteCondition::Difficulty { difficulty } => {
                single.difficulty.latest_user_text = match difficulty {
                    RouteDifficulty::Simple => "你好".into(),
                    RouteDifficulty::Complex => "请排查跨模块死锁".into(),
                }
            }
        }
        assert_eq!(
            select_route_plan_for_model(
                &config,
                &affinity,
                &single,
                RuntimeModeOverride::Auto,
                "route/work"
            )
            .unwrap()
            .reason_code,
            "group:work:combined"
        );
    }
}

#[test]
fn matching_ignores_system_prompts_tool_counts_prior_text_and_token_estimates() {
    let mut config = config();
    config.route_groups[0].rules = vec![rule(
        "latest",
        vec![
            keywords(&["debug"]),
            RouteCondition::InputLength {
                min: Some(10),
                max: None,
            },
        ],
        "large",
    )];
    let mut req = request("短句");
    req.difficulty.system_prompt_chars = 999_999;
    req.difficulty.mounted_tool_count = 1000;
    req.difficulty.prior_user_texts = vec!["debug".repeat(1000)];
    req.difficulty.prior_assistant_turns = 100;
    req.estimated_input_tokens = 2000;
    let plan = select_route_plan_for_model(
        &config,
        &affinity(),
        &req,
        RuntimeModeOverride::Auto,
        "route/work",
    )
    .unwrap();
    assert_eq!(plan.reason_code, "group:work:default");
}

#[test]
fn target_capability_context_and_budget_fail_without_trying_other_members() {
    let mut config = config();
    config.route_groups[0].rules.clear();
    let affinity = affinity();
    let mut req = request("task");
    req.required_capabilities.images = true;
    let err = select_route_plan_for_model(
        &config,
        &affinity,
        &req,
        RuntimeModeOverride::Auto,
        "route/work",
    )
    .unwrap_err();
    assert_eq!(err.kind, RouteErrorKind::UnsupportedCapability);
    assert!(err.message.contains("p/small"));
    req.required_capabilities.images = false;
    req.estimated_input_tokens = 8000;
    assert_eq!(
        select_route_plan_for_model(
            &config,
            &affinity,
            &req,
            RuntimeModeOverride::Auto,
            "route/work"
        )
        .unwrap_err()
        .kind,
        RouteErrorKind::ContextLimit
    );
    req.estimated_input_tokens = 100;
    req.effective_max_output_tokens = 1001;
    assert_eq!(
        select_route_plan_for_model(
            &config,
            &affinity,
            &req,
            RuntimeModeOverride::Auto,
            "route/work"
        )
        .unwrap_err()
        .kind,
        RouteErrorKind::ContextLimit
    );
    req.effective_max_output_tokens = 100;
    config.routing.max_request_cost_usd = Some(0.00001);
    assert_eq!(
        select_route_plan_for_model(
            &config,
            &affinity,
            &req,
            RuntimeModeOverride::Auto,
            "route/work"
        )
        .unwrap_err()
        .kind,
        RouteErrorKind::BudgetLimit
    );
    config.routing.max_request_cost_usd = Some(1.0);
    config.models[0].input_price_per_million_usd = None;
    assert_eq!(
        select_route_plan_for_model(
            &config,
            &affinity,
            &req,
            RuntimeModeOverride::Auto,
            "route/work"
        )
        .unwrap_err()
        .kind,
        RouteErrorKind::BudgetLimit
    );
    req.unestimable_for_budget = true;
    assert_eq!(
        select_route_plan_for_model(
            &config,
            &affinity,
            &req,
            RuntimeModeOverride::Auto,
            "route/work"
        )
        .unwrap_err()
        .kind,
        RouteErrorKind::BudgetUnestimable
    );
}

#[test]
fn affinity_is_resolved_before_rules_and_cannot_escape_membership() {
    let mut config = config();
    let affinity = affinity();
    let key = AffinityKey::ResponseId("synthetic-id".into());
    affinity.record(
        key.clone(),
        AffinityTarget {
            protocol: Protocol::Responses,
            provider: "p".into(),
            model_id: "third".into(),
            tier: Tier::Flash,
        },
    );
    let mut req = request("DEBUG");
    req.affinity_keys = vec![key];
    // The wrapper must neutralize tier aliases even for programmatic callers.
    req.alias = ModelAlias::Strong;
    let plan = select_route_plan_for_model(
        &config,
        &affinity,
        &req,
        RuntimeModeOverride::ForceFlagship,
        "route/work",
    )
    .unwrap();
    assert_eq!(plan.primary.model_id, "third");
    assert_eq!(plan.target_tier, Tier::Flash);
    assert_eq!(plan.reason_code, "state_affinity");
    assert!(plan.fallbacks.is_empty());
    config.route_groups[0]
        .members
        .retain(|member| member.id != "third");
    let err = select_route_plan_for_model(
        &config,
        &affinity,
        &req,
        RuntimeModeOverride::Auto,
        "route/work",
    )
    .unwrap_err();
    assert_eq!(err.kind, RouteErrorKind::StateConflict);
    assert!(err.message.contains("does not contain"));
    req.affinity_keys = vec![AffinityKey::ResponseId("unknown".into())];
    assert_eq!(
        select_route_plan_for_model(
            &config,
            &affinity,
            &req,
            RuntimeModeOverride::Auto,
            "route/work"
        )
        .unwrap_err()
        .kind,
        RouteErrorKind::StateExpiredOrUnknown
    );
}

#[test]
fn pinned_group_target_still_requires_capability_context_and_budget() {
    let mut config = config();
    let affinity = affinity();
    let key = AffinityKey::ToolCallId("synthetic-tool".into());
    affinity.record(
        key.clone(),
        AffinityTarget {
            protocol: Protocol::Responses,
            provider: "p".into(),
            model_id: "small".into(),
            tier: Tier::Flash,
        },
    );
    let mut req = request("DEBUG");
    req.affinity_keys = vec![key];
    req.required_capabilities.images = true;
    assert_eq!(
        select_route_plan_for_model(
            &config,
            &affinity,
            &req,
            RuntimeModeOverride::Auto,
            "route/work"
        )
        .unwrap_err()
        .kind,
        RouteErrorKind::UnsupportedCapability
    );
    req.required_capabilities.images = false;
    req.estimated_input_tokens = 8000;
    assert_eq!(
        select_route_plan_for_model(
            &config,
            &affinity,
            &req,
            RuntimeModeOverride::Auto,
            "route/work"
        )
        .unwrap_err()
        .kind,
        RouteErrorKind::ContextLimit
    );
    req.estimated_input_tokens = 100;
    config.routing.max_request_cost_usd = Some(0.00001);
    assert_eq!(
        select_route_plan_for_model(
            &config,
            &affinity,
            &req,
            RuntimeModeOverride::Auto,
            "route/work"
        )
        .unwrap_err()
        .kind,
        RouteErrorKind::BudgetLimit
    );
}

#[test]
fn group_uses_existing_ingress_protocol_reachability_and_warns_at_save() {
    let mut config = config();
    let native = RouteMember {
        provider: "messages".into(),
        id: "native".into(),
    };
    config.route_groups[0].members.push(native.clone());
    config.route_groups[0].default_member = native;
    let warnings = config.validate_structure().unwrap();
    assert!(
        warnings
            .iter()
            .any(|warning| warning.contains("route group 'work'")
                && warning.contains("/v1/responses"))
    );
    let affinity = affinity();
    let req = request("task");
    assert_eq!(
        select_route_plan_for_model(
            &config,
            &affinity,
            &req,
            RuntimeModeOverride::Auto,
            "route/work"
        )
        .unwrap_err()
        .kind,
        RouteErrorKind::UnsupportedProtocol
    );
    let (chat, wire) = select_chat_route_for_model(
        &config,
        &affinity,
        &req,
        RuntimeModeOverride::Auto,
        "route/work",
    )
    .unwrap();
    assert_eq!(wire, Protocol::Messages);
    assert_eq!(chat.primary.model_id, "native");
    let mut structured = req.clone();
    structured.required_capabilities.structured_output = true;
    assert_eq!(
        select_chat_route_for_model(
            &config,
            &affinity,
            &structured,
            RuntimeModeOverride::Auto,
            "route/work"
        )
        .unwrap_err()
        .kind,
        RouteErrorKind::UnsupportedProtocol
    );
    let mut messages = req;
    messages.protocol = Protocol::Messages;
    assert_eq!(
        select_messages_route_for_model(
            &config,
            &affinity,
            &messages,
            RuntimeModeOverride::Auto,
            "route/work"
        )
        .unwrap()
        .1,
        Protocol::Messages
    );
    config.route_groups[0].default_member = member("large");
    assert_eq!(
        select_messages_route_for_model(
            &config,
            &affinity,
            &messages,
            RuntimeModeOverride::Auto,
            "route/work"
        )
        .unwrap()
        .1,
        Protocol::Responses
    );
    messages.required_capabilities.upstream_state = true;
    assert_eq!(
        select_messages_route_for_model(
            &config,
            &affinity,
            &messages,
            RuntimeModeOverride::Auto,
            "route/work"
        )
        .unwrap_err()
        .kind,
        RouteErrorKind::UnsupportedProtocol
    );
}

#[test]
fn disabled_known_groups_never_fall_through_and_unknowns_keep_policy() {
    let mut config = config();
    config.route_groups[0].enabled = false;
    config.routing.unrecognized_model_policy = UnrecognizedModelPolicy::MapToAuto;
    assert_eq!(
        config.resolve_request_alias("route/work"),
        Some(ModelAlias::Auto)
    );
    assert!(config.available_route_group_models().is_empty());
    assert!(select_route_plan_for_model(
        &config,
        &affinity(),
        &request("task"),
        RuntimeModeOverride::Auto,
        "route/work"
    )
    .unwrap_err()
    .message
    .contains("disabled"));
    assert_eq!(
        config.resolve_request_alias("route/missing"),
        Some(ModelAlias::Auto)
    );
    config.routing.unrecognized_model_policy = UnrecognizedModelPolicy::Reject;
    assert_eq!(config.resolve_request_alias("route/missing"), None);
    assert_eq!(config.resolve_request_alias("fast"), Some(ModelAlias::Fast));
}

#[test]
fn config_rejects_every_invalid_group_structure_without_normalizing_description() {
    let base = config();
    let reject = |config: Config| assert!(config.validate_structure().is_err());
    let mut cfg = base.clone();
    cfg.route_groups[0].id = "Bad_Id".into();
    reject(cfg);
    let mut cfg = base.clone();
    cfg.route_groups[0].id.clear();
    reject(cfg);
    let mut cfg = base.clone();
    cfg.route_groups[0].id = "x".repeat(MAX_ROUTE_ID_BYTES + 1);
    reject(cfg);
    let mut cfg = base.clone();
    cfg.route_groups.push(cfg.route_groups[0].clone());
    reject(cfg);
    let mut cfg = base.clone();
    cfg.route_groups[0].name = "  ".into();
    reject(cfg);
    let mut cfg = base.clone();
    cfg.route_groups[0].members.truncate(1);
    reject(cfg);
    let mut cfg = base.clone();
    cfg.route_groups[0].members.push(member("small"));
    reject(cfg);
    let mut cfg = base.clone();
    cfg.route_groups[0].members[0].id = "missing".into();
    reject(cfg);
    let mut cfg = base.clone();
    cfg.route_groups[0].members[0].provider = "missing".into();
    reject(cfg);
    let mut cfg = base.clone();
    cfg.route_groups[0].default_member = member("missing");
    reject(cfg);
    let mut cfg = base.clone();
    cfg.route_groups[0].rules[0].target = member("missing");
    reject(cfg);
    let mut cfg = base.clone();
    cfg.route_groups[0].rules[0].id = "Bad_Rule".into();
    reject(cfg);
    let mut cfg = base.clone();
    cfg.route_groups[0].rules[1].id = "debug".into();
    reject(cfg);
    let mut cfg = base.clone();
    cfg.route_groups[0].rules[0].name.clear();
    reject(cfg);
    let mut cfg = base.clone();
    cfg.route_groups[0].rules = vec![cfg.route_groups[0].rules[0].clone(); MAX_ROUTE_RULES + 1];
    reject(cfg);
    let mut cfg = base.clone();
    cfg.route_groups[0].rules[0].conditions.clear();
    reject(cfg);
    let mut cfg = base.clone();
    cfg.route_groups[0].rules[0].conditions =
        vec![RouteCondition::HasImages; MAX_ROUTE_CONDITIONS + 1];
    reject(cfg);
    for invalid in [
        RouteCondition::Keywords { keywords: vec![] },
        keywords(&["  "]),
        RouteCondition::Keywords {
            keywords: vec!["x".into(); MAX_ROUTE_KEYWORDS + 1],
        },
        RouteCondition::Keywords {
            keywords: vec!["中".repeat(MAX_ROUTE_KEYWORD_CHARS + 1)],
        },
        RouteCondition::InputLength {
            min: None,
            max: None,
        },
        RouteCondition::InputLength {
            min: Some(3),
            max: Some(2),
        },
    ] {
        let mut cfg = base.clone();
        cfg.route_groups[0].rules[0].conditions = vec![invalid];
        reject(cfg);
    }
    let mut cfg = base.clone();
    cfg.routing
        .model_alias_map
        .insert("route/work".into(), ModelAlias::Auto);
    reject(cfg);
    let mut cfg = base.clone();
    cfg.routing
        .model_alias_map
        .insert(" route/work ".into(), ModelAlias::Fast);
    reject(cfg);
    let mut cfg = base.clone();
    cfg.route_groups[0].enabled = false;
    cfg.route_groups[0].members.truncate(1);
    reject(cfg);
    let serialized = base.to_toml_string().unwrap();
    assert!(serialized.contains("[[route_groups]]"));
    let roundtrip = Config::from_toml_str(&serialized).unwrap();
    assert_eq!(roundtrip, base);
    assert_eq!(
        roundtrip.route_groups[0].description,
        "  用户原话\nKeep as written.  "
    );
}

#[test]
fn legacy_alias_serialization_selection_and_preview_are_preserved() {
    let mut config = config();
    let affinity = affinity();
    for alias in [ModelAlias::Auto, ModelAlias::Fast, ModelAlias::Strong] {
        assert_eq!(
            serde_json::to_string(&alias).unwrap(),
            format!("\"{}\"", alias.as_str())
        );
        let mut req = request(
            "Please polish this provided sentence for clarity: the update completed successfully.",
        );
        req.alias = alias;
        let legacy =
            select_route_plan_with_mode(&config, &affinity, &req, RuntimeModeOverride::Auto)
                .unwrap();
        let wrapped = select_route_plan_for_model(
            &config,
            &affinity,
            &req,
            RuntimeModeOverride::Auto,
            alias.as_str(),
        )
        .unwrap();
        assert_eq!(legacy.reason_code, wrapped.reason_code);
        assert_eq!(legacy.primary.model_id, wrapped.primary.model_id);
        assert_eq!(legacy.fallbacks.len(), wrapped.fallbacks.len());
        assert_eq!(legacy.target_tier, wrapped.target_tier);
    }
    config.route_groups.clear();
    assert!(!config.to_toml_string().unwrap().contains("route_groups"));
    let legacy_json = r#"{"ok":true,"resolved_alias":"auto","target_tier":"flash","selected_model":"small","selected_provider":"p","reason_code":"narrow_task","estimated_cost_usd":null,"error_message":null}"#;
    let parsed: PreviewRouteResult = serde_json::from_str(legacy_json).unwrap();
    assert!(parsed.route_group.is_none());
    assert!(parsed.matched_rule.is_none());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&serde_json::to_string(&parsed).unwrap())
            .unwrap(),
        serde_json::from_str::<serde_json::Value>(legacy_json).unwrap()
    );
}

#[test]
fn difficulty_condition_matches_any_all_and_offline_preview() {
    let mut config = config();
    config.route_groups[0].rules = vec![rule(
        "simple-only",
        vec![RouteCondition::Difficulty {
            difficulty: RouteDifficulty::Simple,
        }],
        "third",
    )];

    let simple = request("你好");
    let selected = select_group(&config, &simple).unwrap();
    assert_eq!(selected.reason_code, "group:work:simple-only");
    assert_eq!(selected.primary.model_id, "third");
    assert_eq!(selected.target_tier, Tier::Flash);

    let preview = preview_route_decision(
        &config,
        &affinity(),
        RuntimeModeOverride::Auto,
        &PreviewRouteInput {
            protocol: Some(Protocol::Responses),
            requested_model: "route/work".into(),
            user_text: "你好".into(),
            ..Default::default()
        },
    );
    assert!(preview.ok);
    assert_eq!(preview.matched_rule.as_deref(), Some("simple-only"));
    assert_eq!(preview.target_tier, Some(Tier::Flash));

    config.route_groups[0].rules[0].match_mode = RouteMatchMode::All;
    config.route_groups[0].rules[0]
        .conditions
        .push(RouteCondition::HasImages);
    let no_image = select_group(&config, &simple).unwrap();
    assert_eq!(no_image.reason_code, "group:work:default");
    let mut with_image = simple.clone();
    with_image.required_capabilities.images = true;
    assert_eq!(
        select_group(&config, &with_image).unwrap().reason_code,
        "group:work:simple-only"
    );

    config.route_groups[0].rules = vec![rule(
        "complex-only",
        vec![RouteCondition::Difficulty {
            difficulty: RouteDifficulty::Complex,
        }],
        "large",
    )];
    let complex_preview = preview_route_decision(
        &config,
        &affinity(),
        RuntimeModeOverride::Auto,
        &PreviewRouteInput {
            protocol: Some(Protocol::Responses),
            requested_model: "route/work".into(),
            user_text: "请排查跨模块死锁".into(),
            ..Default::default()
        },
    );
    assert!(complex_preview.ok);
    assert_eq!(
        complex_preview.matched_rule.as_deref(),
        Some("complex-only")
    );
    assert_eq!(complex_preview.target_tier, Some(Tier::Flagship));
}

#[test]
fn preview_uses_the_real_group_selector_and_reports_group_rule_member_and_errors() {
    let mut config = config();
    let affinity = affinity();
    let input = PreviewRouteInput {
        protocol: Some(Protocol::Responses),
        requested_model: "route/work".into(),
        user_text: "请排错".into(),
        ..Default::default()
    };
    let preview =
        preview_route_decision(&config, &affinity, RuntimeModeOverride::ForceFlash, &input);
    assert!(preview.ok);
    assert_eq!(preview.resolved_alias, None);
    assert_eq!(preview.route_group.as_deref(), Some("work"));
    assert_eq!(preview.matched_rule.as_deref(), Some("debug"));
    assert_eq!(preview.selected_model.as_deref(), Some("large"));
    assert_eq!(preview.reason_code, "group:work:debug");

    // "affinity" is a legal rule ID, not a sentinel for state bindings.
    config.route_groups[0].rules[0].id = "affinity".into();
    let preview = preview_route_decision(&config, &affinity, RuntimeModeOverride::Auto, &input);
    assert_eq!(preview.matched_rule.as_deref(), Some("affinity"));
    assert_eq!(preview.reason_code, "group:work:affinity");
    config.route_groups[0].rules[0].id = "debug".into();
    config
        .models
        .iter_mut()
        .find(|model| model.id == "large")
        .unwrap()
        .capabilities
        .structured_output = false;
    let rejected_input = PreviewRouteInput {
        require_structured_output: true,
        ..input.clone()
    };
    let rejected = preview_route_decision(
        &config,
        &affinity,
        RuntimeModeOverride::Auto,
        &rejected_input,
    );
    assert!(!rejected.ok);
    assert_eq!(rejected.reason_code, "capability_filter");
    assert_eq!(rejected.route_group.as_deref(), Some("work"));
    assert_eq!(rejected.matched_rule.as_deref(), Some("debug"));
    assert_eq!(rejected.selected_model.as_deref(), Some("large"));
    assert_eq!(rejected.selected_provider.as_deref(), Some("p"));
    assert_eq!(rejected.target_tier, Some(Tier::Flagship));

    config.route_groups[0].enabled = false;
    let preview = preview_route_decision(&config, &affinity, RuntimeModeOverride::Auto, &input);
    assert!(!preview.ok);
    assert_eq!(preview.route_group.as_deref(), Some("work"));
    assert!(preview.error_message.unwrap().contains("disabled"));
}

fn select_group(
    config: &Config,
    req: &RouteRequest,
) -> Result<router_core::routing::RoutePlan, router_core::routing::RouteError> {
    select_route_plan_for_model(
        config,
        &affinity(),
        req,
        RuntimeModeOverride::Auto,
        "route/work",
    )
}

#[test]
fn explicit_fallbacks_are_inert_until_enabled_and_preserve_old_serde_defaults() {
    let mut cfg = config();
    cfg.route_groups[0].rules.clear();
    cfg.route_groups[0].default_fallbacks = vec![member("third"), member("large")];
    let mut req = request("task");
    assert!(select_group(&cfg, &req).unwrap().fallbacks.is_empty());
    req.required_capabilities.images = true;
    let error = select_group(&cfg, &req).unwrap_err();
    assert_eq!(error.kind, RouteErrorKind::UnsupportedCapability);
    assert_eq!(
        error
            .selected_member
            .as_ref()
            .map(|member| member.id.as_str()),
        Some("small")
    );
    let mut old = serde_json::to_value(&cfg.route_groups[0]).unwrap();
    old.as_object_mut().unwrap().remove("default_fallbacks");
    old.as_object_mut().unwrap().remove("allow_member_fallback");
    let old: RouteGroup = serde_json::from_value(old).unwrap();
    assert!(!old.allow_member_fallback);
    assert!(old.default_fallbacks.is_empty());
    let serialized = serde_json::to_value(&old).unwrap();
    assert!(serialized.get("default_fallbacks").is_none());
    let mut old_rule = serde_json::to_value(&config().route_groups[0].rules[0]).unwrap();
    old_rule.as_object_mut().unwrap().remove("fallback_members");
    assert!(serde_json::from_value::<RouteRule>(old_rule)
        .unwrap()
        .fallback_members
        .is_empty());
}

#[test]
fn ordered_preflight_fallback_covers_images_context_budget_and_preview_rule_identity() {
    for case in ["images", "context", "budget"] {
        let mut cfg = config();
        cfg.route_groups[0].allow_member_fallback = true;
        cfg.route_groups[0].rules = vec![rule("fallback", vec![keywords(&["task"])], "small")];
        cfg.route_groups[0].rules[0].fallback_members = vec![member("third"), member("large")];
        let mut req = request("task");
        match case {
            "images" => req.required_capabilities.images = true,
            "context" => req.estimated_input_tokens = 9000,
            _ => {
                cfg.routing.max_request_cost_usd = Some(1.0);
                cfg.models[0].input_price_per_million_usd = None;
            }
        }
        let plan = select_group(&cfg, &req).unwrap();
        assert_eq!(plan.primary.model_id, "third", "{case}");
        assert_eq!(plan.reason_code, "group:work:fallback:fallback");
        assert_eq!(
            plan.fallbacks
                .iter()
                .map(|c| c.model_id.as_str())
                .collect::<Vec<_>>(),
            ["large"]
        );
        if case == "images" {
            let preview = preview_route_decision(
                &cfg,
                &affinity(),
                RuntimeModeOverride::Auto,
                &PreviewRouteInput {
                    requested_model: "route/work".into(),
                    user_text: "task".into(),
                    require_images: true,
                    ..Default::default()
                },
            );
            assert!(preview.ok);
            assert_eq!(preview.matched_rule.as_deref(), Some("fallback"));
            assert_eq!(preview.reason_code, "group:work:fallback:fallback");
        }
    }
}

#[test]
fn hybrid_schema_defaults_to_legacy_and_validates_role_boundaries() {
    let cfg = config();
    let value = serde_json::to_value(&cfg.route_groups[0]).unwrap();
    assert!(value.get("strategy").is_none());
    assert!(value.get("hard_rules").is_none());
    let parsed: RouteGroup = serde_json::from_value(value).unwrap();
    assert_eq!(parsed.strategy, RouteGroupStrategy::Legacy);
    assert!(parsed.hard_rules.is_empty());
    assert!(parsed.roles.is_empty());

    let mut hybrid = cfg.clone();
    hybrid.route_groups[0].strategy = RouteGroupStrategy::HybridV1;
    let snapshot = LegacyRouteGroupSnapshot::from(&hybrid.route_groups[0]);
    hybrid.route_groups[0].legacy_snapshot = Some(Box::new(snapshot));
    hybrid.route_groups[0].roles = vec![RouteRoleConfig {
        id: "writer".into(),
        name: "Writing".into(),
        description: Some("custom role with no local evidence".into()),
        target: member("large"),
        fallback_members: vec![],
        evidence: RoleLocalEvidence::default(),
        positive_examples: vec!["write something".into()],
        negative_examples: vec![],
    }];
    hybrid.validate_structure().unwrap();
    let toml = hybrid.to_toml_string().unwrap();
    assert!(toml.contains("strategy = \"hybrid_v1\""));
    let (roundtrip, ignored) = Config::parse(&toml).unwrap();
    assert!(ignored.is_empty(), "unexpected ignored fields: {ignored:?}");
    assert_eq!(roundtrip, hybrid);
    roundtrip.validate_structure().unwrap();

    let mut duplicate_role = hybrid.clone();
    let first_role = duplicate_role.route_groups[0].roles[0].clone();
    duplicate_role.route_groups[0].roles.push(first_role);
    assert!(duplicate_role.validate_structure().is_err());

    let mut dangling_role = hybrid.clone();
    dangling_role.route_groups[0].roles[0].target = member("missing");
    assert!(dangling_role.validate_structure().is_err());

    let mut duplicate_fallback = hybrid.clone();
    duplicate_fallback.route_groups[0].roles[0].fallback_members =
        vec![member("third"), member("third")];
    assert!(duplicate_fallback.validate_structure().is_err());

    let mut duplicate_hard_rule = hybrid.clone();
    duplicate_hard_rule.route_groups[0].hard_rules = vec![
        rule("hard", vec![keywords(&["API"])], "large"),
        rule("hard", vec![keywords(&["database"])], "third"),
    ];
    assert!(duplicate_hard_rule.validate_structure().is_err());

    let mut dangling_hard_rule = hybrid;
    dangling_hard_rule.route_groups[0].hard_rules =
        vec![rule("hard", vec![keywords(&["API"])], "missing")];
    assert!(dangling_hard_rule.validate_structure().is_err());
}

#[test]
fn hard_rule_overlap_check_reports_shadowing_without_changing_legacy_rules() {
    let first = rule("first", vec![keywords(&["API"])], "large");
    let later = rule("later", vec![keywords(&["API"])], "third");
    let overlaps = router_core::config::check_hard_rule_overlaps(&[first, later]);
    assert_eq!(overlaps.len(), 1);
    assert_eq!(
        overlaps[0].kind,
        router_core::config::HardRuleOverlapKind::Shadowed
    );
    assert!(overlaps[0].different_targets);
}

#[test]
fn default_protocol_preflight_can_switch_wire_but_connection_fallback_cannot() {
    let mut cfg = config();
    let native = RouteMember {
        provider: "messages".into(),
        id: "native".into(),
    };
    cfg.route_groups[0].members.push(native.clone());
    cfg.route_groups[0].rules.clear();
    cfg.route_groups[0].default_member = native.clone();
    cfg.route_groups[0].default_fallbacks = vec![member("third"), member("large")];
    cfg.route_groups[0].allow_member_fallback = true;
    let req = request("task");
    let plan = select_group(&cfg, &req).unwrap();
    assert_eq!(plan.primary.model_id, "third");
    assert_eq!(plan.reason_code, "group:work:default:fallback");
    cfg.route_groups[0].default_member = member("small");
    cfg.route_groups[0].default_fallbacks = vec![native, member("third"), member("large")];
    let (plan, wire) = select_messages_route_for_model(
        &cfg,
        &affinity(),
        &req,
        RuntimeModeOverride::Auto,
        "route/work",
    )
    .unwrap();
    assert_eq!(wire, Protocol::Responses);
    assert_eq!(plan.reason_code, "group:work:default");
    assert_eq!(
        plan.fallbacks
            .iter()
            .map(|c| c.model_id.as_str())
            .collect::<Vec<_>>(),
        ["third", "large"]
    );
}

#[test]
fn all_failed_fallbacks_report_primary_error_and_never_escape_group() {
    let mut cfg = config();
    cfg.route_groups[0].rules.clear();
    cfg.route_groups[0].allow_member_fallback = true;
    cfg.route_groups[0].default_fallbacks = vec![member("third")];
    cfg.models
        .iter_mut()
        .find(|m| m.id == "third")
        .unwrap()
        .capabilities
        .images = false;
    let mut req = request("task");
    req.required_capabilities.images = true;
    let error = select_group(&cfg, &req).unwrap_err();
    assert_eq!(error.kind, RouteErrorKind::UnsupportedCapability);
    assert_eq!(
        error
            .selected_member
            .as_ref()
            .map(|member| member.id.as_str()),
        Some("small")
    );
    assert!(error.message.contains("p/small"));
    assert_eq!(error.matched_rule.as_deref(), Some("default"));
    // large is capable and configured, but is not an explicit fallback.
    cfg.route_groups[0].members.retain(|m| m.id != "large");
    cfg.route_groups[0].default_fallbacks.push(member("large"));
    assert!(
        select_group(&cfg, &req).is_err(),
        "defensive membership check must reject an out-of-group fallback"
    );
}

#[test]
fn connect_candidates_obey_authorized_provider_order_and_retry_cap() {
    let mut cfg = config();
    let mut provider = cfg.providers[0].clone();
    provider.name = "alternate".into();
    cfg.providers.push(provider);
    let mut model = cfg.models[1].clone();
    model.provider = "alternate".into();
    let alternate = RouteMember {
        provider: model.provider.clone(),
        id: model.id.clone(),
    };
    cfg.models.push(model);
    cfg.route_groups[0].members.push(alternate.clone());
    cfg.route_groups[0].rules.clear();
    cfg.route_groups[0].allow_member_fallback = true;
    cfg.route_groups[0].default_fallbacks = vec![alternate, member("third"), member("large")];
    cfg.routing.max_connect_retries = 1;
    let req = request("task");
    assert_eq!(
        select_group(&cfg, &req).unwrap().fallbacks[0].model_id,
        "third"
    );
    cfg.routing.cross_provider_fallback_destinations = vec!["alternate".into()];
    let plan = select_group(&cfg, &req).unwrap();
    assert_eq!(plan.fallbacks.len(), 1);
    assert_eq!(plan.fallbacks[0].provider, "alternate");
    cfg.routing.max_connect_retries = 0;
    assert!(select_group(&cfg, &req).unwrap().fallbacks.is_empty());
    // Retry cap limits connection retries, not free preflight selection.
    cfg.models[0].capabilities.images = false;
    let mut images = req;
    images.required_capabilities.images = true;
    assert_eq!(
        select_group(&cfg, &images).unwrap().primary.provider,
        "alternate"
    );
}

#[test]
fn enabled_fallbacks_cannot_override_affinity_or_repair_pinned_preflight_failure() {
    let mut cfg = config();
    cfg.route_groups[0].allow_member_fallback = true;
    cfg.route_groups[0].default_fallbacks = vec![member("large")];
    cfg.route_groups[0].rules[0].fallback_members = vec![member("third")];
    let store = affinity();
    let key = AffinityKey::ResponseId("bound-fallback-test".into());
    store.record(
        key.clone(),
        AffinityTarget {
            protocol: Protocol::Responses,
            provider: "p".into(),
            model_id: "small".into(),
            tier: Tier::Flash,
        },
    );
    let mut req = request("DEBUG");
    req.affinity_keys.push(key);
    let plan =
        select_route_plan_for_model(&cfg, &store, &req, RuntimeModeOverride::Auto, "route/work")
            .unwrap();
    assert_eq!(plan.reason_code, "state_affinity");
    assert_eq!(plan.primary.model_id, "small");
    assert!(plan.fallbacks.is_empty());
    req.required_capabilities.images = true;
    assert_eq!(
        select_route_plan_for_model(&cfg, &store, &req, RuntimeModeOverride::Auto, "route/work")
            .unwrap_err()
            .kind,
        RouteErrorKind::UnsupportedCapability
    );
}

#[test]
fn fallback_config_validation_rejects_outside_duplicate_self_and_over_limit_even_when_disabled() {
    for use_rule in [false, true] {
        for fallbacks in [
            vec![member("missing")],
            vec![member("third"), member("third")],
            vec![member(if use_rule { "large" } else { "small" })],
            vec![member("third"); 9],
        ] {
            let mut cfg = config();
            assert!(!cfg.route_groups[0].allow_member_fallback);
            if use_rule {
                cfg.route_groups[0].rules[0].fallback_members = fallbacks;
            } else {
                cfg.route_groups[0].default_fallbacks = fallbacks;
            }
            assert!(cfg.validate_structure().is_err());
        }
    }
    let mut cfg = config();
    cfg.route_groups[0].default_fallbacks = vec![member("third"), member("large")];
    cfg.route_groups[0].rules[0].fallback_members = vec![member("third")];
    cfg.route_groups[0].allow_member_fallback = true;
    let serialized = cfg.to_toml_string().unwrap();
    assert_eq!(Config::from_toml_str(&serialized).unwrap(), cfg);
}
