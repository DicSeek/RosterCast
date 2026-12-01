//! OpenCode → `~/.config/opencode/opencode.json`（OpenAI Chat Completions）。
//!
//! ```json
//! {
//!   "provider": {
//!     "model-router": {
//!       "npm": "@ai-sdk/openai-compatible",
//!       "name": "Model Router",
//!       "options": { "baseURL": "http://<addr>/v1", "apiKey": "<token>" },
//!       "models": { "auto": { "name": "Auto" }, "fast": { "name": "Fast" }, "strong": { "name": "Strong" } }
//!     }
//!   },
//!   "model": "model-router/auto"
//! }
//! ```
//! 只改动本网关的 provider 与默认模型，其余 provider 与设置原样保留。

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::client_import::{json, same_url, ClientConfig, ClientStatus, Endpoints};

pub struct OpenCode;

pub const PROVIDER_ID: &str = "model-router";

/// 本网关 provider 的三个模型别名，写入 OpenCode 的模型列表。
const MODELS: [(&str, &str); 3] = [("auto", "Auto"), ("fast", "Fast"), ("strong", "Strong")];

fn provider_url(obj: &Map<String, Value>) -> Option<&str> {
    obj.get("provider")
        .and_then(|p| p.get(PROVIDER_ID))
        .and_then(|p| p.get("options"))
        .and_then(|o| o.get("baseURL"))
        .and_then(Value::as_str)
}

impl ClientConfig for OpenCode {
    const ID: &'static str = "opencode";
    const NAME: &'static str = "OpenCode";
    const PROTOCOL_LABEL: &'static str = "Chat Completions";

    fn config_path(home: &Path) -> PathBuf {
        home.join(".config").join("opencode").join("opencode.json")
    }

    fn status_from_raw(raw: Option<&str>, ep: &Endpoints) -> ClientStatus {
        let mut st = ClientStatus::default();
        let Some(raw) = raw else {
            return st;
        };
        let Ok(obj) = json::parse_object(raw, "opencode.json") else {
            return st;
        };
        if let Some(u) = provider_url(&obj) {
            st.points_to = Some(u.trim().trim_end_matches('/').to_string());
        }
        let active = obj.get("model").and_then(Value::as_str);
        st.model = active.map(|model| {
            model
                .strip_prefix(&format!("{PROVIDER_ID}/"))
                .unwrap_or(model)
                .to_string()
        });
        st.imported = provider_url(&obj)
            .map(|u| same_url(u, &ep.base_v1()))
            .unwrap_or(false)
            && active
                .map(|m| m.starts_with(&format!("{PROVIDER_ID}/")))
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

        let base = ep.base_v1();
        let old_url = json::str_at(&obj, &["provider", PROVIDER_ID, "options", "baseURL"]);
        let old_key = json::str_at(&obj, &["provider", PROVIDER_ID, "options", "apiKey"]);
        if old_url != Some(base.as_str()) {
            changes.push(format!("provider.{PROVIDER_ID}.options.baseURL → {base}"));
        }
        if old_key != Some(ep.token.as_str()) {
            changes.push(format!(
                "provider.{PROVIDER_ID}.options.apiKey → {masked}（完整令牌仅写入文件，不回显）"
            ));
        }
        json::set_str(
            &mut obj,
            &["provider", PROVIDER_ID, "npm"],
            "@ai-sdk/openai-compatible",
        );
        json::set_str(&mut obj, &["provider", PROVIDER_ID, "name"], "Model Router");
        json::set_str(
            &mut obj,
            &["provider", PROVIDER_ID, "options", "baseURL"],
            &base,
        );
        json::set_str(
            &mut obj,
            &["provider", PROVIDER_ID, "options", "apiKey"],
            &ep.token,
        );

        // 保留已有条目的附加选项；route 别名只暴露当前启用的组。
        let models = slot_mut(&mut obj, &["provider", PROVIDER_ID, "models"])
            .ok_or_else(|| "provider.model-router 字段类型异常".to_string())?;
        let available: Vec<(String, String)> = MODELS
            .iter()
            .map(|(id, name)| ((*id).to_string(), (*name).to_string()))
            .chain(
                ep.route_groups
                    .iter()
                    .map(|group| (group.external_model(), group.name.clone())),
            )
            .collect();
        let enabled_routes: std::collections::HashSet<_> = ep
            .route_groups
            .iter()
            .map(|group| group.external_model())
            .collect();
        let stale_routes: Vec<_> = models
            .keys()
            .filter(|id| id.starts_with("route/") && !enabled_routes.contains(*id))
            .cloned()
            .collect();
        for id in stale_routes {
            models.remove(&id);
            changes.push(format!(
                "provider.{PROVIDER_ID}.models.{id} → 移除（路由组已停用）"
            ));
        }
        for (id, name) in available {
            let entry = models.get_mut(&id);
            let fresh = !matches!(entry, Some(Value::Object(_)));
            let entry = match entry {
                Some(Value::Object(e)) => e,
                _ => {
                    let e = models
                        .entry(id.clone())
                        .or_insert_with(|| Value::Object(Map::new()));
                    if !e.is_object() {
                        *e = Value::Object(Map::new());
                    }
                    e.as_object_mut().expect("object just ensured")
                }
            };
            if id.starts_with("route/") {
                if entry.get("name").and_then(Value::as_str) != Some(name.as_str()) {
                    entry.insert("name".to_string(), Value::String(name.clone()));
                }
            } else if entry.get("name").and_then(Value::as_str).is_none() {
                entry.insert("name".to_string(), Value::String(name));
            }
            if !entry.contains_key("reasoning") {
                entry.insert("reasoning".to_string(), Value::Bool(true));
            }
            if !entry.contains_key("variants") {
                entry.insert(
                    "variants".to_string(),
                    serde_json::json!({
                        "low": { "reasoningEffort": "low" },
                        "medium": { "reasoningEffort": "medium" },
                        "high": { "reasoningEffort": "high" },
                        "xhigh": { "reasoningEffort": "xhigh" }
                    }),
                );
            }
            if fresh {
                changes.push(format!("provider.{PROVIDER_ID}.models.{id} → 新增"));
            }
        }

        let default_model = format!("{PROVIDER_ID}/{}", ep.target_model);
        if obj.get("model").and_then(Value::as_str) != Some(default_model.as_str()) {
            changes.push(format!("model → {default_model}"));
        }
        obj.insert("model".to_string(), Value::String(default_model));

        Ok((json::to_text(&obj), changes))
    }

    /// 没有备份时的断开：移除本网关的 provider；默认模型指向它时一并移除。
    fn strip(raw: &str, _ep: &Endpoints) -> Result<String, String> {
        let mut obj = json::parse_object(raw, "opencode.json")?;
        if let Some(p) = obj.get_mut("provider").and_then(Value::as_object_mut) {
            p.remove(PROVIDER_ID);
            if p.is_empty() {
                obj.remove("provider");
            }
        }
        let mine = format!("{PROVIDER_ID}/");
        let drop_model = obj
            .get("model")
            .and_then(Value::as_str)
            .map(|m| m.starts_with(&mine))
            .unwrap_or(false);
        if drop_model {
            obj.remove("model");
        }
        Ok(json::to_text(&obj))
    }
}

/// 取得（必要时创建）`obj[keys...]` 处的对象的可变引用。
/// 路径上缺失的层建成对象；已存在但不是对象的层返回 `None`。
fn slot_mut<'a>(
    obj: &'a mut Map<String, Value>,
    keys: &[&str],
) -> Option<&'a mut Map<String, Value>> {
    let mut cur = obj;
    for k in keys {
        let slot = cur
            .entry(k.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !slot.is_object() {
            return None;
        }
        cur = slot.as_object_mut()?;
    }
    Some(cur)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_import::ClientConfig;

    const EXISTING: &str = r#"{
      "$schema": "https://opencode.ai/config.json",
      "theme": "gis",
      "model": "anthropic/claude-sonnet-4-5",
      "provider": {
        "anthropic": { "npm": "@ai-sdk/anthropic", "name": "Anthropic", "options": { "apiKey": "{anthropic}" } }
      }
    }"#;

    #[test]
    fn fresh_render_has_provider_models_and_default_model() {
        let ep = Endpoints::new("127.0.0.1:8787", "tok");
        let (text, changes) = OpenCode::render(None, &ep, "t**k").unwrap();
        let obj = json::parse_object(&text, "x").unwrap();
        assert_eq!(provider_url(&obj), Some("http://127.0.0.1:8787/v1"));
        assert_eq!(
            obj["provider"][PROVIDER_ID]["npm"],
            "@ai-sdk/openai-compatible"
        );
        assert_eq!(obj["model"], "model-router/auto");
        for (id, _) in MODELS {
            assert!(
                obj["provider"][PROVIDER_ID]["models"].get(id).is_some(),
                "{id}"
            );
        }
        assert_eq!(changes.len(), 6, "{changes:?}");
        assert!(OpenCode::status_from_raw(Some(&text), &ep).imported);
    }

    #[test]
    fn existing_config_keeps_other_providers_and_settings() {
        let ep = Endpoints::new("127.0.0.1:8787", "secret-token-value");
        let (text, changes) = OpenCode::render(Some(EXISTING), &ep, "s***e").unwrap();
        let obj = json::parse_object(&text, "x").unwrap();
        assert_eq!(obj["theme"], "gis");
        assert_eq!(obj["$schema"], "https://opencode.ai/config.json");
        assert!(obj["provider"].get("anthropic").is_some());
        assert_eq!(obj["model"], "model-router/auto");
        let shown = changes.join("\n");
        assert!(shown.contains("s***e"));
        assert!(!shown.contains("secret-token-value"));
        assert!(!OpenCode::status_from_raw(Some(EXISTING), &ep).imported);
    }

    #[test]
    fn strip_removes_only_this_gateway() {
        let ep = Endpoints::new("127.0.0.1:8787", "tok");
        let (text, _) = OpenCode::render(Some(EXISTING), &ep, "t**k").unwrap();
        let after = OpenCode::strip(&text, &ep).unwrap();
        let obj = json::parse_object(&after, "x").unwrap();
        assert!(obj["provider"].get(PROVIDER_ID).is_none());
        assert!(obj["provider"].get("anthropic").is_some());
        assert!(obj.get("model").is_none());
        assert_eq!(obj["theme"], "gis");
        assert!(!OpenCode::status_from_raw(Some(&after), &ep).imported);
    }

    #[test]
    fn enabled_route_models_are_listed_and_selected_model_is_detected() {
        let routes = vec![
            crate::client_import::RouteGroupModel {
                id: "team".into(),
                name: "团队路由".into(),
            },
            crate::client_import::RouteGroupModel {
                id: "review".into(),
                name: "审校".into(),
            },
        ];
        let ep = Endpoints::with_target("127.0.0.1:8787", "tok", "route/team", routes);
        let (text, _) = OpenCode::render(None, &ep, "t**k").unwrap();
        let obj = json::parse_object(&text, "x").unwrap();
        let models = &obj["provider"][PROVIDER_ID]["models"];
        assert_eq!(obj["model"], "model-router/route/team");
        assert_eq!(models["route/team"]["name"], "团队路由");
        assert_eq!(models["route/review"]["name"], "审校");
        assert_eq!(
            OpenCode::status_from_raw(Some(&text), &ep).model.as_deref(),
            Some("route/team")
        );
        let stripped = OpenCode::strip(&text, &ep).unwrap();
        assert!(json::parse_object(&stripped, "x")
            .unwrap()
            .get("model")
            .is_none());
    }
}
