//! Headless client connection snippet generator for Claude Code, Codex CLI, and OpenCode.
//!
//! Never reads or prints raw secret values — always emits `$<token_env>` / placeholder
//! references so terminal logs and screenshots stay safe.

use std::net::SocketAddr;

use router_core::config::Config;

use crate::cli::{ConnectClient, ConnectOptions};

fn claude_code_model_alias(target_model: &str) -> String {
    let trimmed = target_model.trim();
    if let Some(id) = trimmed.strip_prefix("route/") {
        if !id.is_empty() {
            return format!("route-{id}/claude-sonnet-4-6");
        }
    }
    match trimmed {
        "auto" => "rostercast-auto/claude-sonnet-4-6".to_string(),
        "fast" => "rostercast-fast/claude-haiku-4-5".to_string(),
        "strong" => "rostercast-strong/claude-opus-4-6".to_string(),
        other => other.to_string(),
    }
}

/// Computes the client-reachable base URL (no trailing `/v1`), mapping unspecified
/// bind addresses (`0.0.0.0` / `::`) to `127.0.0.1` unless `--base-url` is provided.
pub fn resolve_client_base_url(cfg: &Config, override_url: Option<&str>) -> (String, bool) {
    if let Some(raw) = override_url {
        let trimmed = raw.trim().trim_end_matches('/');
        let base = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
        return (base.to_string(), false);
    }
    if let Ok(addr) = cfg.server.listen.parse::<SocketAddr>() {
        if addr.ip().is_unspecified() {
            return (format!("http://127.0.0.1:{}", addr.port()), true);
        }
        if addr.is_ipv6() {
            return (format!("http://[{}]:{}", addr.ip(), addr.port()), false);
        }
        return (format!("http://{addr}"), false);
    }
    (
        format!("http://{}", cfg.server.listen.trim_end_matches('/')),
        false,
    )
}

pub fn render_connect_guide(cfg: &Config, opts: &ConnectOptions) -> String {
    let (base, substituted_wildcard) = resolve_client_base_url(cfg, opts.base_url.as_deref());
    let base_v1 = format!("{base}/v1");
    let token_env = cfg.server.token_env.trim();
    let mut out = String::new();

    out.push_str(&format!(
        "RosterCast Headless Client Setup\n\
         ================================\n\
         Gateway base URL : {base}\n\
         OpenAI v1 URL    : {base_v1}\n\
         Local token env  : ${token_env}  (never printed in plaintext)\n\
         Target model     : {}\n",
        opts.model
    ));
    if substituted_wildcard {
        out.push_str(
            "Note             : server.listen binds a wildcard address (0.0.0.0 / ::); snippets use 127.0.0.1.\n\
             \x20                  Pass --base-url http://<host-ip>:<port> if connecting from another machine.\n",
        );
    }

    let show_claude = matches!(opts.client, ConnectClient::All | ConnectClient::ClaudeCode);
    let show_codex = matches!(opts.client, ConnectClient::All | ConnectClient::Codex);
    let show_opencode = matches!(opts.client, ConnectClient::All | ConnectClient::OpenCode);

    if show_claude {
        let primary = claude_code_model_alias(&opts.model);
        let fast = claude_code_model_alias("fast");
        let strong = claude_code_model_alias("strong");
        out.push_str("\n--- Claude Code (Anthropic Messages) ---\n");
        if !cfg.server.messages {
            out.push_str(
                "Warning: server.messages = false in config; set server.messages = true to serve Claude Code.\n",
            );
        }
        out.push_str(&format!(
            "# Option A: export in current shell\n\
             export ANTHROPIC_BASE_URL=\"{base}\"\n\
             export ANTHROPIC_AUTH_TOKEN=\"${token_env}\"\n\
             export ANTHROPIC_MODEL=\"{primary}\"\n\
             export ANTHROPIC_SMALL_FAST_MODEL=\"{fast}\"\n\
             export ANTHROPIC_DEFAULT_HAIKU_MODEL=\"{fast}\"\n\
             export ANTHROPIC_DEFAULT_SONNET_MODEL=\"{primary}\"\n\
             export ANTHROPIC_DEFAULT_OPUS_MODEL=\"{strong}\"\n\n\
             # Option B: merge into ~/.claude/settings.json (replace <YOUR_{token_env}>)\n\
             {{\n\
             \x20 \"env\": {{\n\
             \x20   \"ANTHROPIC_BASE_URL\": \"{base}\",\n\
             \x20   \"ANTHROPIC_AUTH_TOKEN\": \"<YOUR_{token_env}>\",\n\
             \x20   \"ANTHROPIC_MODEL\": \"{primary}\",\n\
             \x20   \"ANTHROPIC_SMALL_FAST_MODEL\": \"{fast}\",\n\
             \x20   \"ANTHROPIC_DEFAULT_HAIKU_MODEL\": \"{fast}\",\n\
             \x20   \"ANTHROPIC_DEFAULT_SONNET_MODEL\": \"{primary}\",\n\
             \x20   \"ANTHROPIC_DEFAULT_OPUS_MODEL\": \"{strong}\"\n\
             \x20 }}\n\
             }}\n"
        ));
    }

    if show_codex {
        out.push_str("\n--- Codex CLI (OpenAI Responses) ---\n");
        if !cfg.server.responses {
            out.push_str(
                "Warning: server.responses = false in config; set server.responses = true to serve Codex CLI.\n",
            );
        }
        out.push_str(&format!(
            "# Add to ~/.codex/config.toml (reads token from ${token_env} without storing it on disk)\n\
             model = \"{}\"\n\
             model_provider = \"model-router\"\n\n\
             [model_providers.model-router]\n\
             name = \"Model Router\"\n\
             base_url = \"{base_v1}\"\n\
             wire_api = \"responses\"\n\
             env_key = \"{token_env}\"\n\
             model_catalog_url = \"{base_v1}/models?format=codex\"\n",
            opts.model
        ));
    }

    if show_opencode {
        let mut models_map = serde_json::Map::new();
        for (id, name) in [("auto", "Auto"), ("fast", "Fast"), ("strong", "Strong")] {
            models_map.insert(id.into(), serde_json::json!({ "name": name }));
        }
        for group in cfg.route_groups.iter().filter(|g| g.enabled) {
            models_map.insert(
                group.external_model(),
                serde_json::json!({ "name": group.name }),
            );
        }
        let opencode_json = serde_json::json!({
            "provider": {
                "model-router": {
                    "npm": "@ai-sdk/openai-compatible",
                    "name": "Model Router",
                    "options": {
                        "baseURL": base_v1,
                        "apiKey": format!("{{env:{token_env}}}"),
                    },
                    "models": models_map,
                }
            },
            "model": format!("model-router/{}", opts.model),
        });
        out.push_str("\n--- OpenCode (Chat Completions) ---\n");
        if !cfg.server.chat_enabled() {
            out.push_str(
                "Warning: Chat Completions endpoint is disabled in config; set server.chat = true.\n",
            );
        }
        out.push_str("# Merge into ~/.config/opencode/opencode.json\n");
        out.push_str(
            &serde_json::to_string_pretty(&opencode_json).unwrap_or_else(|_| "{}".to_string()),
        );
        out.push('\n');
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn connect_guide_substitutes_wildcard_and_never_leaks_secret() {
        let mut cfg = Config::from_toml_str(include_str!("../../../config.example.toml")).unwrap();
        cfg.server.listen = "0.0.0.0:8787".into();
        cfg.server.allow_non_loopback = true;

        let out = render_connect_guide(
            &cfg,
            &ConnectOptions {
                config: PathBuf::from("config.toml"),
                client: ConnectClient::All,
                base_url: None,
                model: "route/team".into(),
            },
        );
        assert!(out.contains("http://127.0.0.1:8787"));
        assert!(out.contains("route-team/claude-sonnet-4-6"));
        assert!(out.contains("env_key = \"ROUTER_LOCAL_TOKEN\""));
        assert!(out.contains("\"model\": \"model-router/route/team\""));
        assert!(out.contains("wildcard address"));
    }
}
