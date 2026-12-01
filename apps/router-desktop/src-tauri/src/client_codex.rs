//! Codex CLI → `~/.codex/config.toml`（OpenAI Responses）。
//!
//! 使用 toml_edit 保留用户原有格式、注释与其它 provider。

use std::path::{Path, PathBuf};

use crate::client_import::{same_url, strip_bom, ClientConfig, ClientStatus, Endpoints};

pub struct CodexCli;

pub const PROVIDER_ID: &str = "model-router";

fn load(raw: &str) -> Result<toml_edit::DocumentMut, String> {
    if raw.trim().is_empty() {
        return Ok(toml_edit::DocumentMut::new());
    }
    strip_bom(raw)
        .parse()
        .map_err(|e| format!("现有 ~/.codex/config.toml 不是有效 TOML: {e}"))
}

impl ClientConfig for CodexCli {
    const ID: &'static str = "codex-cli";
    const NAME: &'static str = "Codex CLI";
    const PROTOCOL_LABEL: &'static str = "Responses";

    fn config_path(home: &Path) -> PathBuf {
        home.join(".codex").join("config.toml")
    }

    fn status_from_raw(raw: Option<&str>, ep: &Endpoints) -> ClientStatus {
        let mut st = ClientStatus::default();
        let Some(raw) = raw else {
            return st;
        };
        let Ok(doc) = load(raw) else {
            return st;
        };
        let mine = doc
            .get("model_providers")
            .and_then(|p| p.get(PROVIDER_ID))
            .and_then(|i| i.as_table_like());
        let my_url = mine
            .and_then(|t| t.get("base_url"))
            .and_then(|i| i.as_str());
        if doc.get("model_provider").and_then(|i| i.as_str()) == Some(PROVIDER_ID) {
            st.points_to = my_url.map(|s| s.trim_end_matches('/').to_string());
            st.imported = my_url.map(|s| same_url(s, &ep.base_v1())).unwrap_or(false);
        }
        st.model = doc
            .get("model")
            .and_then(|i| i.as_str())
            .map(str::to_string);
        st
    }

    fn render(
        raw: Option<&str>,
        ep: &Endpoints,
        masked: &str,
    ) -> Result<(String, Vec<String>), String> {
        let mut doc = load(raw.unwrap_or(""))?;
        let mut changes = Vec::new();

        let mut set_root = |doc: &mut toml_edit::DocumentMut, key: &str, value: &str| {
            let old = doc.get(key).and_then(|i| i.as_str());
            if old != Some(value) {
                changes.push(format!("{key} → {value}"));
            }
            doc[key] = toml_edit::value(value);
        };
        set_root(&mut doc, "model", &ep.target_model);
        set_root(&mut doc, "model_provider", PROVIDER_ID);

        // 根级本地目录优先于所有 provider 的 model_catalog_url；旧接入留下它时，
        // 即使 provider 已切到本网关，桌面版仍会列出旧模型。只移除配置引用，
        // 不读写目录文件；现有整文件备份会在断开时恢复此键及其原值。
        if doc.remove("model_catalog_json").is_some() {
            changes.push(
                "移除根级 model_catalog_json（改用本网关 provider 模型目录，原设置见备份）"
                    .to_string(),
            );
        }

        // 确保 [model_providers] 与 [model_providers.model-router] 为常规表。
        if doc
            .get("model_providers")
            .map(|i| i.is_table())
            .unwrap_or(false)
        {
            // ok
        } else if doc.contains_key("model_providers") {
            doc["model_providers"] = toml_edit::Item::Table(toml_edit::Table::new());
            changes.push("model_providers 字段类型异常，已重建（原内容见备份）".to_string());
        } else {
            let mut t = toml_edit::Table::new();
            t.set_implicit(true);
            doc["model_providers"] = toml_edit::Item::Table(t);
        }
        let providers = doc["model_providers"]
            .as_table_mut()
            .ok_or_else(|| "model_providers 不是表".to_string())?;
        if !providers
            .get(PROVIDER_ID)
            .map(|i| i.is_table())
            .unwrap_or(false)
        {
            providers[PROVIDER_ID] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        let provider = providers[PROVIDER_ID]
            .as_table_mut()
            .ok_or_else(|| format!("model_providers.{PROVIDER_ID} 不是表"))?;

        let catalog_url = format!("{}/models?format=codex", ep.base_v1());
        let fields: [(&str, &str); 4] = [
            ("name", "Model Router"),
            ("base_url", &ep.base_v1()),
            ("wire_api", "responses"),
            ("model_catalog_url", &catalog_url),
        ];
        for (key, value) in fields {
            let old = provider.get(key).and_then(|i| i.as_str());
            if old != Some(value) {
                changes.push(format!("[model_providers.{PROVIDER_ID}] {key} → {value}"));
            }
            provider[key] = toml_edit::value(value);
        }

        // 认证使用 experimental_bearer_token（与 magpie 一致）：
        // 静态 http_headers 里的 Authorization 会被 Codex 自身登录态覆盖，
        // 而该字段不依赖用户环境变量，也不触碰 auth.json 里的官方登录态。
        if provider
            .get("experimental_bearer_token")
            .and_then(|i| i.as_str())
            != Some(ep.token.as_str())
        {
            changes.push(format!(
                "[model_providers.{PROVIDER_ID}] experimental_bearer_token → {masked}（完整令牌仅写入文件，不回显）"
            ));
        }
        provider["experimental_bearer_token"] = toml_edit::value(ep.token.as_str());

        // 清理旧版本导入可能残留的静态 Authorization 头，避免与登录态冲突。
        if let Some(headers) = provider
            .get_mut("http_headers")
            .and_then(|i| i.as_table_like_mut())
        {
            if headers.remove("Authorization").is_some() {
                changes.push(format!(
                    "移除 [model_providers.{PROVIDER_ID}.http_headers] Authorization（改用 experimental_bearer_token）"
                ));
            }
        }
        // 若此前导入残留 env_key，会因环境变量缺失导致 Codex 报错，移除之。
        if provider.remove("env_key").is_some() {
            changes.push(format!(
                "移除 [model_providers.{PROVIDER_ID}] env_key（改用 experimental_bearer_token）"
            ));
        }

        Ok((doc.to_string(), changes))
    }

    /// 没有备份时的断开：删掉本网关的 provider 表与指向它的根键。
    fn strip(raw: &str, _ep: &Endpoints) -> Result<String, String> {
        let mut doc = load(raw)?;
        if doc.get("model_provider").and_then(|i| i.as_str()) == Some(PROVIDER_ID) {
            doc.remove("model_provider");
            if doc
                .get("model")
                .and_then(|i| i.as_str())
                .is_some_and(|model| model == "auto" || model.starts_with("route/"))
            {
                doc.remove("model");
            }
        }
        if let Some(providers) = doc
            .get_mut("model_providers")
            .and_then(|i| i.as_table_mut())
        {
            providers.remove(PROVIDER_ID);
            if providers.is_empty() {
                doc.remove("model_providers");
            }
        }
        Ok(doc.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_import::ClientConfig;

    #[test]
    fn fallback_strip_removes_gateway_model_alias() {
        let ep = Endpoints::new("127.0.0.1:8787", "tok");
        let (text, _) = CodexCli::render(None, &ep, "t**k").unwrap();
        let stripped = CodexCli::strip(&text, &ep).unwrap();
        let doc = load(&stripped).unwrap();
        assert!(doc.get("model").is_none());
        assert!(doc.get("model_provider").is_none());
        assert!(doc.get("model_providers").is_none());
    }

    #[test]
    fn fresh_home_renders_expected_toml() {
        let ep = Endpoints::new("127.0.0.1:8787", "tok");
        let (text, changes) = CodexCli::render(None, &ep, "t**k").unwrap();
        assert_eq!(changes.len(), 7, "{changes:?}");
        let doc = load(&text).unwrap();
        assert_eq!(doc["model"].as_str(), Some("auto"));
        assert_eq!(doc["model_provider"].as_str(), Some(PROVIDER_ID));
        let p = &doc["model_providers"][PROVIDER_ID];
        assert_eq!(p["base_url"].as_str(), Some("http://127.0.0.1:8787/v1"));
        assert_eq!(
            p["model_catalog_url"].as_str(),
            Some("http://127.0.0.1:8787/v1/models?format=codex")
        );
        assert_eq!(p["experimental_bearer_token"].as_str(), Some("tok"));
        assert!(doc.get("model_catalog_url").is_none());
        assert!(doc.get("model_catalog_json").is_none());
        let (again, changes) = CodexCli::render(Some(&text), &ep, "t**k").unwrap();
        assert_eq!(again, text);
        assert!(changes.is_empty());
    }

    #[test]
    fn inherited_global_catalog_does_not_shadow_gateway_provider_catalog() {
        let original = r#"# Existing catalog belongs to the prior setup.
model = "previous-model"
model_catalog_json = "previous-catalog.json"

[model_providers.previous]
name = "Previous"
base_url = "http://127.0.0.1:9/v1"
wire_api = "responses"
"#;
        let ep = Endpoints::new("127.0.0.1:8787", "tok");
        let (text, changes) = CodexCli::render(Some(original), &ep, "t**k").unwrap();
        let doc = load(&text).unwrap();
        assert!(
            doc.get("model_catalog_json").is_none(),
            "global catalog overrides provider catalog"
        );
        assert!(doc.get("model_catalog_url").is_none());
        assert_eq!(
            doc["model_providers"][PROVIDER_ID]["model_catalog_url"].as_str(),
            Some("http://127.0.0.1:8787/v1/models?format=codex")
        );
        assert_eq!(
            doc["model_providers"]["previous"]["name"].as_str(),
            Some("Previous")
        );
        assert!(text.contains("# Existing catalog belongs to the prior setup."));
        assert!(changes
            .iter()
            .any(|change| change.contains("model_catalog_json")));
        let (again, changes) = CodexCli::render(Some(&text), &ep, "t**k").unwrap();
        assert_eq!(again, text);
        assert!(changes.is_empty());
    }

    #[test]
    fn inherited_catalog_roundtrip_preserves_original_bytes_and_sidecar() {
        struct TempRoot(PathBuf);
        impl Drop for TempRoot {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = TempRoot(std::env::temp_dir().join(format!(
                "mr-codex-catalog-roundtrip-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            )));
        let home = root.0.join("home");
        let backups = root.0.join("data");
        let path = CodexCli::config_path(&home);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = b"\xef\xbb\xbf# retain BOM and CRLF\r\nmodel = \"previous-model\"\r\nmodel_catalog_json = \"previous-catalog.json\"\r\n";
        std::fs::write(&path, original).unwrap();
        let sidecar = path.parent().unwrap().join("previous-catalog.json");
        let sidecar_bytes = b"{\"models\": []}\n";
        std::fs::write(&sidecar, sidecar_bytes).unwrap();
        let ep = Endpoints::new("127.0.0.1:8787", "tok");
        let client = crate::client_import::ImportClient::parse("codex-desktop").unwrap();
        crate::client_import::apply(client, &home, &backups, &ep).unwrap();
        let connected = load(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(connected.get("model_catalog_json").is_none());
        let second = crate::client_import::apply(client, &home, &backups, &ep).unwrap();
        assert!(
            !second.backup_created,
            "reconnect must retain the original catalog setting in backup"
        );
        assert_eq!(std::fs::read(&sidecar).unwrap(), sidecar_bytes);
        crate::client_import::rollback(client, &home, &backups, &ep).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(std::fs::read(&sidecar).unwrap(), sidecar_bytes);
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            2
        );
        assert!(!crate::client_import::has_backup(&backups, client));
        let backup_dir = backups.join(client.id());
        assert_eq!(std::fs::read_dir(backup_dir).unwrap().count(), 0);
    }

    #[test]
    fn route_model_is_written_detected_and_stripped_without_backup() {
        let ep = Endpoints::with_target("127.0.0.1:8787", "tok", "route/team", Vec::new());
        let (text, _) = CodexCli::render(None, &ep, "t**k").unwrap();
        let doc = load(&text).unwrap();
        assert_eq!(doc["model"].as_str(), Some("route/team"));
        assert_eq!(
            CodexCli::status_from_raw(Some(&text), &ep).model.as_deref(),
            Some("route/team")
        );
        let stripped = CodexCli::strip(&text, &ep).unwrap();
        let stripped = load(&stripped).unwrap();
        assert!(stripped.get("model").is_none());
        assert!(stripped.get("model_provider").is_none());
        assert!(stripped.get("model_providers").is_none());
    }
}
