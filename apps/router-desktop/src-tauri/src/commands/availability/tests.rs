use super::*;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{routing::post, Json, Router};
use router_core::config::SecretSource;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

const KEY: &str = "probe-secret-sentinel";

struct TestSecrets;
impl SecretProvider for TestSecrets {
    fn get_secret(&self, _: &str) -> Option<SecretString> {
        panic!("must respect secret_source")
    }
    fn get_secret_with_source(&self, name: &str, source: SecretSource) -> Option<SecretString> {
        assert_eq!(name, "PROBE_KEY");
        assert_eq!(source, SecretSource::Keyring);
        Some(SecretString::new(KEY))
    }
}

struct Fixture {
    config: Config,
    calls: Arc<AtomicUsize>,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn fixture(protocol: Protocol) -> Fixture {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let app = Router::new()
        .route("/v1/responses", post(probe))
        .route("/v1/messages", post(probe));
    let app = app.layer(axum::middleware::from_fn(
        move |req, next: axum::middleware::Next| {
            count.fetch_add(1, Ordering::SeqCst);
            async move { next.run(req).await }
        },
    ));
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let mut config = crate::mock_server::build_mock_config("127.0.0.1:0".into(), addr);
    let mut provider = config.providers[if protocol == Protocol::Responses {
        0
    } else {
        1
    }]
    .clone();
    provider.api_key_env = "PROBE_KEY".into();
    provider.secret_source = SecretSource::Keyring;
    provider.default_anthropic_version = None;
    config.providers = vec![provider];
    Fixture {
        config,
        calls,
        server,
    }
}

async fn probe(uri: Uri, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let messages = uri.path().ends_with("messages");
    let auth = if messages {
        headers["x-api-key"].to_str().unwrap().to_string()
    } else {
        headers["authorization"]
            .to_str()
            .unwrap()
            .strip_prefix("Bearer ")
            .unwrap()
            .to_string()
    };
    assert_eq!(body["stream"], false);
    if messages {
        assert_eq!(headers["anthropic-version"], "2023-06-01");
        assert_eq!(body["system"], INSTRUCTION);
        assert_eq!(body["messages"][0]["content"], INPUT);
        assert_eq!(body["max_tokens"], 64);
    } else {
        assert_eq!(body["instructions"], INSTRUCTION);
        assert_eq!(body["input"], INPUT);
        assert_eq!(body["max_output_tokens"], 64);
        assert_eq!(body["store"], false);
    }
    let model = body["model"].as_str().unwrap();
    if model == "timeout" {
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    if model == "4xx" || model == "5xx" {
        return (
            if model == "4xx" {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            },
            Json(json!({"error":{"message":auth}})),
        )
            .into_response();
    }
    if model == "invalid-json" {
        return "not JSON".into_response();
    }
    let text = match model {
        "non-ok" => "relay refused the request".to_string(),
        "echo-key" => format!("{} {auth}", "中".repeat(155)),
        "inline" => {
            assert_eq!(auth, "unsaved-test-key");
            "OK".into()
        }
        _ => {
            assert_eq!(auth, KEY);
            " \n!oK。 \n".into()
        }
    };
    Json(if messages {
        json!({"type":"message","stop_reason":if model == "incomplete" {"max_tokens"} else {"end_turn"},
            "content":[{"type":"text","text":text}]})
    } else {
        json!({"status":if model == "incomplete" {"incomplete"} else {"completed"},
            "output":[{"type":"message","content":[{"type":"output_text","text":text}]}]})
    }).into_response()
}

#[tokio::test]
async fn both_protocols_require_complete_ok_not_just_http_200() {
    for protocol in [Protocol::Responses, Protocol::Messages] {
        let f = fixture(protocol).await;
        for (model, expected, reason) in [
            ("ok", true, "完整回复 OK"),
            ("non-ok", false, "未按要求回复 OK"),
            ("incomplete", false, "未完成"),
            ("4xx", false, "HTTP 401"),
            ("5xx", false, "HTTP 500"),
            ("invalid-json", false, "不是有效 JSON"),
            ("echo-key", false, "未按要求回复 OK"),
        ] {
            let result = test_model_availability_with_config(
                &f.config,
                &TestSecrets,
                &f.config.providers[0],
                model,
                None,
            )
            .await;
            assert_eq!(result.ok, expected, "{model}: {result:?}");
            assert!(result.message.contains(reason), "{result:?}");
            assert!(!serde_json::to_string(&result).unwrap().contains(KEY));
            if let Some(preview) = &result.reply_preview {
                assert!(preview.chars().count() <= 161);
            }
            if model == "non-ok" {
                assert!(result.reply_preview.unwrap().contains("refused"));
            }
        }
        assert_eq!(f.calls.load(Ordering::SeqCst), 7, "must never retry");
    }
}

#[tokio::test]
async fn inline_key_overrides_store_and_blank_key_falls_back() {
    let f = fixture(Protocol::Responses).await;
    for (model, key) in [
        ("inline", Some("  unsaved-test-key  ")),
        ("ok", Some("  ")),
        ("ok", None),
    ] {
        let result = test_model_availability_with_config(
            &f.config,
            &TestSecrets,
            &f.config.providers[0],
            model,
            key,
        )
        .await;
        assert!(result.ok, "{result:?}");
        assert!(!serde_json::to_string(&result)
            .unwrap()
            .contains("unsaved-test-key"));
    }
}

#[tokio::test]
async fn timeout_is_unavailable_and_reports_elapsed_time_without_retry() {
    let mut f = fixture(Protocol::Messages).await;
    f.config.server.request_timeout_ms = 20;
    let result = test_model_availability_with_config(
        &f.config,
        &TestSecrets,
        &f.config.providers[0],
        "timeout",
        None,
    )
    .await;
    assert!(!result.ok);
    assert!(result.message.contains("超时"), "{result:?}");
    assert!(
        result.latency_ms >= 15 && result.latency_ms < 1000,
        "{result:?}"
    );
    assert_eq!(f.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn invalid_model_or_url_is_rejected_before_network_and_never_echoes_credentials() {
    let f = fixture(Protocol::Responses).await;
    let provider = &f.config.providers[0];
    let result =
        test_model_availability_with_config(&f.config, &TestSecrets, provider, "  ", None).await;
    assert!(!result.ok && result.message.contains("模型 ID"));
    let mut invalid = provider.clone();
    invalid.base_url = format!("invalid:{KEY}");
    let result =
        test_model_availability_with_config(&f.config, &TestSecrets, &invalid, "ok", None).await;
    assert!(!result.ok && result.message.contains("地址无效"));
    assert!(!serde_json::to_string(&result).unwrap().contains(KEY));
    assert_eq!(f.calls.load(Ordering::SeqCst), 0);
}
