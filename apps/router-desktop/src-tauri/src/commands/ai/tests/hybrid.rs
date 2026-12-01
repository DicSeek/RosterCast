use super::*;
use router_core::config::{
    ClassifierFallback, ClassifierMode, LegacyRouteGroupSnapshot, RoleLocalEvidence,
    RouteClassifierConfig, RouteGroupStrategy, RouteRoleConfig,
};

fn hybrid_request(config: &Config, model: usize) -> AiRouteDraftRequest {
    let mut req = request(config, model);
    req.current_group.strategy = RouteGroupStrategy::HybridV1;
    req
}

#[tokio::test]
async fn hybrid_mock_generates_distinct_hard_rules_roles_on_both_supported_wires() {
    for messages_wire in [false, true] {
        let (mut cfg, secrets, mock) = fixture("mock-ai-normal").await;
        if messages_wire {
            let mut assistant = cfg.models[2].clone();
            assistant.id = "mock-ai-normal-messages".into();
            cfg.models.push(assistant);
        }
        let model = cfg.models.len() - 1;
        let req = hybrid_request(&cfg, model);
        let before = cfg.clone();
        let generated = generate_route_group_draft_with_config(&cfg, &secrets, req.clone())
            .await
            .unwrap();
        assert!(generated.group.hard_rules.is_empty());
        assert_eq!(generated.group.roles.len(), 2);
        assert_eq!(
            generated.group.roles[0].evidence.builtin_template,
            Some(router_core::config::RoleBuiltinTemplate::EngineeringAnalysis)
        );
        assert_eq!(generated.group.roles[0].positive_examples.len(), 1);
        assert_eq!(generated.group.roles[0].negative_examples.len(), 1);
        assert_eq!(generated.group.on_no_match, RouteNoMatch::Reject);
        assert!(generated
            .warnings
            .iter()
            .any(|w| w == "MOCK_WARNING_PRESERVED"));
        assert_eq!(cfg, before, "draft generation must not mutate the config");
        let prompt = build_prompt(&cfg, &req);
        let payload: Value = serde_json::from_str(prompt.lines().nth(1).unwrap()).unwrap();
        assert_eq!(payload["strategy"], "hybrid_v1");
        assert!(payload.get("legacy_snapshot").is_none());
        assert!(!payload.to_string().contains("base_url"));
        assert_eq!(
            cfg.provider_by_name(&req.orchestrator.provider)
                .unwrap()
                .protocol,
            if messages_wire {
                Protocol::Messages
            } else {
                Protocol::Responses
            }
        );
        mock.stop().await;
    }
}

#[tokio::test]
async fn hybrid_mock_drops_fabricated_members_and_reports_it() {
    for mode in ["mock-ai-fabricated", "mock-ai-fabricated-fallback"] {
        let (cfg, secrets, mock) = fixture(mode).await;
        let req = hybrid_request(&cfg, cfg.models.len() - 1);
        let generated = generate_route_group_draft_with_config(&cfg, &secrets, req.clone())
            .await
            .unwrap();
        assert_eq!(generated.group.members, req.members);
        assert_eq!(generated.group.roles.len(), 2);
        assert!(generated.group.hard_rules.is_empty());
        assert!(req.members.contains(&generated.group.default_member));
        assert!(!generated.group.allow_member_fallback);
        assert!(generated
            .warnings
            .iter()
            .any(|warning| warning.contains("编造/未选定")));
        if mode.ends_with("fallback") {
            assert_eq!(generated.group.default_fallbacks, [req.members[1].clone()]);
            assert_eq!(
                generated.group.roles[0].fallback_members,
                [req.members[1].clone()]
            );
            assert!(generated
                .warnings
                .iter()
                .any(|warning| warning.contains("备选成员")));
        } else {
            assert!(generated.group.default_fallbacks.is_empty());
        }
        mock.stop().await;
    }
}

#[tokio::test]
async fn hybrid_mock_keeps_unrepresentable_role_undecided_with_boundary_warning() {
    let (cfg, secrets, mock) = fixture("mock-ai-weak").await;
    let req = hybrid_request(&cfg, cfg.models.len() - 1);
    let generated = generate_route_group_draft_with_config(&cfg, &secrets, req)
        .await
        .unwrap();
    assert_eq!(
        generated.group.roles[0].evidence,
        RoleLocalEvidence::default()
    );
    let warning = generated
        .warnings
        .iter()
        .find(|w| w.contains("缺乏可靠本地证据"))
        .unwrap();
    assert!(warning.contains("写数据库迁移脚本 / 写关于数据库的诗"));
    assert!(warning.contains("on_no_match"));
    assert!(generated
        .warnings
        .iter()
        .any(|w| w == "MOCK_WARNING_PRESERVED"));
    mock.stop().await;
}

#[tokio::test]
async fn hybrid_mock_rejects_broad_keywords_and_blanket_difficulty_rules() {
    for mode in [
        "mock-ai-broad-write",
        "mock-ai-broad-analysis",
        "mock-ai-broad-fast",
        "mock-ai-difficulty",
    ] {
        let (cfg, secrets, mock) = fixture(mode).await;
        let mut req = hybrid_request(&cfg, cfg.models.len() - 1);
        req.description = "PRIVATE_HYBRID_DESCRIPTION_SENTINEL".into();
        let error = generate_route_group_draft_with_config(&cfg, &secrets, req)
            .await
            .unwrap_err();
        assert!(
            error.contains("硬规则") || error.contains("难度"),
            "{mode}: {error}"
        );
        assert!(!error.contains("PRIVATE_HYBRID_DESCRIPTION_SENTINEL"));
        mock.stop().await;
    }
}

#[derive(Clone)]
struct Capture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
impl std::io::Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
    type Writer = Self;
    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

#[tokio::test]
async fn hybrid_structure_errors_do_not_echo_description_or_log_payload() {
    use tracing::instrument::WithSubscriber;
    let bytes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(Capture(bytes.clone()))
        .finish();
    async {
        tracing::info!("hybrid_privacy_capture_active");
        for mode in [
            "mock-ai-private-shape",
            "mock-ai-private-json",
            "mock-ai-4xx",
            "mock-ai-5xx",
            "mock-ai-non-json",
        ] {
            let (cfg, secrets, mock) = fixture(mode).await;
            let mut req = hybrid_request(&cfg, cfg.models.len() - 1);
            req.description = "PRIVATE_HYBRID_DESCRIPTION_SENTINEL".into();
            let error = generate_route_group_draft_with_config(&cfg, &secrets, req)
                .await
                .unwrap_err();
            assert!(
                !error.contains("PRIVATE_HYBRID_DESCRIPTION_SENTINEL"),
                "{error}"
            );
            assert!(!error.contains(&"x".repeat(64)), "{error}");
            mock.stop().await;
        }
    }
    .with_subscriber(subscriber)
    .await;
    let log = String::from_utf8(bytes.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("hybrid_privacy_capture_active"),
        "log capture must be active"
    );
    assert!(!log.contains("PRIVATE_HYBRID_DESCRIPTION_SENTINEL"));
}

#[tokio::test]
async fn hybrid_invalid_existing_structure_is_rejected_before_secret_lookup() {
    struct NoSecrets;
    impl SecretProvider for NoSecrets {
        fn get_secret(&self, _: &str) -> Option<SecretString> {
            panic!("invalid Hybrid structure must fail before credentials or network");
        }
    }
    let cfg = crate::storage::default_starter_config();
    let mut req = hybrid_request(&cfg, 0);
    req.current_group.roles = vec![RouteRoleConfig {
        id: "broken".into(),
        name: "Broken".into(),
        description: None,
        target: req.members[0].clone(),
        fallback_members: vec![],
        evidence: router_core::config::RoleLocalEvidence {
            deliverables: vec!["x".repeat(257)],
            ..Default::default()
        },
        positive_examples: vec![],
        negative_examples: vec![],
    }];
    let error = generate_route_group_draft_with_config(&cfg, &NoSecrets, req)
        .await
        .unwrap_err();
    assert!(error.contains("结构校验"));
    assert!(!error.contains(&"x".repeat(64)));
}

#[tokio::test]
async fn hybrid_draft_preserves_classifier_consent_snapshot_and_fallback_switch() {
    let (cfg, secrets, mock) = fixture("mock-ai-normal").await;
    let mut req = hybrid_request(&cfg, cfg.models.len() - 1);
    req.current_group.classifier = Some(RouteClassifierConfig {
        enabled: false,
        model: req.members[1].clone(),
        mode: ClassifierMode::BeforeRules,
        timeout_ms: 2500,
        max_input_chars: 1200,
        on_error: ClassifierFallback::Reject,
        include_member_responsibilities: false,
    });
    req.current_group.allow_member_fallback = true;
    let mut legacy = req.current_group.clone();
    legacy.strategy = RouteGroupStrategy::Legacy;
    let snapshot = Some(Box::new(LegacyRouteGroupSnapshot::from(&legacy)));
    req.current_group.legacy_snapshot = snapshot.clone();
    let generated = generate_route_group_draft_with_config(&cfg, &secrets, req)
        .await
        .unwrap();
    assert_eq!(generated.group.classifier, legacy.classifier);
    assert_eq!(generated.group.legacy_snapshot, snapshot);
    assert!(generated.group.allow_member_fallback);
    mock.stop().await;
}
