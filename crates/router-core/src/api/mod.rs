pub mod auth;
pub mod chat;
pub mod chat_request;
pub mod chat_response;
pub mod chat_stream;
pub mod chat_translate;
pub mod common;
pub mod errors;
pub mod messages;
pub mod messages_bridge;
pub mod responses;
mod stream_end;
mod tool_history;

use std::sync::{Arc, RwLock as StdRwLock};
use std::time::Duration;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::Uri;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use tokio::sync::{watch, Semaphore};

use crate::affinity::AffinityStore;
use crate::api::auth::authenticate_request;
use crate::api::errors::GatewayError;
use crate::config::{Config, ModelAlias, Protocol, ResolvedSecrets, Tier};
use crate::routing::RuntimeModeOverride;
use crate::telemetry::TelemetryHub;
use crate::upstream::client::UpstreamClient;

pub struct AppState {
    pub config: Config,
    pub secrets: ResolvedSecrets,
    pub affinity: Arc<AffinityStore>,
    pub telemetry: Arc<TelemetryHub>,
    pub mode_override: Arc<StdRwLock<RuntimeModeOverride>>,
    /// Runtime control only; never persisted into client or gateway configuration.
    pub auto_route_target: Arc<StdRwLock<String>>,
    pub upstream: UpstreamClient,
    pub concurrency: Arc<Semaphore>,
    pub shutdown_rx: watch::Receiver<bool>,
}

impl AppState {
    pub fn new(
        config: Config,
        secrets: ResolvedSecrets,
        shutdown_rx: watch::Receiver<bool>,
    ) -> Result<Self, String> {
        let affinity = Arc::new(AffinityStore::new(
            Duration::from_secs(config.routing.affinity_ttl_secs),
            config.routing.affinity_capacity,
        ));
        let telemetry = Arc::new(TelemetryHub::default());
        let mode_override = Arc::new(StdRwLock::new(RuntimeModeOverride::Auto));
        Self::with_shared(
            config,
            secrets,
            shutdown_rx,
            telemetry,
            affinity,
            mode_override,
        )
    }

    pub fn with_shared(
        config: Config,
        secrets: ResolvedSecrets,
        shutdown_rx: watch::Receiver<bool>,
        telemetry: Arc<TelemetryHub>,
        affinity: Arc<AffinityStore>,
        mode_override: Arc<StdRwLock<RuntimeModeOverride>>,
    ) -> Result<Self, String> {
        let upstream = UpstreamClient::new(&config)?;
        let concurrency = Arc::new(Semaphore::new(config.server.max_concurrency));
        telemetry.set_bandit_config(config.routing.bandit.clone());
        Ok(Self {
            config,
            secrets,
            affinity,
            telemetry,
            mode_override,
            auto_route_target: Arc::new(StdRwLock::new("auto".into())),
            upstream,
            concurrency,
            shutdown_rx,
        })
    }
}

pub fn build_router(state: Arc<AppState>) -> Router {
    let mut router = Router::new()
        .route("/health", get(handle_health))
        .route("/v1/models", get(handle_models));

    if state.config.server.responses {
        router = router.route("/v1/responses", post(responses::handle_responses));
    }
    if state.config.server.messages {
        router = router
            .route("/v1/messages", post(messages::handle_messages))
            .route(
                "/v1/messages/count_tokens",
                post(messages::handle_count_tokens),
            );
    }
    if state.config.server.chat_enabled() {
        router = router.route("/v1/chat/completions", post(chat::handle_chat_completions));
    }

    router.with_state(state)
}

/// Local liveness and static candidate inventory, not an upstream probe.
async fn handle_health(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let cfg = &state.config;
    let tiers = |enabled, protocols: &[Protocol]| {
        json!({
            "flash": enabled && cfg.has_upstream_tier(protocols, Some(Tier::Flash)),
            "flagship": enabled && cfg.has_upstream_tier(protocols, Some(Tier::Flagship)),
        })
    };
    let responses = cfg.server.responses;
    let messages = cfg.server.messages;
    let chat = cfg.server.chat_enabled();
    let served = (responses && cfg.has_upstream_tier(&[Protocol::Responses], None))
        || ((messages || chat)
            && cfg.has_upstream_tier(&[Protocol::Responses, Protocol::Messages], None));
    Json(json!({
        "status": if served { "ok" } else { "degraded" },
        "endpoints": {"responses": responses, "messages": messages, "count_tokens": messages, "chat": chat},
        "tiers": {
            "responses": tiers(true, &[Protocol::Responses]),
            "messages": tiers(true, &[Protocol::Messages]),
        },
        "serving_candidates": {
            "responses": tiers(responses, &[Protocol::Responses]),
            "messages": tiers(messages, &[Protocol::Messages, Protocol::Responses]),
            "count_tokens": tiers(messages, &[Protocol::Messages]),
            "chat": tiers(chat, &[Protocol::Responses, Protocol::Messages]),
        },
        "upstream_probe": "not_checked",
    }))
}

/// Reads the `format` query parameter, which selects a client-specific listing.
/// Antigravity fetches `/v1/models?format=antigravity`.
fn requested_models_format(uri: &Uri) -> Option<String> {
    let query = uri.query()?;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "format" {
                return Some(v.to_string());
            }
        }
    }
    None
}

async fn handle_models(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<impl IntoResponse, GatewayError> {
    // Every listing, in every format, requires the local gateway token.
    let default_proto = if state.config.server.responses {
        Protocol::Responses
    } else {
        Protocol::Messages
    };
    authenticate_request(&headers, &state.secrets.local_token, default_proto, true)?;

    let data: Vec<serde_json::Value> = state
        .config
        .available_aliases()
        .into_iter()
        .map(|alias| alias.as_str().to_string())
        .chain(state.config.available_route_group_models())
        .map(|model| {
            json!({
                "id": model,
                "object": "model",
                "created": 0,
                "owned_by": "model-router",
            })
        })
        .collect();

    if requested_models_format(&uri).as_deref() == Some("antigravity") {
        return Ok(Json(antigravity_models(&state.config)));
    }
    if requested_models_format(&uri).as_deref() == Some("codex") {
        return Ok(Json(codex_models(&state.config)));
    }

    Ok(Json(json!({
        "object": "list",
        "data": data,
    })))
}

/// Codex consumes a model catalog, not the OpenAI-compatible `data` listing.
fn codex_models(config: &Config) -> serde_json::Value {
    let mut models = Vec::new();
    for alias in config.available_aliases() {
        let tiers: &[_] = match alias {
            ModelAlias::Auto => &[Tier::Flash, Tier::Flagship],
            ModelAlias::Fast => &[Tier::Flash],
            ModelAlias::Strong => &[Tier::Flagship],
        };
        let serving: Vec<_> = tiers
            .iter()
            .flat_map(|&tier| config.effective_basic_tier_models(tier))
            .filter(|m| m.capabilities.text && config.provider_by_name(&m.provider).is_some())
            .collect();
        models.push(codex_model_entry(
            alias.as_str(),
            alias.as_str(),
            &format!("Model Router {} 路由", alias.as_str()),
            models.len() + 1,
            &serving,
        ));
    }
    for group in config.route_groups.iter().filter(|group| group.enabled) {
        let serving: Vec<_> = config
            .models
            .iter()
            .filter(|m| {
                group.contains_member(&m.provider, &m.id)
                    && m.capabilities.text
                    && config.provider_by_name(&m.provider).is_some()
            })
            .collect();
        models.push(codex_model_entry(
            &group.external_model(),
            &group.name,
            &group.description,
            models.len() + 1,
            &serving,
        ));
    }
    json!({ "models": models })
}

fn codex_model_entry(
    slug: &str,
    display_name: &str,
    description: &str,
    priority: usize,
    serving: &[&crate::config::ModelConfig],
) -> serde_json::Value {
    let images = !serving.is_empty() && serving.iter().all(|m| m.capabilities.images);
    json!({
        "slug": slug,
        "display_name": display_name,
        "description": description,
        "base_instructions": "",
        "supported_reasoning_levels": [
            {"effort": "low", "description": ""},
            {"effort": "medium", "description": ""},
            {"effort": "high", "description": ""},
            {"effort": "xhigh", "description": ""},
        ],
        "shell_type": "unified_exec",
        "visibility": "list",
        "supported_in_api": true,
        "priority": priority,
        "support_verbosity": false,
        "truncation_policy": {"mode": "tokens", "limit": 10000},
        "experimental_supported_tools": [],
        "context_window": serving.iter().map(|m| m.context_window).min().unwrap_or(128_000),
        "input_modalities": if images { vec!["text", "image"] } else { vec!["text"] },
    })
}

/// The listing Antigravity expects: a flat list keyed by `modelId`, with the
/// context and output limits it uses to size requests.
fn antigravity_models(config: &Config) -> serde_json::Value {
    let mut list: Vec<serde_json::Value> = Vec::new();
    for alias in config.available_aliases() {
        // Which models the router may pick for this alias. `auto` may land on
        // either tier; the manual aliases name one.
        let tiers: &[_] = match alias {
            ModelAlias::Auto => &[Tier::Flash, Tier::Flagship],
            ModelAlias::Fast => &[Tier::Flash],
            ModelAlias::Strong => &[Tier::Flagship],
        };
        // Limits must come from assigned candidates, never unassigned pool assets.
        let serving: Vec<_> = tiers
            .iter()
            .flat_map(|&tier| config.effective_basic_tier_models(tier))
            .filter(|m| m.capabilities.text && config.provider_by_name(&m.provider).is_some())
            .collect();
        let mut max_tokens = u64::MAX;
        let mut max_output = u64::MAX;
        let mut images = true;
        for m in &serving {
            max_tokens = max_tokens.min(m.context_window);
            max_output = max_output.min(m.max_output_tokens);
            images = images && m.capabilities.images;
        }
        if max_tokens == u64::MAX {
            max_tokens = 128_000;
            max_output = 8_192;
        }
        list.push(json!({
            "modelId": alias.as_str(),
            "displayName": alias.as_str(),
            "maxTokens": max_tokens,
            "maxOutputTokens": max_output,
            "supportsImages": images,
            "supportsThinking": true,
        }));
    }
    for group in config.route_groups.iter().filter(|group| group.enabled) {
        let serving: Vec<_> = config
            .models
            .iter()
            .filter(|model| group.contains_member(&model.provider, &model.id))
            .collect();
        list.push(json!({
            "modelId": group.external_model(),
            "displayName": group.name,
            "maxTokens": serving.iter().map(|model| model.context_window).min().unwrap_or(0),
            "maxOutputTokens": serving.iter().map(|model| model.max_output_tokens).min().unwrap_or(0),
            "supportsImages": !serving.is_empty() && serving.iter().all(|model| model.capabilities.images),
            "supportsThinking": true,
        }));
    }
    json!({ "list": list })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{BasicRoutingConfig, RouteGroup, RouteMember};

    fn config() -> Config {
        Config::from_toml_str(include_str!("../../../../config.example.toml")).unwrap()
    }

    fn group(config: &Config, id: &str, enabled: bool) -> RouteGroup {
        let members: Vec<_> = config.models[..2]
            .iter()
            .map(|m| RouteMember {
                provider: m.provider.clone(),
                id: m.id.clone(),
            })
            .collect();
        serde_json::from_value(json!({
            "id": id, "name": "工作组", "description": "按规则路由", "enabled": enabled,
            "members": members, "default_member": members[0],
            "on_no_match": "default"
        }))
        .unwrap()
    }

    #[test]
    fn codex_catalog_has_required_fields_and_only_enabled_models() {
        let mut cfg = config();
        cfg.route_groups = vec![group(&cfg, "work", true), group(&cfg, "disabled", false)];
        let catalog = codex_models(&cfg);
        let models = catalog["models"].as_array().unwrap();
        assert_eq!(models.len(), cfg.available_aliases().len() + 1);
        assert_eq!(
            models
                .iter()
                .map(|m| m["slug"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["auto", "fast", "strong", "route/work"]
        );
        for (i, model) in models.iter().enumerate() {
            for key in [
                "slug",
                "display_name",
                "base_instructions",
                "supported_reasoning_levels",
                "shell_type",
                "visibility",
                "supported_in_api",
                "priority",
                "support_verbosity",
                "truncation_policy",
                "experimental_supported_tools",
                "context_window",
                "input_modalities",
                "description",
            ] {
                assert!(model.get(key).is_some(), "missing {key}: {model}");
            }
            assert_eq!(model["priority"], i + 1);
            assert_eq!(model["base_instructions"], "");
            assert_eq!(model["shell_type"], "unified_exec");
            assert_eq!(model["visibility"], "list");
            assert_eq!(model["supported_in_api"], true);
            assert_eq!(model["support_verbosity"], false);
            assert_eq!(
                model["truncation_policy"],
                json!({"mode": "tokens", "limit": 10000})
            );
            assert_eq!(model["experimental_supported_tools"], json!([]));
            assert_eq!(
                model["supported_reasoning_levels"],
                json!([
                    {"effort": "low", "description": ""},
                    {"effort": "medium", "description": ""},
                    {"effort": "high", "description": ""},
                    {"effort": "xhigh", "description": ""}
                ])
            );
            for key in [
                "apply_patch_tool_type",
                "supports_search_tool",
                "multi_agent_version",
            ] {
                assert!(model.get(key).is_none());
            }
        }
        assert_eq!(models[3]["display_name"], "工作组");
    }

    #[test]
    fn codex_catalog_limits_use_serving_members_not_unassigned_assets() {
        let mut cfg = config();
        let member = |i: usize| RouteMember {
            provider: cfg.models[i].provider.clone(),
            id: cfg.models[i].id.clone(),
        };
        cfg.routing.basic_routing = Some(BasicRoutingConfig {
            flash: vec![member(0)],
            flagship: vec![member(1)],
        });
        cfg.models[0].context_window = 64_000;
        cfg.models[1].context_window = 256_000;
        cfg.models[1].capabilities.images = false;
        // An unassigned pool asset must not shrink basic aliases.
        cfg.models[2].context_window = 1;
        cfg.route_groups = vec![group(&cfg, "work", true)];
        let catalog = codex_models(&cfg);
        let models = catalog["models"].as_array().unwrap();
        assert_eq!(models[0]["context_window"], 64_000);
        assert_eq!(models[1]["context_window"], 64_000);
        assert_eq!(models[2]["context_window"], 256_000);
        assert_eq!(models[3]["context_window"], 64_000);
        assert_eq!(models[0]["input_modalities"], json!(["text"]));
        assert_eq!(models[1]["input_modalities"], json!(["text", "image"]));
        assert_eq!(models[3]["input_modalities"], json!(["text"]));
        // Non-text members and missing providers cannot determine catalog limits.
        cfg.models[0].capabilities.text = false;
        cfg.providers.retain(|p| p.name != cfg.models[1].provider);
        let catalog = codex_models(&cfg);
        let group = catalog["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["slug"] == "route/work")
            .unwrap();
        assert_eq!(group["context_window"], 128_000);
        assert_eq!(group["input_modalities"], json!(["text"]));
        cfg.models.clear();
        cfg.route_groups.clear();
        assert_eq!(codex_models(&cfg), json!({"models": []}));
    }

    #[tokio::test]
    async fn codex_catalog_endpoint_keeps_auth_and_accepts_client_version() {
        let cfg = config();
        let secrets = ResolvedSecrets {
            local_token: crate::config::SecretString::new("catalog-test-token"),
            provider_keys: Default::default(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (addr, shutdown, handle) = crate::spawn_gateway(cfg, secrets, listener).unwrap();
        let client = reqwest::Client::new();
        let url = format!("http://{addr}/v1/models?format=codex&client_version=0.171.0");
        let denied = client.get(&url).send().await.unwrap();
        assert_eq!(denied.status(), 401);
        let response = client
            .get(&url)
            .bearer_auth("catalog-test-token")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let body: serde_json::Value = response.json().await.unwrap();
        assert_eq!(body["models"][0]["slug"], "auto");
        assert!(body.get("data").is_none());
        shutdown.send(true).unwrap();
        handle.await.unwrap().unwrap();
    }
}
