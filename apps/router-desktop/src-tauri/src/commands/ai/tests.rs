use super::*;

#[path = "tests/hybrid.rs"]
mod hybrid_tests;
use crate::mock_server::{build_mock_config, build_mock_secrets, MockServerManager};
use router_core::config::{
    RouteCondition, RouteDifficulty, RouteMatchMode, RouteNoMatch, RouteRule,
};
use router_core::secrets::MapSecretProvider;

fn request(config: &Config, model: usize) -> AiRouteDraftRequest {
    let members: Vec<_> = config.models[..2]
        .iter()
        .map(|m| RouteMember {
            provider: m.provider.clone(),
            id: m.id.clone(),
        })
        .collect();
    AiRouteDraftRequest {
        description: "翻译交给 A".into(),
        members: members.clone(),
        orchestrator: RouteMember {
            provider: config.models[model].provider.clone(),
            id: config.models[model].id.clone(),
        },
        current_group: RouteGroup {
            strategy: Default::default(),
            hard_rules: Vec::new(),
            roles: Vec::new(),
            legacy_snapshot: None,
            id: "work".into(),
            name: "Work".into(),
            description: "旧描述".into(),
            enabled: true,
            members: members.clone(),
            rules: vec![],
            default_member: members[0].clone(),
            default_fallbacks: Vec::new(),
            allow_member_fallback: false,
            on_no_match: RouteNoMatch::Default,
            member_responsibilities: vec![],
            classifier: None,
        },
    }
}

async fn fixture(mode: &str) -> (Config, MapSecretProvider, MockServerManager) {
    let mock = MockServerManager::default();
    let addr = mock.ensure_started().await.unwrap();
    let mut cfg = build_mock_config("127.0.0.1:0".into(), addr);
    let mut assistant = cfg.models[0].clone();
    assistant.id = mode.into();
    cfg.models.push(assistant);
    (cfg, MapSecretProvider::new(build_mock_secrets()), mock)
}

#[tokio::test]
async fn normal_both_wires_and_edit_use_current_rules_without_persisting() {
    let (cfg, secrets, mock) = fixture("mock-ai-normal").await;
    for assistant_index in [0, 2] {
        let before = cfg.clone();
        let req = request(&cfg, assistant_index);
        let draft = generate_route_group_draft_with_config(&cfg, &secrets, req.clone())
            .await
            .unwrap();
        assert!(draft.warnings.is_empty());
        assert_eq!(draft.group.member_responsibilities.len(), 2);
        assert_eq!(draft.group.description, req.description);
        assert_eq!(draft.group.id, "work");
        assert_eq!(cfg, before, "generation must not mutate the configuration");
        let mut edit = req;
        edit.current_group = draft.group.clone();
        edit.description = "把翻译改给 B".into();
        let prompt = build_prompt(&cfg, &edit);
        assert!(prompt.contains("translation"));
        assert!(!prompt.contains("旧描述"));
        assert!(!prompt.contains("base_url"));
        let edited = generate_route_group_draft_with_config(&cfg, &secrets, edit.clone())
            .await
            .unwrap();
        assert_eq!(edited.group.rules[0].target, edit.members[1]);
        assert_eq!(draft.group.rules[0].target, edit.members[0]);
    }
    mock.stop().await;
}

#[tokio::test]
async fn fabricated_members_are_removed_and_visible() {
    let (cfg, secrets, mock) = fixture("mock-ai-fabricated").await;
    let req = request(&cfg, cfg.models.len() - 1);
    let draft = generate_route_group_draft_with_config(&cfg, &secrets, req.clone())
        .await
        .unwrap();
    assert_eq!(draft.group.members, req.members);
    assert_eq!(draft.group.rules.len(), 1);
    assert_eq!(draft.group.member_responsibilities.len(), 2);
    assert!(draft.warnings.iter().any(|w| w.contains("编造")));
    mock.stop().await;
}

#[tokio::test]
async fn mock_errors_are_bounded_private_and_do_not_retry() {
    for (mode, expected) in [
        ("mock-ai-non-json", "JSON 解析失败"),
        ("mock-ai-4xx", "HTTP 400"),
        ("mock-ai-5xx", "HTTP 500"),
        ("mock-ai-timeout", "超时"),
    ] {
        let (mut cfg, secrets, mock) = fixture(mode).await;
        if mode.ends_with("timeout") {
            cfg.server.request_timeout_ms = 20;
        }
        let mut req = request(&cfg, cfg.models.len() - 1);
        req.description = "PRIVATE_DESCRIPTION_SENTINEL".into();
        let error = generate_route_group_draft_with_config(&cfg, &secrets, req)
            .await
            .unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert!(!error.contains("PRIVATE_DESCRIPTION_SENTINEL"));
        mock.stop().await;
    }
}

#[tokio::test]
async fn non_streaming_generation_uses_request_deadline_not_gateway_first_byte_timeout() {
    let (mut cfg, secrets, mock) = fixture("mock-ai-timeout").await;
    // The mock delays headers for 250ms. A 1ms gateway first-byte timeout must
    // not terminate this non-streaming control-plane request.
    cfg.server.first_byte_timeout_ms = 1;
    cfg.server.request_timeout_ms = 2_000;
    let draft =
        generate_route_group_draft_with_config(&cfg, &secrets, request(&cfg, cfg.models.len() - 1))
            .await
            .unwrap();
    assert_eq!(draft.group.id, "work");
    assert_eq!(GENERATION_TIMEOUT, Duration::from_secs(300));
    mock.stop().await;
}

#[tokio::test]
async fn invalid_group_id_is_rejected_before_secret_lookup_or_upstream_request() {
    struct NoSecrets;
    impl SecretProvider for NoSecrets {
        fn get_secret(&self, _: &str) -> Option<SecretString> {
            panic!("invalid group ID must be checked before credentials/network");
        }
    }
    let cfg = crate::storage::default_starter_config();
    for id in [
        String::new(),
        "Bad_Id".into(),
        "work group".into(),
        "中文".into(),
        "a".repeat(65),
    ] {
        let mut req = request(&cfg, 0);
        req.current_group.id = id;
        let error = generate_route_group_draft_with_config(&cfg, &NoSecrets, req)
            .await
            .unwrap_err();
        assert!(error.contains("组 ID"), "{error}");
        assert!(!error.contains("AI 草案未通过规则校验"));
    }
    for id in ["a".to_string(), "work-123".into(), "a".repeat(64)] {
        let mut req = request(&cfg, 0);
        req.current_group.id = id;
        assert!(validate_request(&cfg, &req).is_ok());
    }
}

fn content(req: &AiRouteDraftRequest) -> DraftContent {
    DraftContent {
        rules: vec![RouteRule {
            id: "translate".into(),
            name: "翻译".into(),
            match_mode: RouteMatchMode::Any,
            conditions: vec![RouteCondition::Keywords {
                keywords: vec!["翻译".into()],
            }],
            target: req.members[0].clone(),
            fallback_members: Vec::new(),
        }],
        default_member: req.members[0].clone(),
        default_fallbacks: Vec::new(),
        on_no_match: RouteNoMatch::Default,
        member_responsibilities: req
            .members
            .iter()
            .map(|member| MemberResponsibility {
                member: member.clone(),
                responsibility: "说明".into(),
            })
            .collect(),
    }
}

#[test]
fn difficulty_conditions_are_documented_and_validated() {
    let config = crate::storage::default_starter_config();
    let req = request(&config, 0);
    let prompt = build_prompt(&config, &req);
    assert!(prompt.contains("difficulty"));
    assert!(prompt.contains("simple 对应 Flash，complex 对应旗舰"));

    let simple: RouteCondition =
        serde_json::from_value(json!({"type":"difficulty","difficulty":"simple"})).unwrap();
    assert_eq!(
        simple,
        RouteCondition::Difficulty {
            difficulty: RouteDifficulty::Simple
        }
    );
    assert!(serde_json::from_value::<RouteCondition>(
        json!({"type":"difficulty","difficulty":"medium"})
    )
    .is_err());

    let mut body = content(&req);
    body.rules[0].conditions = vec![simple];
    assert!(finalize_draft(&config, &req, body).is_ok());
}

#[tokio::test]
async fn strict_shape_limits_apply_before_fabrication_filtering() {
    let (cfg, _, mock) = fixture("mock-ai-normal").await;
    let req = request(&cfg, 0);
    for kind in 0..6 {
        let mut body = content(&req);
        match kind {
            0 => {
                body.rules = (0..65)
                    .map(|i| {
                        let mut rule = body.rules[0].clone();
                        rule.id = format!("rule-{i}");
                        rule.target.id = "invented".into();
                        rule
                    })
                    .collect();
            }
            1 => body.rules[0].conditions = vec![RouteCondition::HasImages; 17],
            2 => {
                body.rules[0].conditions = vec![RouteCondition::Keywords {
                    keywords: vec!["word".into(); 65],
                }]
            }
            3 => {
                body.rules[0].conditions = vec![RouteCondition::Keywords {
                    keywords: vec!["中".repeat(257)],
                }]
            }
            4 => {
                body.rules[0].conditions = vec![RouteCondition::InputLength {
                    min: Some(4),
                    max: Some(3),
                }]
            }
            _ => body.rules[0].conditions = vec![],
        }
        assert!(
            finalize_draft(&cfg, &req, body).is_err(),
            "invalid case {kind} accepted"
        );
    }
    let value = serde_json::to_value(content(&req)).unwrap();
    for mutate in 0..3 {
        let mut invalid = value.clone();
        match mutate {
            0 => invalid["rules"][0]["conditions"][0] = json!({"type":"regex","pattern":".*"}),
            1 => invalid["extra"] = json!("PRIVATE_RAW_RESPONSE"),
            _ => invalid["rules"][0]["priority"] = json!(1),
        }
        assert!(serde_json::from_value::<DraftContent>(invalid).is_err());
    }
    assert!(parse_draft_content(&format!("```json\n{value}\n```")).is_ok());
    let mut invalid = content(&req);
    invalid.default_member.id = "invented".into();
    let fallback = finalize_draft(&cfg, &req, invalid).unwrap();
    assert_eq!(
        fallback.group.default_member,
        req.current_group.default_member
    );
    assert!(fallback
        .warnings
        .iter()
        .any(|warning| warning.contains("默认成员")));
    mock.stop().await;
}

#[test]
fn accepts_only_one_outer_fence_and_no_explanation_or_json_repairs() {
    let cfg = crate::storage::default_starter_config();
    let req = request(&cfg, 0);
    let json = serde_json::to_string(&content(&req)).unwrap();
    for text in [
        format!(" \n{json}\t"),
        format!(" \n```json\n{json}\n``` \n"),
        format!("```\n{json}\n```"),
        format!("```json\r\n{json}\r\n```"),
    ] {
        assert!(parse_draft_content(&text).is_ok());
    }
    for text in [
        format!("说明\n```json\n{json}\n```"),
        format!("```json\n{json}\n```\n说明"),
        format!("```json\n```json\n{json}\n```\n```"),
        format!("```javascript\n{json}\n```"),
        format!("```json\n{json}\n```\n```\n{json}\n```"),
        "```json\n{broken}\n```".into(),
        format!("{json}\n说明"),
    ] {
        assert!(parse_draft_content(&text).is_err());
    }
}

#[test]
fn missing_responsibilities_warn_but_partial_structure_is_valid() {
    let cfg = crate::storage::default_starter_config();
    let req = request(&cfg, 0);
    let mut body = content(&req);
    body.member_responsibilities.truncate(1);
    let draft = finalize_draft(&cfg, &req, body).unwrap();
    assert_eq!(draft.group.member_responsibilities.len(), 1);
    assert!(draft.warnings.iter().any(|warning| warning
        == &format!(
            "AI 未提供以下成员的职责说明，请在采用后手动补充：{}/{}",
            req.members[1].provider, req.members[1].id
        )));
    let mut candidate = cfg;
    candidate.route_groups = vec![draft.group];
    candidate.validate_structure().unwrap();
}

#[tokio::test]
async fn empty_rules_allow_changed_members_and_use_selected_initial_default() {
    let (cfg, secrets, mock) = fixture("mock-ai-normal").await;
    let mut req = request(&cfg, cfg.models.len() - 1);
    let removed = req.current_group.default_member.clone();
    req.members = cfg.models[1..3]
        .iter()
        .map(|model| RouteMember {
            provider: model.provider.clone(),
            id: model.id.clone(),
        })
        .collect();
    let prompt = build_prompt(&cfg, &req);
    assert!(prompt.contains("首次生成"));
    assert!(!prompt.contains("保留与描述无关的当前规则"));
    let draft = generate_route_group_draft_with_config(&cfg, &secrets, req.clone())
        .await
        .unwrap();
    assert_eq!(draft.group.default_member, req.members[0]);
    assert!(!draft.group.members.contains(&removed));

    // An invented AI default must use the same valid baseline, not the stale one.
    let mut body = content(&req);
    body.default_member = removed.clone();
    assert_eq!(
        finalize_draft(&cfg, &req, body)
            .unwrap()
            .group
            .default_member,
        req.members[0]
    );
    req.current_group.rules = content(&req).rules;
    assert!(validate_request(&cfg, &req).is_err());
    req.current_group.default_member = req.members[0].clone();
    req.current_group.rules[0].target = removed;
    assert!(validate_request(&cfg, &req).is_err());
    mock.stop().await;
}

#[tokio::test]
async fn draft_preview_then_explicit_apply_roundtrips_and_reloads() {
    use crate::commands::config::save_and_reload_config_inner;
    use crate::keyring_store::DesktopSecretProvider;
    use crate::storage::{save_config_atomic, AppSettings};
    use router_core::config::SecretSource;
    use router_core::controller::GatewayController;
    use router_core::routing::PreviewRouteInput;
    use std::sync::{Arc, RwLock};
    let (mut cfg, _, mock) = fixture("mock-ai-normal").await;
    let suffix = format!(
        "{}_{}",
        std::process::id(),
        cfg.providers[0]
            .base_url
            .split(':')
            .nth(2)
            .unwrap()
            .replace('/', "_")
    );
    let root = std::env::temp_dir().join(format!("mr-ai-acceptance-{suffix}"));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("config.toml");
    cfg.server.token_env = format!("MR_AI_TOKEN_{suffix}");
    cfg.server.token_source = SecretSource::Env;
    std::env::set_var(&cfg.server.token_env, "ai-test-local-only");
    for (i, provider) in cfg.providers.iter_mut().enumerate() {
        provider.api_key_env = format!("MR_AI_KEY_{suffix}_{i}");
        provider.secret_source = SecretSource::Env;
        std::env::set_var(&provider.api_key_env, crate::mock_server::MOCK_UPSTREAM_KEY);
    }
    save_config_atomic(&path, &cfg).unwrap();
    let disk_before = std::fs::read(&path).unwrap();
    let state = DesktopState {
        controller: Arc::new(GatewayController::new(cfg.clone())),
        secrets: Arc::new(DesktopSecretProvider::new()),
        mock_server: Arc::new(MockServerManager::default()),
        settings: RwLock::new(AppSettings::default()),
        config_load_warning: RwLock::new(None),
        config_corrupt_backup: RwLock::new(None),
        client_detection_cache: RwLock::new(None),
    };
    let result =
        generate_route_group_draft_with_config(&cfg, state.secrets.as_ref(), request(&cfg, 0))
            .await
            .unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), disk_before);
    assert_eq!(state.controller.config_snapshot(), cfg);
    assert_eq!(state.controller.telemetry().summary().total_requests, 0);
    let mut candidate = cfg.clone();
    candidate.route_groups = vec![result.group.clone()];
    let preview = router_core::routing::selector::preview_route_decision(
        &candidate,
        &router_core::affinity::AffinityStore::new(Duration::from_secs(60), 64),
        router_core::routing::RuntimeModeOverride::Auto,
        &PreviewRouteInput {
            inbound: None,
            protocol: Some(Protocol::Responses),
            requested_model: "route/work".into(),
            user_text: "请翻译".into(),
            prior_user_texts: vec![],
            simulate_tool_error: false,
            require_images: false,
            require_structured_output: false,
            estimated_input_tokens: None,
        },
    );
    assert!(preview.ok);
    assert_eq!(preview.matched_rule.as_deref(), Some("translation"));
    assert_eq!(std::fs::read(&path).unwrap(), disk_before);
    save_and_reload_config_inner(&state, candidate.clone(), &path)
        .await
        .unwrap();
    assert_eq!(Config::from_file(&path).unwrap(), candidate);
    assert_eq!(state.controller.config_snapshot(), candidate);
    // Reopening the controller retains the confirmed group and responsibilities.
    let reopened = GatewayController::new(Config::from_file(&path).unwrap());
    assert_eq!(
        reopened.config_snapshot().route_groups[0]
            .member_responsibilities
            .len(),
        2
    );
    for p in &cfg.providers {
        std::env::remove_var(&p.api_key_env);
    }
    std::env::remove_var(&cfg.server.token_env);
    std::fs::remove_dir_all(root).unwrap();
    mock.stop().await;
}

#[test]
fn optional_draft_fallbacks_filter_fabrications_without_enabling_fallback() {
    let cfg = crate::storage::default_starter_config();
    let req = request(&cfg, 0);
    let mut value = serde_json::to_value(content(&req)).unwrap();
    value.as_object_mut().unwrap().remove("default_fallbacks");
    value["rules"][0]
        .as_object_mut()
        .unwrap()
        .remove("fallback_members");
    let legacy = parse_draft_content(&value.to_string()).unwrap();
    assert!(legacy.default_fallbacks.is_empty());
    assert!(legacy.rules[0].fallback_members.is_empty());
    let fabricated = RouteMember {
        provider: "invented".into(),
        id: "invented".into(),
    };
    value["default_fallbacks"] = json!([fabricated, req.members[1]]);
    value["rules"][0]["fallback_members"] = json!([fabricated, req.members[1]]);
    let draft =
        finalize_draft(&cfg, &req, parse_draft_content(&value.to_string()).unwrap()).unwrap();
    assert_eq!(draft.group.default_fallbacks, [req.members[1].clone()]);
    assert_eq!(
        draft.group.rules[0].fallback_members,
        [req.members[1].clone()]
    );
    assert!(
        !draft.group.allow_member_fallback,
        "AI must never silently enable fallback"
    );
    assert!(draft.warnings.iter().any(|w| w.contains("备选成员")));
    let mut enabled = req.clone();
    enabled.current_group.allow_member_fallback = true;
    assert!(
        finalize_draft(&cfg, &enabled, content(&enabled))
            .unwrap()
            .group
            .allow_member_fallback
    );
    for case in 0..4 {
        let mut body = content(&req);
        match case {
            0 => body.default_fallbacks = vec![fabricated.clone(); 9],
            1 => body.rules[0].fallback_members = vec![fabricated.clone(); 9],
            2 => body.default_fallbacks = vec![req.members[0].clone()],
            _ => body.rules[0].fallback_members = vec![req.members[1].clone(); 2],
        }
        assert!(
            finalize_draft(&cfg, &req, body).is_err(),
            "invalid fallback case {case}"
        );
    }
}
