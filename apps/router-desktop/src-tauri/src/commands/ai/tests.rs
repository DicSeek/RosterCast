use super::*;

#[path = "tests/hybrid.rs"]
mod hybrid_tests;
use crate::mock_server::{build_mock_config, build_mock_secrets, MockServerManager};
use router_core::config::RouteNoMatch;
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
            hard_rules: Vec::new(),
            roles: Vec::new(),
            id: "work".into(),
            name: "Work".into(),
            description: "旧描述".into(),
            enabled: true,
            members: members.clone(),
            default_member: members[0].clone(),
            default_fallbacks: Vec::new(),
            allow_member_fallback: false,
            on_no_match: RouteNoMatch::Default,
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
