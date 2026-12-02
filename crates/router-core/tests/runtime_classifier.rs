//! All upstreams bind loopback ephemeral ports; no environment/keyring/client files.
#[path = "runtime_classifier/hybrid_runtime.rs"]
mod hybrid_runtime;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use reqwest::Client;
use serde_json::{json, Value};
use tokio::net::TcpListener;

use router_core::config::{
    ClassifierFallback, Config, Protocol, RouteClassifierConfig, RouteCondition, RouteDifficulty,
    RouteGroup, RouteMatchMode, RouteMember, RouteNoMatch, RouteRule, Tier,
};
use router_core::controller::GatewayController;
use router_core::routing::{PreviewInbound, PreviewRouteInput};
use router_core::secrets::MapSecretProvider;

const TOKEN: &str = "CLASSIFIER_LOCAL_TEST_ONLY";
const PROMPT: &str = "PRIVATE_LATEST_USER_SENTINEL";
const RAW: &str = "PRIVATE_CLASSIFIER_RESPONSE_SENTINEL";
const PATHS: [&str; 3] = ["/v1/responses", "/v1/messages", "/v1/chat/completions"];

#[derive(Clone)]
struct LogWriter(Arc<Mutex<Vec<u8>>>);
impl Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogWriter {
    type Writer = Self;
    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}
fn logs() -> Arc<Mutex<Vec<u8>>> {
    static LOGS: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    LOGS.get_or_init(|| {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .with_writer(LogWriter(bytes.clone()))
            .try_init()
            .expect("test binary owns its log subscriber");
        tracing::debug!("classifier_test_capture_active");
        bytes
    })
    .clone()
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
struct Call {
    path: &'static str,
    headers: HeaderMap,
    body: Value,
}
#[derive(Clone)]
struct Reply {
    text: String,
    status: StatusCode,
    delay: Duration,
    envelope: Option<Value>,
}
impl Default for Reply {
    fn default() -> Self {
        Self {
            text: json!({"member": member("p", "large")}).to_string(),
            status: StatusCode::OK,
            delay: Duration::ZERO,
            envelope: None,
        }
    }
}
#[derive(Default)]
struct MockState {
    calls: Mutex<Vec<Call>>,
    reply: Mutex<Reply>,
}
struct Mock {
    address: SocketAddr,
    state: Arc<MockState>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Mock {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Mock {
    async fn new() -> Self {
        logs();
        let state = Arc::new(MockState::default());
        let app = Router::new()
            .route("/v1/responses", post(responses))
            .route("/v1/messages", post(messages))
            .with_state(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            address,
            state,
            task,
        }
    }
    fn classifier_calls(&self) -> Vec<Call> {
        self.state
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.body["model"] == "judge")
            .cloned()
            .collect()
    }
    fn task_models(&self) -> Vec<String> {
        self.state
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.body["model"] != "judge")
            .map(|call| call.body["model"].as_str().unwrap().to_string())
            .collect()
    }
}
async fn responses(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    respond(state, headers, body, "/v1/responses").await
}
async fn messages(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    respond(state, headers, body, "/v1/messages").await
}
async fn respond(
    state: Arc<MockState>,
    headers: HeaderMap,
    body: Value,
    path: &'static str,
) -> Response {
    let id = {
        let mut calls = state.calls.lock().unwrap();
        calls.push(Call {
            path,
            headers,
            body: body.clone(),
        });
        format!("mock-{}", calls.len())
    };
    let judge = body["model"] == "judge";
    let reply = if judge {
        state.reply.lock().unwrap().clone()
    } else {
        Reply::default()
    };
    if !reply.delay.is_zero() {
        tokio::time::sleep(reply.delay).await;
    }
    if !reply.status.is_success() {
        return (reply.status, format!("{RAW}: {PROMPT}")).into_response();
    }
    if let Some(envelope) = reply.envelope {
        return Json(envelope).into_response();
    }
    let text = if judge {
        reply.text
    } else {
        "offline task result".into()
    };
    if path == "/v1/messages" {
        Json(
            json!({"id": id, "type":"message", "role":"assistant", "model":body["model"],
            "content":[{"type":"text","text":text}], "stop_reason":"end_turn",
            "usage":{"input_tokens":8,"output_tokens":3}}),
        )
        .into_response()
    } else {
        let output = if !judge && body["input"] == "bind-tool" {
            json!([{"type":"function_call","call_id":"bound-tool","name":"local_tool","arguments":"{}"}])
        } else {
            json!([{"type":"message","role":"assistant","content":[{"type":"output_text","text":text}]}])
        };
        Json(
            json!({"id":id,"object":"response","status":"completed","model":body["model"],
            "output":output,"usage":{"input_tokens":8,"output_tokens":3}}),
        )
        .into_response()
    }
}
fn member(provider: &str, id: &str) -> RouteMember {
    RouteMember {
        provider: provider.into(),
        id: id.into(),
    }
}
fn config(address: SocketAddr, protocol: Protocol) -> Config {
    let mut cfg = Config::from_toml_str(&format!(
        r#"
[server]
listen = "127.0.0.1:0"
token_env = "LOCAL"
responses = true
messages = true
[routing]
default_max_output_tokens = 128
max_connect_retries = 4
[[providers]]
name = "p"
base_url = "http://{address}/v1"
protocol = "responses"
api_key_env = "UPSTREAM"
allow_insecure_loopback = true
[[models]]
provider = "p"
id = "small"
tier = "flash"
context_window = 32000
max_output_tokens = 2048
[models.capabilities]
text = true
function_tools = true
images = true
structured_output = true
upstream_state = true
"#
    ))
    .unwrap();
    let mut large = cfg.models[0].clone();
    large.id = "large".into();
    large.tier = Some(Tier::Flagship);
    cfg.models.push(large);
    let mut msg_provider = cfg.providers[0].clone();
    msg_provider.name = "pmsg".into();
    msg_provider.protocol = Protocol::Messages;
    cfg.providers.push(msg_provider);
    let mut native = cfg.models[0].clone();
    native.provider = "pmsg".into();
    native.id = "native".into();
    cfg.models.push(native);
    let mut judge_provider = cfg.providers[0].clone();
    judge_provider.name = "classifier".into();
    judge_provider.protocol = protocol;
    cfg.providers.push(judge_provider);
    let mut judge = cfg.models[0].clone();
    judge.provider = "classifier".into();
    judge.id = "judge".into();
    cfg.models.push(judge);
    cfg.route_groups.push(RouteGroup {
        roles: Vec::new(),
        id: "work".into(),
        name: "Work".into(),
        description: "GROUP_DESCRIPTION_NOT_SENT".into(),
        enabled: true,
        members: vec![
            member("p", "small"),
            member("p", "large"),
            member("pmsg", "native"),
        ],
        hard_rules: vec![RouteRule {
            id: "debug".into(),
            name: "Debug responsibility".into(),
            match_mode: RouteMatchMode::Any,
            conditions: vec![RouteCondition::Keywords {
                keywords: vec!["debug".into()],
            }],
            target: member("p", "small"),
            fallback_members: vec![],
        }],
        default_member: member("p", "small"),
        default_fallbacks: vec![],
        allow_member_fallback: false,
        on_no_match: RouteNoMatch::Default,
        classifier: Some(RouteClassifierConfig {
            enabled: true,
            model: member("classifier", "judge"),
            timeout_ms: 500,
            max_input_chars: 200,
            on_error: ClassifierFallback::Reject,
            include_member_responsibilities: true,
            recent_history_turns: 0,
            max_history_chars: 400,
        }),
    });
    cfg.validate_structure().unwrap();
    cfg
}
fn secrets() -> MapSecretProvider {
    let mut secrets = MapSecretProvider::default();
    secrets.insert("LOCAL", TOKEN);
    secrets.insert("UPSTREAM", "MOCK_ONLY_KEY");
    secrets
}
async fn start(cfg: Config) -> (GatewayController, String) {
    let controller = GatewayController::new(cfg);
    let address = controller
        .start(&secrets())
        .await
        .unwrap()
        .listen_addr
        .unwrap();
    (controller, address)
}
fn body_for(path: &str, text: &str) -> Value {
    match path {
        "/v1/responses" => json!({"model":"route/work","input":text}),
        "/v1/messages" => {
            json!({"model":"route/work","max_tokens":128,"messages":[{"role":"user","content":text}]})
        }
        _ => json!({"model":"route/work","messages":[{"role":"user","content":text}]}),
    }
}
async fn send(base: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let response = Client::new()
        .post(format!("http://{base}{path}"))
        .bearer_auth(TOKEN)
        .header("x-api-key", TOKEN)
        .header("anthropic-version", "2023-06-01")
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or_else(|_| panic!("non-JSON gateway reply: {text}")),
    )
}
fn assert_private(controller: &GatewayController) {
    let telemetry = serde_json::to_string(&controller.telemetry().recent()).unwrap();
    let bytes = logs();
    let logs = String::from_utf8(bytes.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("classifier_test_capture_active"));
    let success_response = Reply::default().text;
    assert!(
        !telemetry.contains(&success_response),
        "telemetry leaked classifier JSON"
    );
    assert!(
        !logs.contains(&success_response),
        "logs leaked classifier JSON"
    );
    for sentinel in [
        PROMPT,
        RAW,
        "HISTORY_PRIVATE",
        "SYSTEM_PRIVATE",
        "TOOLS_PRIVATE",
    ] {
        assert!(!telemetry.contains(sentinel), "telemetry leaked {sentinel}");
        assert!(!logs.contains(sentinel), "logs leaked {sentinel}");
    }
}
fn assert_selection(controller: &GatewayController, model: &str, rule: &str, reason: &str) {
    let row = controller.telemetry().recent().into_iter().next().unwrap();
    assert_eq!(row.route_group.as_deref(), Some("work"));
    assert_eq!(row.matched_rule.as_deref(), Some(rule));
    assert_eq!(row.reason_code, reason);
    assert_eq!(row.actual_model.as_deref(), Some(model));
    assert_eq!(row.status, "completed");
    assert_private(controller);
}

#[test]
fn classifier_validation_and_serde_defaults_cover_disabled_configs_too() {
    let cfg = config("127.0.0.1:45001".parse().unwrap(), Protocol::Responses);
    let defaults: RouteClassifierConfig =
        serde_json::from_value(json!({"model":member("classifier","judge")})).unwrap();
    assert!(!defaults.enabled);
    assert_eq!(
        defaults.on_error,
        ClassifierFallback::FallbackToRulesOrDefault
    );
    assert_eq!(defaults.timeout_ms, 3000);
    assert_eq!(defaults.max_input_chars, 2000);
    assert!(defaults.include_member_responsibilities);
    assert_eq!(defaults.recent_history_turns, 0);
    assert_eq!(defaults.max_history_chars, 400);
    for enabled in [true, false] {
        for turns in [5, 10] {
            let mut bad = cfg.clone();
            let c = bad.route_groups[0].classifier.as_mut().unwrap();
            c.enabled = enabled;
            c.recent_history_turns = turns;
            assert!(bad
                .validate_structure()
                .unwrap_err()
                .to_string()
                .contains("recent_history_turns"));
        }
        for hchars in [99, 2001] {
            let mut bad = cfg.clone();
            let c = bad.route_groups[0].classifier.as_mut().unwrap();
            c.enabled = enabled;
            c.max_history_chars = hchars;
            assert!(bad
                .validate_structure()
                .unwrap_err()
                .to_string()
                .contains("max_history_chars"));
        }
        for timeout in [499, 15001] {
            let mut bad = cfg.clone();
            let c = bad.route_groups[0].classifier.as_mut().unwrap();
            c.enabled = enabled;
            c.timeout_ms = timeout;
            assert!(bad
                .validate_structure()
                .unwrap_err()
                .to_string()
                .contains("timeout_ms"));
        }
        for chars in [199, 8001] {
            let mut bad = cfg.clone();
            let c = bad.route_groups[0].classifier.as_mut().unwrap();
            c.enabled = enabled;
            c.max_input_chars = chars;
            assert!(bad
                .validate_structure()
                .unwrap_err()
                .to_string()
                .contains("max_input_chars"));
        }
        for model in [member("classifier", "missing"), member("missing", "judge")] {
            let mut bad = cfg.clone();
            let c = bad.route_groups[0].classifier.as_mut().unwrap();
            c.enabled = enabled;
            c.model = model;
            assert!(bad
                .validate_structure()
                .unwrap_err()
                .to_string()
                .contains("configured text model"));
        }
        let mut bad = cfg.clone();
        bad.models.last_mut().unwrap().capabilities.text = false;
        bad.route_groups[0].classifier.as_mut().unwrap().enabled = enabled;
        assert!(bad
            .validate_structure()
            .unwrap_err()
            .to_string()
            .contains("text capability"));
        for host in ["127.0.0.1", "localhost", "[::1]"] {
            let mut bad = cfg.clone();
            bad.server.listen = "127.0.0.1:45000".into();
            bad.route_groups[0].classifier.as_mut().unwrap().enabled = enabled;
            bad.providers.last_mut().unwrap().base_url = format!("http://{host}:45000/v1");
            assert!(bad
                .validate_structure()
                .unwrap_err()
                .to_string()
                .contains("own listener"));
            bad.providers.last_mut().unwrap().base_url = format!("http://{host}:45001/v1");
            bad.validate_structure().unwrap();
        }
    }
    for (timeout, chars) in [(500, 200), (15000, 8000)] {
        let mut valid = cfg.clone();
        let c = valid.route_groups[0].classifier.as_mut().unwrap();
        c.timeout_ms = timeout;
        c.max_input_chars = chars;
        valid.validate_structure().unwrap();
    }
    let round_trip = Config::from_toml_str(&cfg.to_toml_string().unwrap()).unwrap();
    assert_eq!(
        round_trip.route_groups[0].classifier,
        cfg.route_groups[0].classifier
    );
}

#[tokio::test]
async fn after_rules_difficulty_condition_hit_skips_classifier_on_all_ingresses() {
    let mock = Mock::new().await;
    let mut cfg = config(mock.address, Protocol::Responses);
    let rule = &mut cfg.route_groups[0].hard_rules[0];
    rule.id = "simple".into();
    rule.name = "Simple request".into();
    rule.conditions = vec![RouteCondition::Difficulty {
        difficulty: RouteDifficulty::Simple,
    }];
    let (controller, base) = start(cfg).await;

    for path in PATHS {
        let (status, body) = send(&base, path, body_for(path, "你好")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_selection(
            &controller,
            "small",
            "simple",
            "group:work:hard_rule_matched",
        );
    }
    assert_eq!(mock.classifier_calls().len(), 0);
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn basic_auto_fast_strong_bypass_enabled_classifier_on_all_ingresses() {
    let mock = Mock::new().await;
    let cfg = config(mock.address, Protocol::Responses);
    let (controller, base) = start(cfg).await;
    for path in PATHS {
        for alias in ["auto", "fast", "strong"] {
            let mut body = body_for(
                path,
                "Translate this sentence into French: The weather is sunny today.",
            );
            body["model"] = json!(alias);
            let (status, body) = send(&base, path, body).await;
            assert_eq!(status, StatusCode::OK, "{path} {alias}: {body}");
            let row = controller.telemetry().recent().into_iter().next().unwrap();
            assert_eq!(row.route_group, None);
            assert_eq!(row.matched_rule, None);
            assert_eq!(
                row.actual_model.as_deref(),
                Some(if alias == "strong" {
                    "large"
                } else if path == "/v1/messages" {
                    "native"
                } else {
                    "small"
                })
            );
        }
    }
    assert_eq!(mock.classifier_calls().len(), 0);
    assert_eq!(mock.task_models().len(), 9);
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn classifier_opt_in_history_window_resolves_continuation_and_respects_budget() {
    let mock = Mock::new().await;
    mock.state.reply.lock().unwrap().text =
        json!({"status": "selected", "member": member("p", "large")}).to_string();
    let mut cfg = config(mock.address, Protocol::Responses);
    let classifier = cfg.route_groups[0].classifier.as_mut().unwrap();
    classifier.recent_history_turns = 2;
    classifier.max_history_chars = 120;
    let (controller, base) = start(cfg).await;

    let body = json!({
        "model": "route/work",
        "messages": [
            {"role": "user", "content": "oldest turn should be dropped when limit is 2"},
            {"role": "assistant", "content": "ok"},
            {"role": "user", "content": "first retained context turn about billing reconciliation"},
            {"role": "assistant", "content": "sure"},
            {"role": "user", "content": "second retained context turn with specific details"},
            {"role": "assistant", "content": "done"},
            {"role": "user", "content": "继续"}
        ]
    });
    let (status, reply) = send(&base, "/v1/chat/completions", body).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_selection(&controller, "large", "llm_classifier", "group:work:llm");

    let calls = mock.classifier_calls();
    assert_eq!(calls.len(), 1);
    let input_str = calls[0].body["input"].as_str().unwrap();
    let payload: Value = serde_json::from_str(input_str).unwrap();
    let history = payload["recent_user_history"].as_array().unwrap();
    assert_eq!(history.len(), 2);
    assert!(history[0].as_str().unwrap().contains("first retained"));
    assert!(history[1].as_str().unwrap().contains("second retained"));
    let total_chars: usize = history
        .iter()
        .map(|v| v.as_str().unwrap().chars().count())
        .sum();
    assert!(total_chars <= 120);
    assert!(!input_str.contains("oldest turn"));
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn semantic_feedback_memory_short_circuits_before_remote_classifier() {
    let mock = Mock::new().await;
    let cfg = config(mock.address, Protocol::Responses);
    let (controller, base) = start(cfg).await;

    controller
        .telemetry()
        .semantic()
        .record_feedback(
            "work",
            "排查 Kubernetes Pod OOMKilled 内存泄漏问题",
            member("p", "large"),
        )
        .unwrap();

    let body = body_for(
        "/v1/chat/completions",
        "Kubernetes Pod 出现 OOMKilled 内存泄漏怎么排查",
    );
    let (status, reply) = send(&base, "/v1/chat/completions", body).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_selection(
        &controller,
        "large",
        "semantic_memory",
        "group:work:semantic_memory",
    );
    // Remote classifier must not be invoked when L2a semantic memory resolves the task.
    assert_eq!(mock.classifier_calls().len(), 0);
    controller.stop().await.unwrap();
}
