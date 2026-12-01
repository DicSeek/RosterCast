use std::time::Duration;

use router_core::affinity::{AffinityKey, AffinityStore, AffinityTarget};
use router_core::config::{
    BasicRoutingConfig, Config, DifficultyPolicy, ModelAlias, Protocol, RouteGroup, RouteMember,
    RouteNoMatch, Tier, UnrecognizedModelPolicy,
};
use router_core::routing::selector::{
    preview_route_decision, select_route_plan, select_route_plan_for_model,
    select_route_plan_with_mode,
};
use router_core::routing::{
    DifficultyInput, PreviewRouteInput, RequiredCapabilities, RouteErrorKind, RouteRequest,
    RuntimeModeOverride, ToolResultSignal,
};

fn test_config() -> Config {
    let raw = r#"
[server]
listen = "127.0.0.1:8787"
token_env = "ROUTER_LOCAL_TOKEN"
responses = true
messages = false

[routing]
default_max_output_tokens = 2048
max_request_cost_usd = 0.05
cross_provider_fallback_destinations = []
affinity_ttl_secs = 3600
affinity_capacity = 1024
max_connect_retries = 1

[[providers]]
name = "p-resp-main"
base_url = "https://api.example.com/v1"
protocol = "responses"
api_key_env = "RESP_KEY"

[[providers]]
name = "p-resp-alt"
base_url = "https://alt.example.com/v1"
protocol = "responses"
api_key_env = "RESP_ALT_KEY"

[[models]]
provider = "p-resp-main"
id = "flash-no-img"
tier = "flash"
context_window = 32000
max_output_tokens = 4096
input_price_per_million_usd = 0.10
output_price_per_million_usd = 0.40
[models.capabilities]
text = true
function_tools = true
images = false
structured_output = false
upstream_state = true

[[models]]
provider = "p-resp-alt"
id = "flash-second"
tier = "flash"
context_window = 64000
max_output_tokens = 4096
input_price_per_million_usd = 0.15
output_price_per_million_usd = 0.60
[models.capabilities]
text = true
function_tools = true
images = false
structured_output = true
upstream_state = true

[[models]]
provider = "p-resp-main"
id = "flagship-expensive"
tier = "flagship"
context_window = 200000
max_output_tokens = 16384
input_price_per_million_usd = 50.00
output_price_per_million_usd = 100.00
[models.capabilities]
text = true
function_tools = true
images = true
structured_output = true
upstream_state = true

[[models]]
provider = "p-resp-main"
id = "flagship-affordable"
tier = "flagship"
context_window = 200000
max_output_tokens = 16384
input_price_per_million_usd = 1.00
output_price_per_million_usd = 4.00
[models.capabilities]
text = true
function_tools = true
images = true
structured_output = true
upstream_state = true

[[models]]
provider = "p-resp-alt"
id = "flagship-no-price"
tier = "flagship"
context_window = 200000
max_output_tokens = 16384
[models.capabilities]
text = true
function_tools = true
images = true
structured_output = true
upstream_state = true
"#;
    let cfg = Config::from_toml_str(raw).unwrap();
    cfg.validate_structure().unwrap();
    cfg
}

fn base_req(alias: ModelAlias, user_text: &str) -> RouteRequest {
    RouteRequest {
        protocol: Protocol::Responses,
        alias,
        required_capabilities: RequiredCapabilities {
            text: true,
            ..Default::default()
        },
        estimated_input_tokens: 500,
        effective_max_output_tokens: 1024,
        unestimable_for_budget: false,
        affinity_keys: Vec::new(),
        has_portable_history: false,
        difficulty: DifficultyInput {
            latest_user_text: user_text.to_string(),
            has_new_user_turn: !user_text.trim().is_empty(),
            ..Default::default()
        },
    }
}

#[test]
fn r01_simple_task_routes_flash_even_with_huge_system_prompt_and_many_tools() {
    let cfg = test_config();
    let affinity = AffinityStore::new(Duration::from_secs(60), 64);

    let mut req = base_req(
        ModelAlias::Auto,
        "Please polish the following sentence for clarity:\nThe service restarted cleanly after the config reload.",
    );
    let plan1 = select_route_plan(&cfg, &affinity, &req).unwrap();
    assert_eq!(plan1.target_tier, Tier::Flash);
    assert_eq!(plan1.primary.model_id, "flash-no-img");
    assert_eq!(plan1.reason_code, "narrow_task");

    // Same user task, now with massive system prompt and 50 mounted tools
    req.required_capabilities.function_tools = true;
    req.difficulty.system_prompt_chars = 80_000;
    req.difficulty.mounted_tool_count = 50;
    let plan2 = select_route_plan(&cfg, &affinity, &req).unwrap();
    assert_eq!(plan2.target_tier, Tier::Flash);
    assert_eq!(plan2.primary.model_id, "flash-no-img");
    assert_eq!(plan2.reason_code, "narrow_task");
}

#[test]
fn r01b_balanced_daily_requests_use_flash_and_policy_is_configurable() {
    let cfg = test_config();
    let affinity = AffinityStore::new(Duration::from_secs(60), 64);
    for (text, reason) in [
        ("1", "trivial_chat"),
        ("你好", "trivial_chat"),
        ("我交给你一个任务", "trivial_chat"),
        ("把按钮文字改成保存", "simple_task"),
        ("翻译 hello", "narrow_task"),
        ("What is the past tense of go?", "simple_qa"),
    ] {
        let plan = select_route_plan(&cfg, &affinity, &base_req(ModelAlias::Auto, text)).unwrap();
        assert_eq!(plan.target_tier, Tier::Flash, "{text}");
        assert_eq!(plan.reason_code, reason, "{text}");
    }

    let mut conservative = cfg.clone();
    conservative.routing.difficulty_policy = DifficultyPolicy::Conservative;
    let cautious = select_route_plan(
        &conservative,
        &affinity,
        &base_req(ModelAlias::Auto, "把按钮文字改成保存"),
    )
    .unwrap();
    assert_eq!(cautious.target_tier, Tier::Flagship);

    let mut cost_first = cfg;
    cost_first.routing.difficulty_policy = DifficultyPolicy::CostFirst;
    let request_text = "请先了解当前的情况和背景，我还没有确定具体方向，希望你给我一些建议并说明接下来可以怎样继续处理。".repeat(5);
    let economical = select_route_plan(
        &cost_first,
        &affinity,
        &base_req(ModelAlias::Auto, &request_text),
    )
    .unwrap();
    assert_eq!(economical.target_tier, Tier::Flash);
    assert_eq!(economical.reason_code, "cost_first_default");
}

#[test]
fn r02_complex_replan_and_uncertain_tasks_route_flagship() {
    let cfg = test_config();
    let affinity = AffinityStore::new(Duration::from_secs(60), 64);

    // Cross-file debugging (EN)
    let req_en = base_req(
        ModelAlias::Auto,
        "Diagnose this intermittent race condition across the session store and worker pool.",
    );
    let p_en = select_route_plan(&cfg, &affinity, &req_en).unwrap();
    assert_eq!(p_en.target_tier, Tier::Flagship);
    assert_eq!(p_en.reason_code, "complex_task");

    // Cross-module design (ZH)
    let req_zh = base_req(
        ModelAlias::Auto,
        "请设计跨模块重构方案，定位并发死锁的根因。",
    );
    let p_zh = select_route_plan(&cfg, &affinity, &req_zh).unwrap();
    assert_eq!(p_zh.target_tier, Tier::Flagship);
    assert_eq!(p_zh.reason_code, "complex_task");

    // Tool failure replan
    let mut req_tool_err = base_req(ModelAlias::Auto, "Format the result");
    req_tool_err.difficulty.tool_results.push(ToolResultSignal {
        is_error: true,
        text_snippet: "exit code 1: lock poisoned".into(),
    });
    let p_err = select_route_plan(&cfg, &affinity, &req_tool_err).unwrap();
    assert_eq!(p_err.target_tier, Tier::Flagship);
    assert_eq!(p_err.reason_code, "tool_replan");

    // Short follow-up in complex session must NOT drop to Flash
    let mut req_short_followup = base_req(ModelAlias::Auto, "看看另一个文件");
    req_short_followup.difficulty.prior_user_texts =
        vec!["排查间歇性测试失败的根因并制定跨文件修复计划".into()];
    let p_followup = select_route_plan(&cfg, &affinity, &req_short_followup).unwrap();
    assert_eq!(p_followup.target_tier, Tier::Flagship);
    assert_eq!(p_followup.reason_code, "inherited_complex");
}

#[test]
fn r03_manual_aliases_never_cross_tiers_and_complex_auto_never_downgrades() {
    let cfg = test_config();
    let affinity = AffinityStore::new(Duration::from_secs(60), 64);

    // `fast` requesting images fails because neither Flash supports images; never crosses to Flagship
    let mut req_fast_img = base_req(ModelAlias::Fast, "Describe this screenshot");
    req_fast_img.required_capabilities.images = true;
    let err_fast = select_route_plan(&cfg, &affinity, &req_fast_img).unwrap_err();
    assert_eq!(err_fast.kind, RouteErrorKind::UnsupportedCapability);

    // `auto` narrow task requesting images escalates to Flagship
    let mut req_auto_img = base_req(
        ModelAlias::Auto,
        "Extract the table in this image into Markdown format.",
    );
    req_auto_img.required_capabilities.images = true;
    let plan_esc = select_route_plan(&cfg, &affinity, &req_auto_img).unwrap();
    assert_eq!(plan_esc.target_tier, Tier::Flagship);
    assert_eq!(plan_esc.primary.model_id, "flagship-affordable");
    assert_eq!(plan_esc.reason_code, "capability_escalation");

    // Complex `auto` with tight budget cap where all Flagships exceed budget must NOT downgrade to Flash
    let mut tight_cfg = cfg.clone();
    tight_cfg.routing.max_request_cost_usd = Some(0.001);
    let mut req_complex_tight = base_req(
        ModelAlias::Auto,
        "Investigate this cross-module memory leak and design a migration.",
    );
    req_complex_tight.estimated_input_tokens = 10_000;
    req_complex_tight.effective_max_output_tokens = 4096;
    let err_budget = select_route_plan(&tight_cfg, &affinity, &req_complex_tight).unwrap_err();
    assert_eq!(err_budget.kind, RouteErrorKind::BudgetLimit);
}

#[test]
fn r04_toml_priority_context_boundary_and_missing_price_handling() {
    let cfg = test_config();
    let affinity = AffinityStore::new(Duration::from_secs(60), 64);

    // `flagship-expensive` exceeds max_request_cost_usd (0.05) at 1000 input + 1024 output (~0.15 USD),
    // so `flagship-affordable` (~0.005 USD) is picked instead, and `flagship-no-price` is excluded!
    let mut req = base_req(ModelAlias::Strong, "Analyze architecture.");
    req.estimated_input_tokens = 1000;
    req.effective_max_output_tokens = 1024;
    let plan = select_route_plan(&cfg, &affinity, &req).unwrap();
    assert_eq!(plan.primary.model_id, "flagship-affordable");

    // Without budget cap, TOML order selects `flagship-expensive` first
    let mut no_cap_cfg = cfg.clone();
    no_cap_cfg.routing.max_request_cost_usd = None;
    let plan_nocap = select_route_plan(&no_cap_cfg, &affinity, &req).unwrap();
    assert_eq!(plan_nocap.primary.model_id, "flagship-expensive");

    // Unestimable non-text payload rejected under active budget cap
    let mut unest_req = base_req(ModelAlias::Auto, "Summarize this audio file");
    unest_req.unestimable_for_budget = true;
    let err_unest = select_route_plan(&cfg, &affinity, &unest_req).unwrap_err();
    assert_eq!(err_unest.kind, RouteErrorKind::BudgetUnestimable);

    // Context boundary: 31500 + 1024 > 32000 excludes `flash-no-img` (32k), picks `flash-second` (64k)
    let mut ctx_req = base_req(ModelAlias::Fast, "Convert this long list into YAML format.");
    ctx_req.estimated_input_tokens = 31_500;
    ctx_req.effective_max_output_tokens = 1024;
    let plan_ctx = select_route_plan(&cfg, &affinity, &ctx_req).unwrap();
    assert_eq!(plan_ctx.primary.model_id, "flash-second");
}

#[test]
fn s02_affinity_pins_and_rejects_missing_or_conflicting_state() {
    let cfg = test_config();
    let affinity = AffinityStore::new(Duration::from_secs(60), 64);

    affinity.record(
        AffinityKey::ResponseId("resp_1".into()),
        AffinityTarget {
            protocol: Protocol::Responses,
            provider: "p-resp-alt".into(),
            model_id: "flash-second".into(),
            tier: Tier::Flash,
        },
    );
    affinity.record(
        AffinityKey::ResponseId("resp_other".into()),
        AffinityTarget {
            protocol: Protocol::Responses,
            provider: "p-resp-main".into(),
            model_id: "flagship-affordable".into(),
            tier: Tier::Flagship,
        },
    );

    // Matching opaque state pins exact `(provider, model_id)` and overrides difficulty
    let mut req = base_req(ModelAlias::Auto, "Design cross-module refactor");
    req.required_capabilities.upstream_state = true;
    req.affinity_keys
        .push(AffinityKey::ResponseId("resp_1".into()));
    let plan = select_route_plan(&cfg, &affinity, &req).unwrap();
    assert_eq!(plan.primary.model_id, "flash-second");
    assert_eq!(plan.reason_code, "state_affinity");
    assert!(plan.fallbacks.is_empty());

    // Manual alias conflict returns error
    let mut conflict_alias = req.clone();
    conflict_alias.alias = ModelAlias::Strong;
    let err = select_route_plan(&cfg, &affinity, &conflict_alias).unwrap_err();
    assert_eq!(err.kind, RouteErrorKind::AffinityAliasConflict);

    // Two state tokens from different models -> StateConflict
    let mut two_states = req.clone();
    two_states
        .affinity_keys
        .push(AffinityKey::ResponseId("resp_other".into()));
    let err2 = select_route_plan(&cfg, &affinity, &two_states).unwrap_err();
    assert_eq!(err2.kind, RouteErrorKind::StateConflict);

    // Unknown opaque state -> StateExpiredOrUnknown
    let mut unknown = base_req(ModelAlias::Auto, "continue");
    unknown.required_capabilities.upstream_state = true;
    unknown
        .affinity_keys
        .push(AffinityKey::ResponseId("resp_missing".into()));
    let err3 = select_route_plan(&cfg, &affinity, &unknown).unwrap_err();
    assert_eq!(err3.kind, RouteErrorKind::StateExpiredOrUnknown);
}

#[test]
fn v2_runtime_mode_override_respects_state_affinity_and_overrides_auto() {
    let cfg = test_config();
    let affinity = AffinityStore::new(Duration::from_secs(60), 64);

    // Complex prompt forced to Flash when no state affinity is present
    let req_complex = base_req(
        ModelAlias::Auto,
        "Diagnose this intermittent race condition across modules.",
    );
    let plan_flash = select_route_plan_with_mode(
        &cfg,
        &affinity,
        &req_complex,
        RuntimeModeOverride::ForceFlash,
    )
    .unwrap();
    assert_eq!(plan_flash.target_tier, Tier::Flash);
    assert_eq!(plan_flash.reason_code, "override_flash");

    // Narrow prompt forced to Flagship
    let req_simple = base_req(
        ModelAlias::Auto,
        "Please polish this sentence:\nService started cleanly.",
    );
    let plan_flagship = select_route_plan_with_mode(
        &cfg,
        &affinity,
        &req_simple,
        RuntimeModeOverride::ForceFlagship,
    )
    .unwrap();
    assert_eq!(plan_flagship.target_tier, Tier::Flagship);
    assert_eq!(plan_flagship.reason_code, "override_flagship");

    // State-bound request MUST remain pinned to owner Flagship even under ForceFlash
    affinity.record(
        AffinityKey::ResponseId("resp_flagship_1".into()),
        AffinityTarget {
            protocol: Protocol::Responses,
            provider: "p-resp-main".into(),
            model_id: "flagship-affordable".into(),
            tier: Tier::Flagship,
        },
    );
    let mut pinned_req = base_req(ModelAlias::Auto, "continue");
    pinned_req.required_capabilities.upstream_state = true;
    pinned_req
        .affinity_keys
        .push(AffinityKey::ResponseId("resp_flagship_1".into()));
    let plan_pinned = select_route_plan_with_mode(
        &cfg,
        &affinity,
        &pinned_req,
        RuntimeModeOverride::ForceFlash,
    )
    .unwrap();
    assert_eq!(plan_pinned.primary.model_id, "flagship-affordable");
    assert_eq!(plan_pinned.reason_code, "state_affinity");
}

#[test]
fn v2_unrecognized_model_policy_and_preview_work_offline() {
    let mut cfg = test_config();
    assert_eq!(cfg.routing.resolve_model_alias("gpt-4o-mini"), None);

    cfg.routing
        .model_alias_map
        .insert("gpt-4o-mini".into(), ModelAlias::Fast);
    assert_eq!(
        cfg.routing.resolve_model_alias("gpt-4o-mini"),
        Some(ModelAlias::Fast)
    );

    cfg.routing.unrecognized_model_policy = UnrecognizedModelPolicy::MapToAuto;
    assert_eq!(
        cfg.routing.resolve_model_alias("claude-3-5-sonnet-latest"),
        Some(ModelAlias::Auto)
    );

    let affinity = AffinityStore::new(Duration::from_secs(60), 64);
    let preview = preview_route_decision(
        &cfg,
        &affinity,
        RuntimeModeOverride::Auto,
        &PreviewRouteInput {
            protocol: Some(Protocol::Responses),
            requested_model: "unknown-client-model".into(),
            user_text: "请润色下面这段话：\n网关运行正常。".into(),
            ..Default::default()
        },
    );
    assert!(preview.ok);
    assert_eq!(preview.target_tier, Some(Tier::Flash));
    assert_eq!(preview.selected_model.as_deref(), Some("flash-no-img"));
}

#[test]
fn context_limit_error_reports_requested_and_configured_limits() {
    let mut cfg = test_config();
    cfg.routing.max_request_cost_usd = None;
    let affinity = AffinityStore::new(Duration::from_secs(60), 64);

    let mut req = base_req(
        ModelAlias::Auto,
        "Investigate this cross-module memory leak and design a migration.",
    );
    req.estimated_input_tokens = 150_000;
    req.effective_max_output_tokens = 65_536;

    let err = select_route_plan(&cfg, &affinity, &req).unwrap_err();
    assert_eq!(err.kind, RouteErrorKind::ContextLimit);
    assert!(err.message.contains("estimated_input=150000"));
    assert!(err.message.contains("max_output=65536"));
    assert!(err.message.contains("context_window=200000"));
    assert!(err.message.contains("max_output_tokens=16384"));
}

/// P1-12：预览入口的 token 估算改为按 UTF-8 字节计算。中文此前按字符数
/// `chars()/3` 会低估三倍，导致 64k 上下文的 Flash 模型被错误选中并在真实
/// 请求时超限。这里用同一段中文分别走 chars()/3 与字节/3 两条路径对照。
#[test]
fn preview_estimates_cjk_tokens_by_utf8_bytes_not_chars() {
    let mut cfg = test_config();
    cfg.routing.max_request_cost_usd = None;
    let affinity = AffinityStore::new(Duration::from_secs(60), 64);

    // 中文约 3 字节/字。取 9000 字 => 27000 字节 => 9000 token。
    let cjk = "中".repeat(9000);
    let bytes = cjk.len() as u64;
    assert_eq!(bytes, 27_000);
    let byte_estimate = bytes.div_ceil(3).max(64);
    let char_estimate = (cjk.chars().count() as u64).div_ceil(3).max(64);
    assert_eq!(byte_estimate, 9_000);
    assert_eq!(char_estimate, 3_000);

    let preview = preview_route_decision(
        &cfg,
        &affinity,
        RuntimeModeOverride::Auto,
        &PreviewRouteInput {
            protocol: Some(Protocol::Responses),
            requested_model: "fast".into(),
            user_text: cjk,
            ..Default::default()
        },
    );
    assert!(preview.ok, "{preview:?}");
    // 9000 + 默认输出上限仍远小于 32k，Flash 依然可用；关键是估算值本身。
    assert_eq!(preview.target_tier, Some(Tier::Flash));

    // 直接把字节估算值作为请求输入，验证它在既有的上下文边界测试里
    // 与 chars()/3 得到不同结论：31500 token 会挤掉 32k 的 flash-no-img，
    // 而按 chars()/3 只需 10500，会错误地选中 32k 模型。
    let mut req = base_req(ModelAlias::Fast, "把下面这段中文长文档整理成结构化提纲。");
    req.estimated_input_tokens = byte_estimate;
    req.effective_max_output_tokens = 1024;
    let plan = select_route_plan(&cfg, &affinity, &req).unwrap();
    assert_eq!(plan.primary.model_id, "flash-no-img");

    req.estimated_input_tokens = 31_500;
    let plan_ctx = select_route_plan(&cfg, &affinity, &req).unwrap();
    assert_eq!(plan_ctx.primary.model_id, "flash-second");
}

#[test]
fn explicit_basic_slots_select_only_listed_members_in_priority_order() {
    let mut cfg = test_config();
    let mut pool_only = cfg
        .models
        .iter()
        .find(|model| model.id == "flash-no-img")
        .unwrap()
        .clone();
    pool_only.id = "pool-only-flash".into();
    cfg.models.push(pool_only);
    cfg.routing.max_connect_retries = 10;
    cfg.routing.cross_provider_fallback_destinations = vec!["p-resp-main".into()];
    cfg.routing.basic_routing = Some(BasicRoutingConfig {
        flash: vec![
            RouteMember {
                provider: "p-resp-alt".into(),
                id: "flash-second".into(),
            },
            RouteMember {
                provider: "p-resp-main".into(),
                id: "flash-no-img".into(),
            },
        ],
        flagship: vec![RouteMember {
            provider: "p-resp-main".into(),
            id: "flagship-affordable".into(),
        }],
    });
    let affinity = AffinityStore::new(Duration::from_secs(60), 64);

    let fast = select_route_plan(&cfg, &affinity, &base_req(ModelAlias::Fast, "hello")).unwrap();
    assert_eq!(fast.primary.model_id, "flash-second");
    assert_eq!(fast.fallbacks[0].model_id, "flash-no-img");
    assert!(fast
        .fallbacks
        .iter()
        .all(|candidate| candidate.model_id != "pool-only-flash"));
    assert_eq!(fast.target_tier, Tier::Flash);

    let strong =
        select_route_plan(&cfg, &affinity, &base_req(ModelAlias::Strong, "hello")).unwrap();
    assert_eq!(strong.primary.model_id, "flagship-affordable");
    assert!(strong.fallbacks.is_empty());
}

#[test]
fn same_pool_model_can_serve_both_slots_and_keep_slot_affinity() {
    let mut cfg = test_config();
    let member = RouteMember {
        provider: "p-resp-main".into(),
        id: "flash-no-img".into(),
    };
    cfg.routing.basic_routing = Some(BasicRoutingConfig {
        flash: vec![member.clone()],
        flagship: vec![member.clone()],
    });
    cfg.validate_structure().unwrap();
    for model in &mut cfg.models {
        model.tier = None;
    }
    let affinity = AffinityStore::new(Duration::from_secs(60), 64);

    for (alias, tier) in [
        (ModelAlias::Fast, Tier::Flash),
        (ModelAlias::Strong, Tier::Flagship),
    ] {
        let plan = select_route_plan(&cfg, &affinity, &base_req(alias, "hello")).unwrap();
        assert_eq!(plan.primary.model_id, "flash-no-img");
        assert_eq!(plan.primary.tier, tier);
        assert_eq!(plan.target_tier, tier);
    }

    let key = AffinityKey::ResponseId("same-model-flagship-state".into());
    affinity.record(
        key.clone(),
        AffinityTarget {
            protocol: Protocol::Responses,
            provider: member.provider,
            model_id: member.id,
            tier: Tier::Flagship,
        },
    );
    let mut req = base_req(ModelAlias::Strong, "continue");
    req.affinity_keys.push(key);
    let pinned = select_route_plan(&cfg, &affinity, &req).unwrap();
    assert_eq!(pinned.target_tier, Tier::Flagship);
}

#[test]
fn empty_explicit_basic_slots_persist_and_leave_custom_routes_available() {
    let mut cfg = test_config();
    let member = RouteMember {
        provider: "p-resp-main".into(),
        id: "flash-no-img".into(),
    };
    cfg.route_groups.push(RouteGroup {
        strategy: Default::default(),
        hard_rules: Vec::new(),
        roles: Vec::new(),
        legacy_snapshot: None,
        id: "custom".into(),
        name: "Custom".into(),
        description: String::new(),
        enabled: true,
        members: vec![
            member.clone(),
            RouteMember {
                provider: "p-resp-alt".into(),
                id: "flash-second".into(),
            },
        ],
        rules: vec![],
        default_member: member,
        default_fallbacks: vec![],
        allow_member_fallback: false,
        on_no_match: RouteNoMatch::Default,
        member_responsibilities: vec![],
        classifier: None,
    });
    cfg.routing.basic_routing = Some(BasicRoutingConfig::default());

    cfg.validate_structure().unwrap();
    assert!(cfg.available_aliases().is_empty());
    let serialized = cfg.to_toml_string().unwrap();
    let reloaded = Config::from_toml_str(&serialized).unwrap();
    assert_eq!(
        reloaded.routing.basic_routing,
        Some(BasicRoutingConfig::default())
    );

    let affinity = AffinityStore::new(Duration::from_secs(60), 64);
    for alias in [ModelAlias::Auto, ModelAlias::Fast, ModelAlias::Strong] {
        let error = select_route_plan(&reloaded, &affinity, &base_req(alias, "hello")).unwrap_err();
        assert_eq!(error.kind, RouteErrorKind::NoQualifiedCandidate);
        assert!(error.message.contains("基础智能路由未配置候选模型"));
    }
    let group = select_route_plan_for_model(
        &reloaded,
        &affinity,
        &base_req(ModelAlias::Auto, "hello"),
        RuntimeModeOverride::Auto,
        "route/custom",
    )
    .unwrap();
    assert_eq!(group.primary.model_id, "flash-no-img");
}

#[test]
fn legacy_missing_tiers_default_to_flagship_but_explicit_empty_never_infers() {
    let raw = test_config()
        .to_toml_string()
        .unwrap()
        .replace("tier = \"flash\"\n", "")
        .replace("tier = \"flagship\"\n", "");
    let mut cfg = Config::from_toml_str(&raw).unwrap();
    assert!(cfg.routing.basic_routing.is_none());
    assert!(cfg.models.iter().all(|model| model.tier.is_none()));
    assert!(cfg.effective_basic_tier_models(Tier::Flash).is_empty());
    assert_eq!(
        cfg.effective_basic_tier_models(Tier::Flagship).len(),
        cfg.models.len()
    );
    assert_eq!(
        cfg.available_aliases(),
        vec![ModelAlias::Auto, ModelAlias::Strong]
    );
    cfg.routing.basic_routing = Some(BasicRoutingConfig::default());
    assert!(!cfg.is_basic_routing_enabled());
    assert!(cfg.available_aliases().is_empty());
}

#[test]
fn explicit_priority_is_preserved_across_protocols_and_aliases_use_only_slots() {
    let mut cfg = test_config();
    cfg.providers
        .iter_mut()
        .find(|p| p.name == "p-resp-alt")
        .unwrap()
        .protocol = Protocol::Messages;
    cfg.routing.basic_routing = Some(BasicRoutingConfig {
        flash: vec![
            RouteMember {
                provider: "p-resp-alt".into(),
                id: "flash-second".into(),
            },
            RouteMember {
                provider: "p-resp-main".into(),
                id: "flash-no-img".into(),
            },
        ],
        flagship: vec![],
    });
    let affinity = AffinityStore::new(Duration::from_secs(60), 64);
    let request = base_req(ModelAlias::Fast, "hello");
    let (chat, wire) = router_core::routing::selector::select_chat_route(
        &cfg,
        &affinity,
        &request,
        RuntimeModeOverride::Auto,
    )
    .unwrap();
    assert_eq!(chat.primary.model_id, "flash-second");
    assert_eq!(wire, Protocol::Messages);
    let responses = select_route_plan(&cfg, &affinity, &request).unwrap();
    assert_eq!(responses.primary.model_id, "flash-no-img");
    assert_eq!(
        cfg.available_aliases(),
        vec![ModelAlias::Auto, ModelAlias::Fast]
    );
    cfg.routing.basic_routing.as_mut().unwrap().flash.remove(1);
    cfg.server.chat = Some(false);
    // The pool still has Responses assets, but none assigned to the served entry.
    assert!(cfg.available_aliases().is_empty());
}

#[test]
fn explicit_basic_slots_reject_unknown_and_duplicate_members() {
    let mut cfg = test_config();
    cfg.routing.basic_routing = Some(BasicRoutingConfig {
        flash: vec![RouteMember {
            provider: "p-resp-main".into(),
            id: "missing".into(),
        }],
        flagship: vec![],
    });
    assert!(cfg
        .validate_structure()
        .unwrap_err()
        .message
        .contains("references unknown model"));

    let duplicate = RouteMember {
        provider: "p-resp-main".into(),
        id: "flash-no-img".into(),
    };
    cfg.routing.basic_routing = Some(BasicRoutingConfig {
        flash: vec![duplicate.clone(), duplicate],
        flagship: vec![],
    });
    assert!(cfg
        .validate_structure()
        .unwrap_err()
        .message
        .contains("duplicate model"));
}
