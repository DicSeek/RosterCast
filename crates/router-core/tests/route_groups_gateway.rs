use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use reqwest::Client;
use serde_json::{json, Value};
use tokio::net::TcpListener;

use router_core::config::{
    BasicRoutingConfig, Config, RouteCondition, RouteGroup, RouteMatchMode, RouteMember,
    RouteNoMatch, RouteRule, Tier,
};
use router_core::controller::GatewayController;
use router_core::secrets::MapSecretProvider;

const LOCAL_TOKEN: &str = "ROUTE_GROUP_GATEWAY_LOCAL_TEST";
const UPSTREAM_KEY: &str = "ROUTE_GROUP_GATEWAY_UPSTREAM_TEST";

#[derive(Clone, Debug)]
struct RecordedCall {
    model: String,
}

#[derive(Default)]
struct MockState {
    calls: Mutex<Vec<RecordedCall>>,
    status: Mutex<StatusCode>,
    truncate_stream: Mutex<bool>,
}

async fn mock_responses(
    State(state): State<Arc<MockState>>,
    body: Bytes,
) -> axum::response::Response {
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let model = request["model"].as_str().unwrap_or_default().to_string();
    let call_id = {
        let mut calls = state.calls.lock().unwrap();
        calls.push(RecordedCall {
            model: model.clone(),
        });
        calls.len()
    };
    let status = *state.status.lock().unwrap();

    if request["stream"].as_bool() == Some(true) {
        let id = format!("mock-{call_id}");
        let stream = format!(
            "event: response.created\ndata: {}\n\nevent: response.output_text.delta\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
            json!({ "type": "response.created", "response": { "id": id.clone(), "model": model.clone() } }),
            json!({ "type": "response.output_text.delta", "delta": "offline streamed response" }),
            json!({ "type": "response.completed", "response": {
                "id": id,
                "model": model,
                "status": "completed",
                "usage": { "input_tokens": 8, "output_tokens": 3 }
            } }),
        );
        let stream = if *state.truncate_stream.lock().unwrap() {
            stream
                .split("event: response.completed")
                .next()
                .unwrap()
                .to_string()
        } else {
            stream
        };
        return (
            status,
            [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
            Body::from(stream),
        )
            .into_response();
    }

    let output = if request["input"]
        .as_str()
        .is_some_and(|input| input.contains("affinity tool"))
    {
        json!([{ "type": "function_call", "call_id": "tool-bound", "name": "local_tool", "arguments": "{}" }])
    } else {
        json!([{
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "output_text", "text": "offline mock response" }]
        }])
    };
    (
        status,
        Json(json!({
            "id": format!("mock-{call_id}"),
            "object": "response",
            "model": model,
            "status": "completed",
            "output": output,
            "usage": { "input_tokens": 8, "output_tokens": 3 }
        })),
    )
        .into_response()
}

struct TempConfigDir(PathBuf);

impl TempConfigDir {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "router-core-route-groups-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn config_path(&self) -> PathBuf {
        self.0.join("gateway.toml")
    }
}

impl Drop for TempConfigDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn spawn_mock() -> (SocketAddr, Arc<MockState>) {
    let state = Arc::new(MockState::default());
    *state.status.lock().unwrap() = StatusCode::OK;
    let app = Router::new()
        .route("/v1/responses", post(mock_responses))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (address, state)
}

fn member(provider: &str, id: &str) -> RouteMember {
    RouteMember {
        provider: provider.into(),
        id: id.into(),
    }
}

fn keyword_rule(id: &str, keyword: &str, provider: &str, model: &str) -> RouteRule {
    RouteRule {
        id: id.into(),
        name: id.into(),
        match_mode: RouteMatchMode::Any,
        conditions: vec![RouteCondition::Keywords {
            keywords: vec![keyword.into()],
        }],
        target: member(provider, model),
        fallback_members: Vec::new(),
    }
}

fn config(upstream: SocketAddr) -> Config {
    let text = format!(
        r#"
[server]
listen = "127.0.0.1:0"
token_env = "LOCAL_TOKEN"
responses = true
messages = true

[routing]
default_max_output_tokens = 512
max_connect_retries = 1

[[providers]]
name = "p"
base_url = "http://{upstream}/v1"
protocol = "responses"
api_key_env = "UPSTREAM_KEY"
allow_insecure_loopback = true

[[providers]]
name = "pmsg"
base_url = "http://{upstream}/v1"
protocol = "messages"
api_key_env = "UPSTREAM_KEY"
allow_insecure_loopback = true

[[models]]
provider = "p"
id = "small"
tier = "flash"
context_window = 32000
max_output_tokens = 2048
input_price_per_million_usd = 0.1
output_price_per_million_usd = 0.4
[models.capabilities]
text = true
function_tools = true
images = true
structured_output = true
upstream_state = true

[[models]]
provider = "p"
id = "large"
tier = "flagship"
context_window = 64000
max_output_tokens = 4096
input_price_per_million_usd = 1.0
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
context_window = 48000
max_output_tokens = 3072
input_price_per_million_usd = 0.2
output_price_per_million_usd = 0.8
[models.capabilities]
text = true
function_tools = true
images = true
structured_output = true
upstream_state = true

[[models]]
provider = "pmsg"
id = "native"
tier = "flagship"
context_window = 32000
max_output_tokens = 2048
[models.capabilities]
text = true
function_tools = true
images = true
structured_output = true
upstream_state = true
"#
    );
    let mut config = Config::from_toml_str(&text).unwrap();
    config.route_groups.push(RouteGroup {
        strategy: Default::default(),
        hard_rules: Vec::new(),
        roles: Vec::new(),
        legacy_snapshot: None,
        id: "work".into(),
        name: "Work group".into(),
        description: "Offline integration fixture".into(),
        enabled: true,
        members: vec![
            member("p", "small"),
            member("p", "large"),
            member("p", "third"),
            member("pmsg", "native"),
        ],
        rules: vec![
            keyword_rule("affinity", "affinity", "p", "large"),
            RouteRule {
                id: "tool-error".into(),
                name: "tool-error".into(),
                match_mode: RouteMatchMode::Any,
                conditions: vec![RouteCondition::ToolError],
                target: member("p", "third"),
                fallback_members: Vec::new(),
            },
            RouteRule {
                id: "structured".into(),
                name: "structured".into(),
                match_mode: RouteMatchMode::Any,
                conditions: vec![RouteCondition::StructuredOutput],
                target: member("pmsg", "native"),
                fallback_members: Vec::new(),
            },
            keyword_rule("debug", "debug", "p", "large"),
            keyword_rule("translate", "translate", "p", "third"),
            keyword_rule("wire-only", "wire-only", "pmsg", "native"),
        ],
        default_member: member("p", "small"),
        default_fallbacks: Vec::new(),
        allow_member_fallback: false,
        on_no_match: RouteNoMatch::Default,
        member_responsibilities: Vec::new(),
        classifier: None,
    });
    config.route_groups.push(RouteGroup {
        strategy: Default::default(),
        hard_rules: Vec::new(),
        roles: Vec::new(),
        legacy_snapshot: None,
        id: "paused".into(),
        name: "Paused group".into(),
        description: String::new(),
        enabled: false,
        members: vec![member("p", "small"), member("p", "large")],
        rules: Vec::new(),
        default_member: member("p", "small"),
        default_fallbacks: Vec::new(),
        allow_member_fallback: false,
        on_no_match: RouteNoMatch::Default,
        member_responsibilities: Vec::new(),
        classifier: None,
    });
    config.validate_structure().unwrap();
    config
}

fn secrets() -> MapSecretProvider {
    let mut secrets = MapSecretProvider::default();
    secrets.insert("LOCAL_TOKEN", LOCAL_TOKEN);
    secrets.insert("UPSTREAM_KEY", UPSTREAM_KEY);
    secrets
}

async fn start(config: Config) -> (GatewayController, String, MapSecretProvider) {
    let controller = GatewayController::new(config);
    let secrets = secrets();
    let status = controller.start(&secrets).await.unwrap();
    (
        controller,
        status.listen_addr.expect("gateway is listening"),
        secrets,
    )
}

async fn post_json(client: &Client, base: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let mut request = client.post(format!("http://{base}{path}"));
    request = match path {
        "/v1/messages" => request
            .header("x-api-key", LOCAL_TOKEN)
            .header("anthropic-version", "2023-06-01"),
        _ => request.bearer_auth(LOCAL_TOKEN),
    };
    let response = request.json(&body).send().await.unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or(json!({ "raw": text })),
    )
}

fn body_for(path: &str, text: &str) -> Value {
    match path {
        "/v1/responses" => json!({ "model": "route/work", "input": text }),
        "/v1/messages" => json!({
            "model": "route/work",
            "max_tokens": 128,
            "messages": [{ "role": "user", "content": text }]
        }),
        "/v1/chat/completions" => json!({
            "model": "route/work",
            "messages": [{ "role": "user", "content": text }]
        }),
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn route_group_runs_over_all_three_ingress_endpoints_and_records_selection() {
    let (upstream, mock) = spawn_mock().await;
    let (controller, gateway, secrets) = start(config(upstream)).await;
    let client = Client::new();
    let examples = [
        ("Please DEBUG this compiler error", "large", "debug"),
        ("Translate this paragraph", "third", "translate"),
        ("Give me a short greeting", "small", "default"),
    ];
    let paths = ["/v1/responses", "/v1/messages", "/v1/chat/completions"];

    for path in paths {
        for (text, _, _) in examples {
            let (status, body) = post_json(&client, &gateway, path, body_for(path, text)).await;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
        }
    }

    let calls = mock.calls.lock().unwrap().clone();
    let expected: Vec<&str> = paths
        .iter()
        .flat_map(|_| examples.iter().map(|(_, model, _)| *model))
        .collect();
    let observed: Vec<&str> = calls.iter().map(|call| call.model.as_str()).collect();
    assert_eq!(
        observed, expected,
        "the group must select only its matched member"
    );

    let telemetry = controller.telemetry().recent();
    assert_eq!(telemetry.len(), 9);
    for (_, model, rule) in examples {
        let rows: Vec<_> = telemetry
            .iter()
            .filter(|row| row.reason_code == format!("group:work:{rule}"))
            .collect();
        assert_eq!(
            rows.len(),
            3,
            "{rule} should be recorded on every ingress endpoint"
        );
        for row in rows {
            assert_eq!(row.requested_model, "route/work");
            assert_eq!(row.actual_model.as_deref(), Some(model));
            assert_eq!(row.route_group.as_deref(), Some("work"));
            assert_eq!(row.matched_rule.as_deref(), Some(rule));
            assert_eq!(row.status, "completed");
            assert!(row.attempts > 0);
            assert_eq!(
                row.target_tier.unwrap().to_string(),
                if model == "large" {
                    "flagship"
                } else {
                    "flash"
                }
            );
        }
    }
    let serialized_telemetry = serde_json::to_string(&telemetry).unwrap();
    assert!(!serialized_telemetry.contains("Please DEBUG this compiler error"));
    assert!(!serialized_telemetry.contains("Translate this paragraph"));
    assert!(!serialized_telemetry.contains("Give me a short greeting"));

    let plain: Value = client
        .get(format!("http://{gateway}/v1/models"))
        .bearer_auth(LOCAL_TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ids: Vec<&str> = plain["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"route/work"));
    assert!(!ids.contains(&"route/paused"));

    let antigravity: Value = client
        .get(format!("http://{gateway}/v1/models?format=antigravity"))
        .bearer_auth(LOCAL_TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ids: Vec<&str> = antigravity["list"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["modelId"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"route/work"));
    assert!(!ids.contains(&"route/paused"));

    let mut edited = controller.config_snapshot();
    edited.route_groups[0].name = "Edited work group".into();
    edited.route_groups[0].enabled = false;
    controller.reload_config(edited, &secrets).await.unwrap();
    let disabled: Value = client
        .get(format!("http://{gateway}/v1/models"))
        .bearer_auth(LOCAL_TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!disabled["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|model| model["id"] == "route/work"));
    assert_eq!(
        controller.config_snapshot().route_groups[0].name,
        "Edited work group"
    );
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn route_group_affinity_precedes_a_later_matching_rule() {
    let (upstream, mock) = spawn_mock().await;
    let (controller, gateway, _) = start(config(upstream)).await;
    let client = Client::new();

    let (status, first) = post_json(
        &client,
        &gateway,
        "/v1/responses",
        body_for("/v1/responses", "Please affinity tool this issue"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(mock.calls.lock().unwrap()[0].model, "large");

    let (status, second) = post_json(
        &client,
        &gateway,
        "/v1/responses",
        json!({
            "model": "route/work",
            "previous_response_id": first["id"],
            "input": [
                { "type": "function_call", "call_id": "tool-bound", "name": "local_tool", "arguments": "{}" },
                { "type": "function_call_output", "call_id": "tool-bound", "output": { "error": "synthetic tool failure" } },
                { "role": "user", "content": [{ "type": "input_text", "text": "Translate this instead" }] }
            ]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    {
        let calls = mock.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].model, "large");
        assert_eq!(
            calls[1].model, "large",
            "tool-error rule cannot escape affinity"
        );
    }
    let telemetry = controller.telemetry().recent();
    let initial = telemetry
        .iter()
        .find(|row| row.reason_code == "group:work:affinity")
        .expect("the initial request selected the affinity rule");
    assert_eq!(initial.actual_model.as_deref(), Some("large"));
    assert_eq!(initial.route_group.as_deref(), Some("work"));
    assert_eq!(initial.matched_rule.as_deref(), Some("affinity"));
    let follow_up = telemetry
        .iter()
        .find(|row| row.reason_code == "state_affinity")
        .expect("the continuation is recorded as pinned");
    assert_eq!(follow_up.actual_model.as_deref(), Some("large"));
    assert_eq!(follow_up.route_group.as_deref(), Some("work"));
    assert_eq!(follow_up.matched_rule, None);
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn affinity_bound_outside_the_group_is_rejected_before_upstream_dispatch() {
    let (upstream, mock) = spawn_mock().await;
    let mut cfg = config(upstream);
    cfg.models
        .retain(|model| model.id == "large" || model.id == "native");
    let mut outside = cfg.models[0].clone();
    outside.id = "outside".into();
    outside.tier = Some(router_core::config::Tier::Flash);
    cfg.models.push(outside);
    cfg.route_groups.retain(|group| group.id == "work");
    cfg.route_groups[0].members = vec![member("p", "large"), member("pmsg", "native")];
    cfg.route_groups[0].rules.clear();
    cfg.route_groups[0].default_member = member("p", "large");
    cfg.validate_structure().unwrap();
    let (controller, gateway, _) = start(cfg).await;

    let (status, first) = post_json(
        &Client::new(),
        &gateway,
        "/v1/responses",
        json!({ "model": "fast", "input": "create an outside-bound response" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(mock.calls.lock().unwrap()[0].model, "outside");

    let (status, error) = post_json(
        &Client::new(),
        &gateway,
        "/v1/responses",
        json!({
            "model": "route/work",
            "previous_response_id": first["id"],
            "input": "continue"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["error"]["code"], "state_conflict");
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn chat_structured_output_protocol_rejection_keeps_the_selected_rule_in_telemetry() {
    let (upstream, mock) = spawn_mock().await;
    let (controller, gateway, _) = start(config(upstream)).await;
    let (status, error) = post_json(
        &Client::new(),
        &gateway,
        "/v1/chat/completions",
        json!({
            "model": "route/work",
            "messages": [{ "role": "user", "content": "emit structured data" }],
            "response_format": { "type": "json_object" }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{error}");
    assert_eq!(error["error"]["code"], "unsupported_protocol");
    assert!(mock.calls.lock().unwrap().is_empty());

    let row = controller.telemetry().recent().pop().unwrap();
    assert_eq!(row.status, "rejected");
    assert_eq!(row.error_code.as_deref(), Some("unsupported_protocol"));
    assert_eq!(row.route_group.as_deref(), Some("work"));
    assert_eq!(row.matched_rule.as_deref(), Some("structured"));
    assert_eq!(row.actual_model, None);
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn route_group_chat_sse_records_group_rule_and_actual_model() {
    let (upstream, mock) = spawn_mock().await;
    let (controller, gateway, _) = start(config(upstream)).await;
    let response = Client::new()
        .post(format!("http://{gateway}/v1/chat/completions"))
        .bearer_auth(LOCAL_TOKEN)
        .json(&json!({
            "model": "route/work",
            "stream": true,
            "messages": [{ "role": "user", "content": "Please debug this issue" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .starts_with("text/event-stream"));
    let stream = response.text().await.unwrap();
    assert!(stream.contains("offline streamed response"), "{stream}");
    assert_eq!(mock.calls.lock().unwrap()[0].model, "large");

    let row = controller.telemetry().recent().pop().unwrap();
    assert_eq!(row.status, "completed");
    assert_eq!(row.reason_code, "group:work:debug");
    assert_eq!(row.route_group.as_deref(), Some("work"));
    assert_eq!(row.matched_rule.as_deref(), Some("debug"));
    assert_eq!(row.actual_model.as_deref(), Some("large"));
    assert!(row.usage.is_complete());
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn route_group_errors_are_strict_and_never_request_an_alternate_member() {
    let (upstream, mock) = spawn_mock().await;
    let mut cfg = config(upstream);
    cfg.models
        .iter_mut()
        .find(|model| model.id == "small")
        .unwrap()
        .capabilities
        .images = false;
    cfg.route_groups[0].rules.insert(
        0,
        RouteRule {
            id: "images".into(),
            name: "images".into(),
            match_mode: RouteMatchMode::Any,
            conditions: vec![RouteCondition::HasImages],
            target: member("p", "small"),
            fallback_members: Vec::new(),
        },
    );
    cfg.models
        .iter_mut()
        .find(|model| model.id == "small")
        .unwrap()
        .max_output_tokens = 32;
    cfg.validate_structure().unwrap();
    let (controller, gateway, _) = start(cfg).await;
    let client = Client::new();

    let (status, image_error) = post_json(
        &client,
        &gateway,
        "/v1/responses",
        json!({
            "model": "route/work",
            "input": [{ "role": "user", "content": [
                { "type": "input_text", "text": "inspect this" },
                { "type": "input_image", "image_url": "https://example.invalid/image.png" }
            ] }]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{image_error}");
    assert_eq!(image_error["error"]["code"], "capability_filter");

    let (status, output_error) = post_json(
        &client,
        &gateway,
        "/v1/responses",
        json!({ "model": "route/work", "max_output_tokens": 128, "input": "simple request" }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{output_error}");
    assert_eq!(output_error["error"]["code"], "context_limit");

    let (status, wire_error) = post_json(
        &client,
        &gateway,
        "/v1/responses",
        json!({ "model": "route/work", "input": "wire-only request" }),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{wire_error}");
    assert_eq!(wire_error["error"]["code"], "unsupported_protocol");
    assert!(
        mock.calls.lock().unwrap().is_empty(),
        "strict route failures must not escape to another member"
    );
    let rejected = controller.telemetry().recent();
    assert_eq!(rejected.len(), 3);
    assert!(rejected.iter().all(|row| row.status == "rejected"));
    for (code, rule) in [
        ("capability_filter", "images"),
        ("context_limit", "default"),
        ("unsupported_protocol", "wire-only"),
    ] {
        let row = rejected
            .iter()
            .find(|row| row.error_code.as_deref() == Some(code))
            .unwrap_or_else(|| panic!("missing rejection telemetry for {code}"));
        assert_eq!(row.route_group.as_deref(), Some("work"));
        assert_eq!(row.matched_rule.as_deref(), Some(rule));
        assert_eq!(
            row.actual_model, None,
            "a rejected selection was not dispatched"
        );
    }
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn budget_rejection_is_returned_for_the_selected_member_without_fallback() {
    let (upstream, mock) = spawn_mock().await;
    let mut cfg = config(upstream);
    cfg.routing.max_request_cost_usd = Some(0.0000000001);
    cfg.validate_structure().unwrap();
    let (controller, gateway, _) = start(cfg).await;

    let (status, error) = post_json(
        &Client::new(),
        &gateway,
        "/v1/responses",
        body_for("/v1/responses", "ordinary default task"),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{error}");
    assert_eq!(error["error"]["code"], "budget_limit");
    assert!(mock.calls.lock().unwrap().is_empty());
    let row = controller.telemetry().recent().pop().unwrap();
    assert_eq!(row.status, "rejected");
    assert_eq!(row.error_code.as_deref(), Some("budget_limit"));
    assert_eq!(row.route_group.as_deref(), Some("work"));
    assert_eq!(row.matched_rule.as_deref(), Some("default"));
    assert_eq!(row.actual_model, None);
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn connect_failure_does_not_switch_to_another_group_member() {
    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_address = dead_listener.local_addr().unwrap();
    drop(dead_listener);
    let (upstream, mock) = spawn_mock().await;
    let mut cfg = config(upstream);
    let mut dead_provider = cfg.providers[0].clone();
    dead_provider.name = "dead".into();
    dead_provider.base_url = format!("http://{dead_address}/v1");
    cfg.providers.push(dead_provider);
    let mut dead_model = cfg.models[0].clone();
    dead_model.provider = "dead".into();
    dead_model.id = "unreachable".into();
    cfg.models.push(dead_model);
    cfg.route_groups[0].members = vec![member("dead", "unreachable"), member("p", "large")];
    cfg.route_groups[0].rules.clear();
    cfg.route_groups[0].default_member = member("dead", "unreachable");
    cfg.validate_structure().unwrap();
    let (controller, gateway, _) = start(cfg).await;

    let (status, body) = post_json(
        &Client::new(),
        &gateway,
        "/v1/responses",
        body_for("/v1/responses", "ordinary default task"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["error"]["code"], "upstream_unavailable");
    assert!(mock.calls.lock().unwrap().is_empty());
    let row = controller.telemetry().recent().pop().unwrap();
    assert_eq!(row.actual_model.as_deref(), Some("unreachable"));
    assert_eq!(row.reason_code, "group:work:default");
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn upstream_429_is_not_retried_on_another_group_member() {
    let (upstream, mock) = spawn_mock().await;
    *mock.status.lock().unwrap() = StatusCode::TOO_MANY_REQUESTS;
    let (controller, gateway, _) = start(config(upstream)).await;
    let (status, body) = post_json(
        &Client::new(),
        &gateway,
        "/v1/responses",
        body_for("/v1/responses", "Translate this paragraph"),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    {
        let calls = mock.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].model, "third");
    }
    let row = controller.telemetry().recent().pop().unwrap();
    assert_eq!(row.actual_model.as_deref(), Some("third"));
    assert_eq!(row.reason_code, "group:work:translate");
    assert_eq!(row.route_group.as_deref(), Some("work"));
    assert_eq!(row.matched_rule.as_deref(), Some("translate"));
    assert_eq!(row.status, "upstream_error_status");
    assert_eq!(row.error_code.as_deref(), Some("upstream_rate_limited"));
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn upstream_5xx_is_not_retried_on_another_group_member() {
    let (upstream, mock) = spawn_mock().await;
    *mock.status.lock().unwrap() = StatusCode::INTERNAL_SERVER_ERROR;
    let (controller, gateway, _) = start(config(upstream)).await;
    let (status, body) = post_json(
        &Client::new(),
        &gateway,
        "/v1/responses",
        body_for("/v1/responses", "Translate this paragraph"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["error"]["code"], "upstream_unavailable");
    {
        let calls = mock.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].model, "third");
    }
    let row = controller.telemetry().recent().pop().unwrap();
    assert_eq!(row.actual_model.as_deref(), Some("third"));
    assert_eq!(row.reason_code, "group:work:translate");
    assert_eq!(row.route_group.as_deref(), Some("work"));
    assert_eq!(row.matched_rule.as_deref(), Some("translate"));
    assert_eq!(row.status, "upstream_error_status");
    assert_eq!(row.error_code.as_deref(), Some("upstream_unavailable"));
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn basic_slots_hot_reload_and_empty_persistence_survive_restart_over_http() {
    let (upstream, mock) = spawn_mock().await;
    let temp = TempConfigDir::new();
    let path = temp.config_path();
    let (controller, gateway, secrets) = start(config(upstream)).await;
    let client = Client::new();

    let mut explicit = controller.config_snapshot();
    for model in &mut explicit.models {
        model.tier = None;
    }
    explicit.routing.basic_routing = Some(BasicRoutingConfig {
        flash: vec![member("p", "third")],
        flagship: vec![member("p", "third")],
    });
    let persist_path = path.clone();
    controller
        .reload_config_persist(explicit, &secrets, move |cfg| {
            std::fs::write(
                persist_path,
                cfg.to_toml_string().map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())
        })
        .await
        .unwrap();

    let mut strong_response = Value::Null;
    for (alias, tier) in [("fast", Tier::Flash), ("strong", Tier::Flagship)] {
        let (status, body) = post_json(
            &client,
            &gateway,
            "/v1/responses",
            json!({
                "model": alias, "input": "hello"
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["model"], "third");
        assert_eq!(
            controller.telemetry().recent_limited(1)[0].target_tier,
            Some(tier)
        );
        if alias == "strong" {
            strong_response = body;
        }
    }
    let mut compatible = controller.config_snapshot();
    compatible.routing.affinity_capacity += 1;
    controller
        .reload_config(compatible, &secrets)
        .await
        .unwrap();
    let (status, body) = post_json(
        &client,
        &gateway,
        "/v1/responses",
        json!({
            "model": "strong", "input": "continue", "previous_response_id": strong_response["id"]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["model"], "third");
    assert_eq!(
        controller.telemetry().recent_limited(1)[0].target_tier,
        Some(Tier::Flagship)
    );
    assert_eq!(
        controller.telemetry().recent_limited(1)[0].reason_code,
        "state_affinity"
    );

    let mut empty = controller.config_snapshot();
    empty.routing.basic_routing = Some(BasicRoutingConfig::default());
    let persist_path = path.clone();
    controller
        .reload_config_persist(empty, &secrets, move |cfg| {
            std::fs::write(
                persist_path,
                cfg.to_toml_string().map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let reloaded = Config::from_file(&path).unwrap();
    assert_eq!(
        reloaded.routing.basic_routing,
        Some(BasicRoutingConfig::default())
    );
    assert!(reloaded.available_aliases().is_empty());
    controller.stop().await.unwrap();

    // A new controller loads the persisted empty object, not legacy pool inference.
    let (controller, gateway, _) = start(reloaded).await;
    let before = mock.calls.lock().unwrap().len();
    for entry in ["/v1/responses", "/v1/messages", "/v1/chat/completions"] {
        for alias in ["auto", "fast", "strong"] {
            let mut request = body_for(entry, "hello");
            request["model"] = json!(alias);
            let (status, body) = post_json(&client, &gateway, entry, request).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
            if entry == "/v1/messages" {
                // Anthropic's error envelope does not expose a separate code;
                // the gateway includes the stable code prefix in error.message.
                assert!(
                    body["error"]["message"]
                        .as_str()
                        .unwrap()
                        .starts_with("[no_qualified_candidate]"),
                    "{body}"
                );
            } else {
                assert_eq!(body["error"]["code"], "no_qualified_candidate", "{body}");
            }
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("基础智能路由"),
                "{body}"
            );
        }
    }
    assert_eq!(mock.calls.lock().unwrap().len(), before);
    for format in ["", "?format=antigravity"] {
        let body: Value = client
            .get(format!("http://{gateway}/v1/models{format}"))
            .bearer_auth(LOCAL_TOKEN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let rows = if format.is_empty() {
            body["data"].as_array().unwrap()
        } else {
            body["list"].as_array().unwrap()
        };
        let key = if format.is_empty() { "id" } else { "modelId" };
        assert_eq!(rows.len(), 1, "{body}");
        assert_eq!(rows[0][key], "route/work");
    }
    let (status, body) = post_json(
        &client,
        &gateway,
        "/v1/responses",
        body_for("/v1/responses", "hello"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["model"], "small");
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn persisted_route_group_edit_disable_and_delete_change_live_http_behavior() {
    let (upstream, mock) = spawn_mock().await;
    let temp = TempConfigDir::new();
    let config_path = temp.config_path();
    let initial = config(upstream);
    std::fs::write(&config_path, initial.to_toml_string().unwrap()).unwrap();
    let loaded = Config::from_file(&config_path).unwrap();
    let (controller, gateway, secrets) = start(loaded).await;
    let client = Client::new();

    let mut edited = controller.config_snapshot();
    edited.route_groups[0].name = "Persisted edited group".into();
    let persist_path = config_path.clone();
    controller
        .reload_config_persist(edited, &secrets, move |cfg| {
            let text = cfg.to_toml_string().map_err(|error| error.to_string())?;
            std::fs::write(persist_path, text).map_err(|error| error.to_string())
        })
        .await
        .unwrap();
    let reloaded = Config::from_file(&config_path).unwrap();
    assert_eq!(reloaded.route_groups[0].name, "Persisted edited group");
    assert_eq!(
        controller.config_snapshot().route_groups[0].name,
        "Persisted edited group"
    );
    let (status, body) = post_json(
        &client,
        &gateway,
        "/v1/responses",
        body_for("/v1/responses", "Translate this paragraph"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let mut disabled = controller.config_snapshot();
    disabled.route_groups[0].enabled = false;
    let persist_path = config_path.clone();
    controller
        .reload_config_persist(disabled, &secrets, move |cfg| {
            let text = cfg.to_toml_string().map_err(|error| error.to_string())?;
            std::fs::write(persist_path, text).map_err(|error| error.to_string())
        })
        .await
        .unwrap();
    let reloaded = Config::from_file(&config_path).unwrap();
    assert!(!reloaded.route_groups[0].enabled);
    let models: Value = client
        .get(format!("http://{gateway}/v1/models"))
        .bearer_auth(LOCAL_TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!models["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|model| model["id"] == "route/work"));
    let calls_before_disabled_request = mock.calls.lock().unwrap().len();
    let (status, body) = post_json(
        &client,
        &gateway,
        "/v1/responses",
        body_for("/v1/responses", "Translate while disabled"),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"]["code"], "no_qualified_candidate");
    assert_eq!(
        mock.calls.lock().unwrap().len(),
        calls_before_disabled_request
    );

    let mut deleted = controller.config_snapshot();
    deleted.route_groups.retain(|group| group.id != "work");
    let persist_path = config_path.clone();
    controller
        .reload_config_persist(deleted, &secrets, move |cfg| {
            let text = cfg.to_toml_string().map_err(|error| error.to_string())?;
            std::fs::write(persist_path, text).map_err(|error| error.to_string())
        })
        .await
        .unwrap();
    let reloaded = Config::from_file(&config_path).unwrap();
    assert!(reloaded.route_groups.iter().all(|group| group.id != "work"));
    let models: Value = client
        .get(format!("http://{gateway}/v1/models"))
        .bearer_auth(LOCAL_TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!models["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|model| model["id"] == "route/work"));
    let (status, body) = post_json(
        &client,
        &gateway,
        "/v1/responses",
        body_for("/v1/responses", "Translate after deletion"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "invalid_model_alias");
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn enabled_connect_unaccepted_fallback_works_on_three_ingresses_and_sse() {
    for path in ["/v1/responses", "/v1/messages", "/v1/chat/completions"] {
        for stream in [false, true] {
            let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let dead_address = dead.local_addr().unwrap();
            drop(dead);
            let (upstream, mock) = spawn_mock().await;
            let mut cfg = config(upstream);
            let mut dead_provider = cfg.providers[0].clone();
            dead_provider.name = "dead".into();
            dead_provider.base_url = format!("http://{dead_address}/v1");
            cfg.providers.push(dead_provider);
            let mut dead_model = cfg.models[0].clone();
            dead_model.provider = "dead".into();
            dead_model.id = "unreachable".into();
            cfg.models.push(dead_model);
            cfg.routing.cross_provider_fallback_destinations = vec!["p".into()];
            cfg.route_groups[0]
                .members
                .push(member("dead", "unreachable"));
            let mut selected = keyword_rule("fallback", "ordinary", "dead", "unreachable");
            selected.fallback_members = vec![member("p", "large"), member("p", "third")];
            cfg.route_groups[0].rules = vec![selected];
            cfg.route_groups[0].allow_member_fallback = true;
            // Persist/reopen only a temporary config; the restored chain is used.
            let temp = TempConfigDir::new();
            std::fs::write(temp.config_path(), cfg.to_toml_string().unwrap()).unwrap();
            let cfg = Config::from_file(&temp.config_path()).unwrap();
            let (controller, gateway, _) = start(cfg).await;
            let mut body = body_for(path, "ordinary task");
            body["stream"] = json!(stream);
            let mut request = Client::new().post(format!("http://{gateway}{path}"));
            request = if path == "/v1/messages" {
                request
                    .header("x-api-key", LOCAL_TOKEN)
                    .header("anthropic-version", "2023-06-01")
            } else {
                request.bearer_auth(LOCAL_TOKEN)
            };
            let response = request.json(&body).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path} stream={stream}");
            assert_eq!(
                response.headers()["x-router-reason"],
                "group:work:fallback:fallback"
            );
            let text = response.text().await.unwrap();
            assert!(
                text.contains(if stream {
                    "offline streamed response"
                } else {
                    "offline mock response"
                }),
                "{path}: {text}"
            );
            let calls = mock.calls.lock().unwrap().clone();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].model, "large");
            let row = controller.telemetry().recent().pop().unwrap();
            assert_eq!(row.actual_model.as_deref(), Some("large"));
            assert_eq!(row.attempts, 2);
            assert_eq!(row.reason_code, "group:work:fallback:fallback");
            assert_eq!(row.matched_rule.as_deref(), Some("fallback"));
            assert_eq!(row.route_group.as_deref(), Some("work"));
            assert_eq!(row.target_tier, Some(router_core::config::Tier::Flagship));
            controller.stop().await.unwrap();
        }
    }
}

#[tokio::test]
async fn enabled_fallback_never_retries_http_429_500_or_accepted_stream_interruptions() {
    for path in ["/v1/responses", "/v1/messages", "/v1/chat/completions"] {
        for (upstream_status, truncated) in [
            (StatusCode::TOO_MANY_REQUESTS, false),
            (StatusCode::INTERNAL_SERVER_ERROR, false),
            (StatusCode::OK, true),
        ] {
            let (upstream, mock) = spawn_mock().await;
            *mock.status.lock().unwrap() = upstream_status;
            *mock.truncate_stream.lock().unwrap() = truncated;
            let mut cfg = config(upstream);
            cfg.route_groups[0].rules.clear();
            cfg.route_groups[0].allow_member_fallback = true;
            cfg.route_groups[0].default_fallbacks =
                vec![member("p", "large"), member("p", "third")];
            let (controller, gateway, _) = start(cfg).await;
            let mut body = body_for(path, "ordinary task");
            body["stream"] = json!(truncated);
            let (status, response) = post_json(&Client::new(), &gateway, path, body).await;
            assert_eq!(
                status,
                if upstream_status == StatusCode::TOO_MANY_REQUESTS {
                    upstream_status
                } else if truncated {
                    StatusCode::OK
                } else {
                    StatusCode::BAD_GATEWAY
                },
                "{path}: {response}"
            );
            if truncated {
                assert!(
                    response["raw"]
                        .as_str()
                        .unwrap()
                        .contains("upstream_missing_terminal"),
                    "{response}"
                );
            }
            let calls = mock.calls.lock().unwrap().clone();
            assert_eq!(calls.len(), 1, "{path} {upstream_status} must not retry");
            assert_eq!(calls[0].model, "small");
            let row = controller.telemetry().recent().pop().unwrap();
            assert_eq!(row.attempts, 1);
            assert_eq!(row.reason_code, "group:work:default");
            assert_eq!(row.matched_rule.as_deref(), Some("default"));
            if truncated {
                assert_ne!(row.status, "completed");
            }
            controller.stop().await.unwrap();
        }
    }
}

#[tokio::test]
async fn enabled_preflight_fallback_routes_only_the_first_qualified_member() {
    let (upstream, mock) = spawn_mock().await;
    let mut cfg = config(upstream);
    cfg.route_groups[0].rules.clear();
    cfg.route_groups[0].allow_member_fallback = true;
    cfg.route_groups[0].default_fallbacks = vec![member("p", "third"), member("p", "large")];
    cfg.models[0].capabilities.images = false;
    let (controller, gateway, _) = start(cfg).await;
    let (status, response) = post_json(
        &Client::new(),
        &gateway,
        "/v1/responses",
        json!({
            "model":"route/work", "input":[{"role":"user","content":[
                {"type":"input_image","image_url":"data:image/png;base64,AA=="}]}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
    assert_eq!(mock.calls.lock().unwrap()[0].model, "third");
    let row = controller.telemetry().recent().pop().unwrap();
    assert_eq!(row.attempts, 1);
    assert_eq!(row.reason_code, "group:work:default:fallback");
    assert_eq!(row.matched_rule.as_deref(), Some("default"));
    controller.stop().await.unwrap();
}
