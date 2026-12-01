//! Claude Code CLI → `~/.claude/settings.json`（Anthropic Messages）。
//!
//! 只改动 `env` 内与网关相关的键，其余设置原样保留。

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::client_import::{json, same_url, ClientConfig, ClientStatus, Endpoints};

pub struct ClaudeCode;

/// 接入时写入 `env` 的键。除令牌外，断开时（没有备份的情况）也会被移除。
const ENV_KEYS: [(&str, bool); 7] = [
    ("ANTHROPIC_BASE_URL", false),
    ("ANTHROPIC_AUTH_TOKEN", true),
    ("ANTHROPIC_MODEL", false),
    ("ANTHROPIC_SMALL_FAST_MODEL", false),
    ("ANTHROPIC_DEFAULT_HAIKU_MODEL", false),
    ("ANTHROPIC_DEFAULT_SONNET_MODEL", false),
    ("ANTHROPIC_DEFAULT_OPUS_MODEL", false),
];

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

fn env_entries(base_url: &str, token: &str, target_model: &str) -> Vec<(&'static str, String)> {
    let primary = claude_code_model_alias(target_model);
    let fast = claude_code_model_alias("fast");
    let strong = claude_code_model_alias("strong");
    vec![
        ("ANTHROPIC_BASE_URL", base_url.to_string()),
        ("ANTHROPIC_AUTH_TOKEN", token.to_string()),
        ("ANTHROPIC_MODEL", primary.clone()),
        ("ANTHROPIC_SMALL_FAST_MODEL", fast.clone()),
        ("ANTHROPIC_DEFAULT_HAIKU_MODEL", fast),
        ("ANTHROPIC_DEFAULT_SONNET_MODEL", primary),
        ("ANTHROPIC_DEFAULT_OPUS_MODEL", strong),
    ]
}

/// 接入后必须移除的键：它们会让 Claude Code 走 x-api-key 或外部取钥脚本，
/// 与 AUTH_TOKEN 的 Bearer 头同时出现时被网关判定为冲突凭据（401）。
const BLOCKING_TOP_LEVEL: [&str; 3] = ["apiKeyHelper", "apiKey", "apiBaseUrl"];

impl ClientConfig for ClaudeCode {
    const ID: &'static str = "claude-code";
    const NAME: &'static str = "Claude Code";
    const PROTOCOL_LABEL: &'static str = "Messages";

    fn config_path(home: &Path) -> PathBuf {
        home.join(".claude").join("settings.json")
    }

    fn status_from_raw(raw: Option<&str>, ep: &Endpoints) -> ClientStatus {
        let mut st = ClientStatus::default();
        let Some(raw) = raw else {
            return st;
        };
        let Ok(obj) = json::parse_object(raw, "settings.json") else {
            return st;
        };
        let base = obj.get("env").and_then(|e| e.get("ANTHROPIC_BASE_URL"));
        if let Some(s) = base.and_then(Value::as_str) {
            st.points_to = Some(s.trim_end_matches('/').to_string());
        }
        st.model = obj
            .get("env")
            .and_then(|e| e.get("ANTHROPIC_MODEL"))
            .and_then(Value::as_str)
            .or_else(|| obj.get("model").and_then(Value::as_str))
            .map(|name| router_core::config::normalize_gateway_model_alias(name).into_owned());
        st.imported = base
            .and_then(Value::as_str)
            .map(|s| same_url(s, &ep.base()))
            .unwrap_or(false);
        st
    }

    fn render(
        raw: Option<&str>,
        ep: &Endpoints,
        masked: &str,
    ) -> Result<(String, Vec<String>), String> {
        let mut obj = json::parse_object(raw.unwrap_or(""), "现有配置 ")?;
        let mut changes = Vec::new();

        let env_val = obj
            .entry("env".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !env_val.is_object() {
            *env_val = Value::Object(Map::new());
            changes.push("env 字段类型异常，已重建为对象（原内容见备份）".to_string());
        }
        let env = env_val.as_object_mut().expect("env object");

        for (key, value) in env_entries(&ep.base(), &ep.token, &ep.target_model) {
            let shown = if key == "ANTHROPIC_AUTH_TOKEN" {
                masked.to_string()
            } else {
                value.clone()
            };
            let old = env.get(key).and_then(|v| v.as_str());
            if old != Some(value.as_str()) {
                changes.push(format!("env.{key} → {shown}"));
            }
            env.insert(key.to_string(), Value::String(value));
        }

        // ANTHROPIC_API_KEY 会让 Claude Code 走 x-api-key，与网关令牌冲突。
        if env.remove("ANTHROPIC_API_KEY").is_some() {
            changes.push("移除 env.ANTHROPIC_API_KEY（会与网关令牌冲突，原值见备份）".to_string());
        }
        // 顶层 apiKey / apiBaseUrl 是部分发行版/插件读取的直连地址与密钥；
        // 留着会绕过 env 里的网关地址。
        for key in BLOCKING_TOP_LEVEL {
            if obj.remove(key).is_some() {
                changes.push(format!("移除 {key}（会绕过网关地址，原值见备份）"));
            }
        }

        Ok((json::to_text(&obj), changes))
    }

    /// 没有备份时的断开：移除本网关写入的 env 键，恢复 `env` 为空对象时删掉 `env`。
    /// 没有备份时的断开：移除本网关写入的 env 键；`env` 变空后删掉 `env`。
    fn strip(raw: &str, _ep: &Endpoints) -> Result<String, String> {
        let mut obj = json::parse_object(raw, "settings.json")?;
        match obj.get_mut("env") {
            None => {}
            Some(Value::Object(env)) => {
                for (key, _) in ENV_KEYS {
                    env.remove(key);
                }
                // 断开不恢复接入时移除的 ANTHROPIC_API_KEY 等键：原值只存在于备份里。
                if env.is_empty() {
                    obj.remove("env");
                }
            }
            Some(_) => return Err("env 字段类型异常，无法安全断开".to_string()),
        }
        Ok(json::to_text(&obj))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_keys_table_matches_entries() {
        let ep = Endpoints::new("127.0.0.1:8787", "tok");
        let entries = env_entries(&ep.base(), &ep.token, "auto");
        assert_eq!(entries.len(), ENV_KEYS.len());
        for ((k, _), (name, _)) in ENV_KEYS.iter().zip(entries.iter()) {
            assert_eq!(k, name);
        }
    }

    #[test]
    fn route_model_is_written_to_primary_claude_defaults_and_detected() {
        let ep = Endpoints::with_target("127.0.0.1:8787", "tok", "route/team", Vec::new());
        let (text, _) = ClaudeCode::render(None, &ep, "t**k").unwrap();
        let obj = json::parse_object(&text, "x").unwrap();
        assert_eq!(
            obj["env"]["ANTHROPIC_MODEL"],
            "route-team/claude-sonnet-4-6"
        );
        assert_eq!(
            obj["env"]["ANTHROPIC_DEFAULT_SONNET_MODEL"],
            "route-team/claude-sonnet-4-6"
        );
        assert_eq!(
            obj["env"]["ANTHROPIC_DEFAULT_HAIKU_MODEL"],
            "rostercast-fast/claude-haiku-4-5"
        );
        assert_eq!(
            obj["env"]["ANTHROPIC_DEFAULT_OPUS_MODEL"],
            "rostercast-strong/claude-opus-4-6"
        );
        assert_eq!(
            ClaudeCode::status_from_raw(Some(&text), &ep)
                .model
                .as_deref(),
            Some("route/team")
        );
        let stripped = ClaudeCode::strip(&text, &ep).unwrap();
        let stripped = json::parse_object(&stripped, "x").unwrap();
        assert!(stripped.get("env").is_none());
    }
}
