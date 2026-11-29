//! Antigravity → `~/.antigravity/settings.json`（OpenAI Chat Completions）。
//!
//! 结构（与 magpie 接入时写入的一致）：
//! ```json
//! {
//!   "models": { "defaultModelId": "auto", "listSource": "http://<addr>/v1/models?format=antigravity" },
//!   "gateway": { "enabled": true, "url": "http://<addr>", "wireProtocol": "openai", "apiKey": "<token>" }
//! }
//! ```
//! 只改动这几个键，其余设置原样保留。

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::client_import::{json, same_url, ClientConfig, ClientStatus, Endpoints};

pub struct Antigravity;

/// 模型列表的下载地址；Antigravity 据此填充模型选择器。
pub fn list_source(addr: &str) -> String {
    format!("http://{addr}/v1/models?format=antigravity")
}

fn gateway(obj: &Map<String, Value>) -> Option<&Map<String, Value>> {
    obj.get("gateway").and_then(Value::as_object)
}

impl ClientConfig for Antigravity {
    const ID: &'static str = "antigravity";
    const NAME: &'static str = "Antigravity";
    const PROTOCOL_LABEL: &'static str = "Chat Completions";

    fn config_path(home: &Path) -> PathBuf {
        home.join(".antigravity").join("settings.json")
    }

    fn status_from_raw(raw: Option<&str>, ep: &Endpoints) -> ClientStatus {
        let mut st = ClientStatus::default();
        let Some(raw) = raw else {
            return st;
        };
        let Ok(obj) = json::parse_object(raw, "settings.json") else {
            return st;
        };
        let url = gateway(&obj)
            .and_then(|g| g.get("url"))
            .and_then(Value::as_str);
        if let Some(u) = url {
            st.points_to = Some(u.trim().trim_end_matches('/').to_string());
        }
        let enabled = gateway(&obj)
            .and_then(|g| g.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        st.imported = enabled && url.map(|u| same_url(u, &ep.base())).unwrap_or(false);
        st.model = obj
            .get("models")
            .and_then(|m| m.get("defaultModelId"))
            .and_then(Value::as_str)
            .map(str::to_string);
        st
    }

    fn render(
        raw: Option<&str>,
        ep: &Endpoints,
        masked: &str,
    ) -> Result<(String, Vec<String>), String> {
        let mut obj = json::parse_object(raw.unwrap_or(""), "现有配置 ")?;
        let mut changes = Vec::new();

        // (键路径, 写入值, 展示值)
        let entries: [(&[&str], String, String); 6] = [
            (
                &["models", "listSource"],
                list_source(&ep.addr),
                list_source(&ep.addr),
            ),
            (
                &["models", "defaultModelId"],
                ep.target_model.clone(),
                ep.target_model.clone(),
            ),
            (&["gateway", "enabled"], "true".into(), "true".into()),
            (&["gateway", "url"], ep.base(), ep.base()),
            (
                &["gateway", "wireProtocol"],
                "openai".into(),
                "openai".into(),
            ),
            (&["gateway", "apiKey"], ep.token.clone(), masked.to_string()),
        ];
        for (keys, value, shown) in entries {
            let old = json::str_at(&obj, keys);
            if old != Some(value.as_str()) {
                changes.push(format!("{}.{} → {}", keys[0], keys[1], shown));
            }
            json::set_str(&mut obj, keys, &value);
        }
        // `enabled` 必须是 JSON 布尔值，不是字符串。
        if let Some(g) = obj.get_mut("gateway").and_then(Value::as_object_mut) {
            g.insert("enabled".to_string(), Value::Bool(true));
        }

        Ok((json::to_text(&obj), changes))
    }

    /// 没有备份时的断开：停用网关并移除地址、协议、令牌。
    fn strip(raw: &str, _ep: &Endpoints) -> Result<String, String> {
        let mut obj = json::parse_object(raw, "settings.json")?;
        if let Some(g) = obj.get_mut("gateway").and_then(Value::as_object_mut) {
            for key in ["url", "wireProtocol", "apiKey"] {
                g.remove(key);
            }
            g.insert("enabled".to_string(), Value::Bool(false));
        }
        if let Some(m) = obj.get_mut("models").and_then(Value::as_object_mut) {
            m.remove("listSource");
            if m.get("defaultModelId")
                .and_then(Value::as_str)
                .is_some_and(|model| model == "auto" || model.starts_with("route/"))
            {
                m.remove("defaultModelId");
            }
            if m.is_empty() {
                obj.remove("models");
            }
        }
        Ok(json::to_text(&obj))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_import::ClientConfig;

    #[test]
    fn fallback_strip_removes_gateway_model_alias() {
        let ep = Endpoints::new("127.0.0.1:8787", "tok");
        let (text, _) = Antigravity::render(None, &ep, "t**k").unwrap();
        let stripped = Antigravity::strip(&text, &ep).unwrap();
        let obj = json::parse_object(&stripped, "x").unwrap();
        assert!(obj.get("models").is_none());
        assert_eq!(obj["gateway"]["enabled"], Value::Bool(false));
        assert!(obj["gateway"].get("apiKey").is_none());
    }

    #[test]
    fn fresh_render_has_gateway_and_models() {
        let ep = Endpoints::new("127.0.0.1:8787", "tok");
        let (text, changes) = Antigravity::render(None, &ep, "t**k").unwrap();
        assert_eq!(changes.len(), 6, "{changes:?}");
        let obj = json::parse_object(&text, "x").unwrap();
        assert_eq!(
            json::str_at(&obj, &["gateway", "url"]),
            Some("http://127.0.0.1:8787")
        );
        assert_eq!(json::str_at(&obj, &["gateway", "apiKey"]), Some("tok"));
        assert_eq!(
            json::str_at(&obj, &["gateway", "wireProtocol"]),
            Some("openai")
        );
        assert_eq!(
            json::str_at(&obj, &["models", "listSource"]),
            Some("http://127.0.0.1:8787/v1/models?format=antigravity")
        );
        assert_eq!(obj["gateway"]["enabled"], Value::Bool(true));
        assert!(Antigravity::status_from_raw(Some(&text), &ep).imported);
    }

    #[test]
    fn unrelated_settings_survive_and_token_is_masked_in_changes() {
        let ep = Endpoints::new("127.0.0.1:8787", "secret-token-value");
        let existing =
            r#"{"theme":"dark","gateway":{"enabled":false,"url":"http://127.0.0.1:3425"}}"#;
        let (text, changes) = Antigravity::render(Some(existing), &ep, "s***e").unwrap();
        let obj = json::parse_object(&text, "x").unwrap();
        assert_eq!(obj["theme"], "dark");
        let shown = changes.join("\n");
        assert!(shown.contains("s***e"));
        assert!(!shown.contains("secret-token-value"));
        assert!(!Antigravity::status_from_raw(Some(existing), &ep).imported);
    }

    #[test]
    fn route_model_is_written_detected_and_stripped_without_backup() {
        let ep = Endpoints::with_target("127.0.0.1:8787", "tok", "route/team", Vec::new());
        let (text, _) = Antigravity::render(None, &ep, "t**k").unwrap();
        let obj = json::parse_object(&text, "x").unwrap();
        assert_eq!(obj["models"]["defaultModelId"], "route/team");
        assert_eq!(
            Antigravity::status_from_raw(Some(&text), &ep)
                .model
                .as_deref(),
            Some("route/team")
        );
        let stripped = Antigravity::strip(&text, &ep).unwrap();
        let stripped = json::parse_object(&stripped, "x").unwrap();
        assert!(stripped.get("models").is_none());
        assert_eq!(stripped["gateway"]["enabled"], Value::Bool(false));
    }
}
