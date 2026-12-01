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

use router_core::affinity::{AffinityKey, AffinityStore, AffinityTarget};
use router_core::config::{
    ClassifierFallback, ClassifierMode, Config, MemberResponsibility, ModelAlias, Protocol,
    RouteClassifierConfig, RouteCondition, RouteDifficulty, RouteGroup, RouteMatchMode,
    RouteMember, RouteNoMatch, RouteRule, Tier,
};
use router_core::controller::GatewayController;
use router_core::routing::classifier::{classify_for_route_group, ClassifierDecision};
use router_core::routing::selector::{preview_route_decision, select_route_plan_for_model};
use router_core::routing::{
    DifficultyInput, PreviewInbound, PreviewRouteInput, RequiredCapabilities, RouteRequest,
    RuntimeModeOverride,
};
use router_core::secrets::MapSecretProvider;
use router_core::upstream::client::UpstreamClient;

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
        strategy: Default::default(),
        hard_rules: Vec::new(),
        roles: Vec::new(),
        legacy_snapshot: None,
        id: "work".into(),
        name: "Work".into(),
        description: "GROUP_DESCRIPTION_NOT_SENT".into(),
        enabled: true,
        members: vec![
            member("p", "small"),
            member("p", "large"),
            member("pmsg", "native"),
        ],
        rules: vec![RouteRule {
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
        member_responsibilities: vec![MemberResponsibility {
            member: member("p", "small"),
            responsibility: "Diagnose code".into(),
        }],
        classifier: Some(RouteClassifierConfig {
            enabled: true,
            model: member("classifier", "judge"),
            mode: ClassifierMode::AfterRules,
            timeout_ms: 500,
            max_input_chars: 200,
            on_error: ClassifierFallback::Reject,
            include_member_responsibilities: true,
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
    assert_eq!(defaults.mode, ClassifierMode::AfterRules);
    let explicit_before: RouteClassifierConfig = serde_json::from_value(json!({
        "model": member("classifier", "judge"),
        "mode": "before_rules"
    }))
    .unwrap();
    assert_eq!(explicit_before.mode, ClassifierMode::BeforeRules);
    assert_eq!(
        defaults.on_error,
        ClassifierFallback::FallbackToRulesOrDefault
    );
    assert_eq!(defaults.timeout_ms, 3000);
    assert_eq!(defaults.max_input_chars, 2000);
    assert!(defaults.include_member_responsibilities);
    for enabled in [true, false] {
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

    // Existing explicit `before_rules` configurations survive serialization and reload.
    let mut before_config = cfg.clone();
    before_config.route_groups[0]
        .classifier
        .as_mut()
        .unwrap()
        .mode = ClassifierMode::BeforeRules;
    let before_toml = before_config.to_toml_string().unwrap();
    assert!(before_toml.contains("mode = \"before_rules\""));
    let before_round_trip = Config::from_toml_str(&before_toml).unwrap();
    assert_eq!(
        before_round_trip.route_groups[0]
            .classifier
            .as_ref()
            .unwrap()
            .mode,
        ClassifierMode::BeforeRules
    );
}

#[tokio::test]
async fn after_rules_difficulty_condition_hit_skips_classifier_on_all_ingresses() {
    let mock = Mock::new().await;
    let mut cfg = config(mock.address, Protocol::Responses);
    let rule = &mut cfg.route_groups[0].rules[0];
    rule.id = "simple".into();
    rule.name = "Simple request".into();
    rule.conditions = vec![RouteCondition::Difficulty {
        difficulty: RouteDifficulty::Simple,
    }];
    let (controller, base) = start(cfg).await;

    for path in PATHS {
        let (status, body) = send(&base, path, body_for(path, "你好")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_selection(&controller, "small", "simple", "group:work:simple");
    }
    assert_eq!(mock.classifier_calls().len(), 0);
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn after_rules_hits_skip_classifier_and_misses_classify_on_all_ingresses() {
    let mock = Mock::new().await;
    let (controller, base) = start(config(mock.address, Protocol::Responses)).await;
    for path in PATHS {
        let (status, body) = send(&base, path, body_for(path, "debug this")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_selection(&controller, "small", "debug", "group:work:debug");
    }
    assert_eq!(mock.classifier_calls().len(), 0);
    for (index, path) in PATHS.into_iter().enumerate() {
        let (status, body) = send(&base, path, body_for(path, PROMPT)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(mock.classifier_calls().len(), index + 1);
        assert_selection(&controller, "large", "llm_classifier", "group:work:llm");
    }
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn before_rules_both_classifier_wires_send_only_truncated_latest_text_and_member_allowlist() {
    for protocol in [Protocol::Responses, Protocol::Messages] {
        for include in [true, false] {
            let mock = Mock::new().await;
            // Exactly one Markdown JSON fence is accepted on both protocols.
            mock.state.reply.lock().unwrap().text =
                format!("```json\n{}\n```", Reply::default().text);
            let mut cfg = config(mock.address, protocol);
            let c = cfg.route_groups[0].classifier.as_mut().unwrap();
            c.mode = ClassifierMode::BeforeRules;
            c.include_member_responsibilities = include;
            let (controller, base) = start(cfg).await;
            for path in PATHS {
                let latest = format!("debug {PROMPT}{}TRUNCATED_PRIVATE", "译🦀".repeat(130));
                let mut body = body_for(path, &latest);
                if path == "/v1/responses" {
                    body["instructions"] = json!("SYSTEM_PRIVATE");
                    body["input"] = json!([
                        {"role":"user","content":"HISTORY_PRIVATE"},
                        {"role":"assistant","content":"HISTORY_PRIVATE_ASSISTANT"},
                        {"role":"user","content":[{"type":"input_text","text":latest}]}
                    ]);
                    body["tools"] = json!([{"type":"function","name":"TOOLS_PRIVATE","parameters":{"type":"object","properties":{}}}]);
                } else {
                    body["messages"] = json!([
                        {"role":"user","content":"HISTORY_PRIVATE"},
                        {"role":"assistant","content":"HISTORY_PRIVATE_ASSISTANT"},
                        {"role":"user","content":latest}
                    ]);
                    if path == "/v1/messages" {
                        body["system"] = json!("SYSTEM_PRIVATE");
                        body["tools"] = json!([{"name":"TOOLS_PRIVATE","input_schema":{"type":"object","properties":{}}}]);
                    } else {
                        body["messages"]
                            .as_array_mut()
                            .unwrap()
                            .insert(0, json!({"role":"system","content":"SYSTEM_PRIVATE"}));
                        body["tools"] = json!([{"type":"function","function":{"name":"TOOLS_PRIVATE","parameters":{"type":"object","properties":{}}}}]);
                    }
                }
                let (status, response) = send(&base, path, body).await;
                assert_eq!(status, StatusCode::OK, "{path}: {response}");
                assert_selection(&controller, "large", "llm_classifier", "group:work:llm");
                let call = mock.classifier_calls().pop().unwrap();
                let prompt = if protocol == Protocol::Responses {
                    assert_eq!(call.path, "/v1/responses");
                    assert_eq!(call.body["store"], false);
                    assert!(call.body.get("messages").is_none());
                    call.body["input"].as_str().unwrap()
                } else {
                    assert_eq!(call.path, "/v1/messages");
                    assert_eq!(call.headers["anthropic-version"], "2023-06-01");
                    for field in [
                        "store",
                        "input",
                        "instructions",
                        "text",
                        "max_output_tokens",
                    ] {
                        assert!(call.body.get(field).is_none(), "{field}");
                    }
                    assert_eq!(call.body["messages"].as_array().unwrap().len(), 1);
                    assert_eq!(call.body["messages"][0]["role"], "user");
                    call.body["messages"][0]["content"].as_str().unwrap()
                };
                let payload: Value = serde_json::from_str(prompt).unwrap();
                assert_eq!(payload.as_object().unwrap().len(), 2);
                assert_eq!(
                    payload["latest_user_text"],
                    latest.chars().take(200).collect::<String>()
                );
                assert_eq!(payload["members"].as_array().unwrap().len(), 3);
                assert_eq!(payload["members"][0]["provider"], "p");
                assert_eq!(payload["members"][0]["id"], "small");
                assert_eq!(
                    payload["members"][0].get("responsibility").is_some(),
                    include
                );
                assert_eq!(payload["members"][0].get("rule_names").is_some(), include);
                if include {
                    assert_eq!(
                        payload["members"][0]["rule_names"],
                        json!(["Debug responsibility"])
                    );
                }
                let wire = call.body.to_string();
                for secret in [
                    "SYSTEM_PRIVATE",
                    "HISTORY_PRIVATE",
                    "TOOLS_PRIVATE",
                    "TRUNCATED_PRIVATE",
                    "GROUP_DESCRIPTION_NOT_SENT",
                ] {
                    assert!(!wire.contains(secret), "{secret}");
                }
                assert_eq!(call.body["stream"], false);
                for field in ["tools", "previous_response_id", "metadata"] {
                    assert!(call.body.get(field).is_none());
                }
            }
            let (status, response) = send(
                &base,
                PATHS[0],
                body_for(PATHS[0], "Please diagnose this in different words"),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{response}");
            assert_selection(&controller, "large", "llm_classifier", "group:work:llm");
            assert_eq!(mock.classifier_calls().len(), 4);
            controller.stop().await.unwrap();
        }
    }
}

#[tokio::test]
async fn all_classifier_failures_are_private_single_attempt_and_obey_error_policy() {
    for protocol in [Protocol::Responses, Protocol::Messages] {
        let cases = vec![
            Reply {
                text: json!({"member":member("p","invented")}).to_string(),
                ..Reply::default()
            },
            Reply {
                text: json!({"member":member("classifier","judge")}).to_string(),
                ..Reply::default()
            },
            Reply {
                text: RAW.into(),
                ..Reply::default()
            },
            Reply {
                text: format!("{RAW}\n```json\n{}\n```", Reply::default().text),
                ..Reply::default()
            },
            Reply {
                text: format!("```json\n{}\n```\n{RAW}", Reply::default().text),
                ..Reply::default()
            },
            Reply {
                text: json!({"member":member("p","large"),"extra":RAW}).to_string(),
                ..Reply::default()
            },
            Reply {
                status: StatusCode::TOO_MANY_REQUESTS,
                ..Reply::default()
            },
            Reply {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                ..Reply::default()
            },
            Reply {
                delay: Duration::from_millis(800),
                ..Reply::default()
            },
            Reply {
                envelope: Some(json!({"raw":RAW})),
                ..Reply::default()
            },
            Reply {
                envelope: Some(if protocol == Protocol::Responses {
                    json!({"status":"incomplete","output":[],"raw":RAW})
                } else {
                    json!({"stop_reason":"max_tokens","content":[],"raw":RAW})
                }),
                ..Reply::default()
            },
        ];
        for reply in cases {
            for policy in [
                ClassifierFallback::Reject,
                ClassifierFallback::FallbackToRulesOrDefault,
            ] {
                let mock = Mock::new().await;
                *mock.state.reply.lock().unwrap() = reply.clone();
                let mut cfg = config(mock.address, protocol);
                let c = cfg.route_groups[0].classifier.as_mut().unwrap();
                c.mode = ClassifierMode::BeforeRules;
                c.on_error = policy;
                let (controller, base) = start(cfg).await;
                let (status, body) = send(&base, PATHS[0], body_for(PATHS[0], PROMPT)).await;
                if policy == ClassifierFallback::Reject {
                    assert!(!status.is_success(), "{body}");
                    assert_eq!(body["error"]["code"], "classifier_failed");
                    assert!(mock.task_models().is_empty());
                    let row = controller.telemetry().recent().into_iter().next().unwrap();
                    assert_eq!(row.error_code.as_deref(), Some("classifier_failed"));
                    assert_eq!(row.matched_rule.as_deref(), Some("llm_classifier"));
                } else {
                    assert_eq!(status, StatusCode::OK, "{body}");
                    assert_eq!(mock.task_models(), vec!["small"]);
                    assert_selection(&controller, "small", "default", "group:work:default");
                }
                assert_eq!(
                    mock.classifier_calls().len(),
                    1,
                    "classifier must never retry"
                );
                assert!(!body.to_string().contains(RAW));
                assert!(!body.to_string().contains(PROMPT));
                assert_private(&controller);
                controller.stop().await.unwrap();
            }
        }
    }
}

#[tokio::test]
async fn failed_classifier_tries_rules_then_obeys_default_or_reject_no_match() {
    for on_no_match in [RouteNoMatch::Default, RouteNoMatch::Reject] {
        for text in ["debug this", PROMPT] {
            let mock = Mock::new().await;
            mock.state.reply.lock().unwrap().text = RAW.into();
            let mut cfg = config(mock.address, Protocol::Responses);
            cfg.route_groups[0].on_no_match = on_no_match;
            let c = cfg.route_groups[0].classifier.as_mut().unwrap();
            c.mode = ClassifierMode::BeforeRules;
            c.on_error = ClassifierFallback::FallbackToRulesOrDefault;
            let (controller, base) = start(cfg).await;
            let (status, body) = send(&base, PATHS[0], body_for(PATHS[0], text)).await;
            if text.starts_with("debug") {
                assert_eq!(status, StatusCode::OK, "{body}");
                assert_selection(&controller, "small", "debug", "group:work:debug");
            } else if on_no_match == RouteNoMatch::Default {
                assert_eq!(status, StatusCode::OK, "{body}");
                assert_selection(&controller, "small", "default", "group:work:default");
            } else {
                assert_eq!(body["error"]["code"], "no_qualified_candidate");
                assert!(!status.is_success());
                assert!(
                    mock.task_models().is_empty(),
                    "on_no_match=reject cannot dispatch default_member"
                );
            }
            assert_eq!(mock.classifier_calls().len(), 1);
            assert_private(&controller);
            controller.stop().await.unwrap();
        }
    }
}

#[tokio::test]
async fn selected_member_preflight_is_strict_or_uses_only_explicit_default_fallbacks() {
    for failure in ["capability", "context", "context_window", "protocol"] {
        for allow in [false, true] {
            let mock = Mock::new().await;
            let mut cfg = config(mock.address, Protocol::Messages);
            let chosen = if failure == "protocol" {
                member("pmsg", "native")
            } else {
                member("p", "large")
            };
            mock.state.reply.lock().unwrap().text = json!({"member":chosen}).to_string();
            cfg.route_groups[0].classifier.as_mut().unwrap().mode = ClassifierMode::BeforeRules;
            cfg.route_groups[0].allow_member_fallback = allow;
            // The deterministic default is small, but only large is an explicit fallback.
            cfg.route_groups[0].default_fallbacks = vec![member("p", "large")];
            if failure != "protocol" {
                cfg.route_groups[0].default_member = member("p", "large");
                cfg.route_groups[0].default_fallbacks = vec![member("p", "small")];
            }
            if failure == "capability" {
                cfg.models[1].capabilities.images = false;
            }
            if failure == "context" {
                cfg.models[1].max_output_tokens = 32;
            }
            if failure == "context_window" {
                cfg.models[1].context_window = 128;
                cfg.models[1].max_output_tokens = 128;
            }
            let (controller, base) = start(cfg).await;
            let body = if failure == "capability" {
                json!({"model":"route/work","input":[{"role":"user","content":[
                    {"type":"input_text","text":PROMPT},{"type":"input_image","image_url":"data:image/png;base64,AA=="}]}]})
            } else {
                let mut body = body_for(PATHS[0], PROMPT);
                body["max_output_tokens"] = json!(128);
                body
            };
            let (status, body) = send(&base, PATHS[0], body).await;
            if allow {
                assert_eq!(status, StatusCode::OK, "{failure}: {body}");
                let expected = if failure == "protocol" {
                    "large"
                } else {
                    "small"
                };
                assert_eq!(mock.task_models(), vec![expected]);
                assert_selection(
                    &controller,
                    expected,
                    "llm_classifier",
                    "group:work:llm:fallback",
                );
            } else {
                assert!(!status.is_success(), "{failure}: {body}");
                assert_eq!(
                    body["error"]["code"],
                    match failure {
                        "capability" => "capability_filter",
                        "context" | "context_window" => "context_limit",
                        _ => "unsupported_protocol",
                    }
                );
                assert!(mock.task_models().is_empty());
            }
            assert_eq!(mock.classifier_calls().len(), 1);
            controller.stop().await.unwrap();
        }
    }
}

#[tokio::test]
async fn response_and_unfinished_tool_bindings_skip_classifier_even_before_rules() {
    for tool in [false, true] {
        let mock = Mock::new().await;
        let mut cfg = config(mock.address, Protocol::Responses);
        // Establish an actual upstream response/tool binding with classification off.
        cfg.route_groups[0].classifier.as_mut().unwrap().enabled = false;
        let (controller, base) = start(cfg).await;
        let (status, first) = send(
            &base,
            PATHS[0],
            body_for(PATHS[0], if tool { "bind-tool" } else { "ordinary" }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{first}");
        let mut cfg = controller.config_snapshot();
        let c = cfg.route_groups[0].classifier.as_mut().unwrap();
        c.enabled = true;
        c.mode = ClassifierMode::BeforeRules;
        controller.reload_config(cfg, &secrets()).await.unwrap();
        let body = if tool {
            json!({"model":"route/work","input":[
                {"type":"function_call_output","call_id":"bound-tool","output":"tool error"},
                {"role":"user","content":PROMPT}
            ]})
        } else {
            json!({"model":"route/work","previous_response_id":first["id"],"input":PROMPT})
        };
        let (status, body) = send(&base, PATHS[0], body).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(mock.classifier_calls().len(), 0);
        assert_eq!(mock.task_models(), vec!["small", "small"]);
        let row = controller.telemetry().recent().into_iter().next().unwrap();
        assert_eq!(row.reason_code, "state_affinity");
        assert_eq!(row.route_group.as_deref(), Some("work"));
        assert_private(&controller);
        controller.stop().await.unwrap();
    }
}

#[tokio::test]
async fn direct_binding_and_budget_guards_disabled_classifier_and_offline_preview_do_no_io() {
    let mock = Mock::new().await;
    let mut cfg = config(mock.address, Protocol::Responses);
    cfg.route_groups[0].classifier.as_mut().unwrap().mode = ClassifierMode::BeforeRules;
    let store = AffinityStore::new(Duration::from_secs(60), 64);
    let client = UpstreamClient::new(&cfg).unwrap();
    let resolved = cfg.resolve_secrets_with(&secrets()).unwrap();
    let mut req = RouteRequest {
        protocol: Protocol::Responses,
        alias: ModelAlias::Auto,
        required_capabilities: RequiredCapabilities {
            text: true,
            ..Default::default()
        },
        estimated_input_tokens: 100,
        effective_max_output_tokens: 128,
        unestimable_for_budget: false,
        affinity_keys: vec![],
        has_portable_history: false,
        difficulty: DifficultyInput {
            latest_user_text: PROMPT.into(),
            has_new_user_turn: true,
            ..Default::default()
        },
    };
    for key in [
        AffinityKey::ResponseId("bound".into()),
        AffinityKey::ToolCallId("pending".into()),
    ] {
        store.record(
            key.clone(),
            AffinityTarget {
                protocol: Protocol::Responses,
                provider: "p".into(),
                model_id: "small".into(),
                tier: Tier::Flash,
            },
        );
        req.affinity_keys = vec![key];
        let result = classify_for_route_group(
            &cfg,
            &resolved,
            &client,
            &cfg.route_groups[0],
            &req,
            &store,
            &[Protocol::Responses],
        )
        .await
        .unwrap();
        assert!(matches!(result, ClassifierDecision::Deterministic));
        let plan = select_route_plan_for_model(
            &cfg,
            &store,
            &req,
            RuntimeModeOverride::Auto,
            "route/work",
        )
        .unwrap();
        assert_eq!(plan.reason_code, "state_affinity");
    }
    req.affinity_keys.clear();
    req.unestimable_for_budget = true;
    cfg.routing.max_request_cost_usd = Some(1.0);
    assert!(matches!(
        classify_for_route_group(
            &cfg,
            &resolved,
            &client,
            &cfg.route_groups[0],
            &req,
            &store,
            &[Protocol::Responses]
        )
        .await
        .unwrap(),
        ClassifierDecision::Deterministic
    ));
    cfg.routing.max_request_cost_usd = None;
    req.unestimable_for_budget = false;
    for enabled in [true, false] {
        cfg.route_groups[0].classifier.as_mut().unwrap().enabled = enabled;
        for inbound in [
            PreviewInbound::Responses,
            PreviewInbound::Messages,
            PreviewInbound::Chat,
        ] {
            let result = preview_route_decision(
                &cfg,
                &store,
                RuntimeModeOverride::Auto,
                &PreviewRouteInput {
                    inbound: Some(inbound),
                    requested_model: "route/work".into(),
                    user_text: PROMPT.into(),
                    ..Default::default()
                },
            );
            assert!(result.ok);
            assert_eq!(result.selected_model.as_deref(), Some("small"));
            assert_eq!(result.reason_code, "group:work:default");
            assert_eq!(result.classifier_notice.is_some(), enabled);
        }
    }
    assert!(matches!(
        classify_for_route_group(
            &cfg,
            &resolved,
            &client,
            &cfg.route_groups[0],
            &req,
            &store,
            &[Protocol::Responses]
        )
        .await
        .unwrap(),
        ClassifierDecision::Deterministic
    ));
    assert!(mock.state.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn legacy_auto_fast_strong_bypass_enabled_classifier_on_all_ingresses() {
    let mock = Mock::new().await;
    let mut cfg = config(mock.address, Protocol::Responses);
    cfg.route_groups[0].classifier.as_mut().unwrap().mode = ClassifierMode::BeforeRules;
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
