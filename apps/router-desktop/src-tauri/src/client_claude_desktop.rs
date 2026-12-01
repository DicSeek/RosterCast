//! Windows Claude Desktop 3P: select a dedicated local profile without editing
//! the user's other profiles, deployment mode, or sign-in settings.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::client_import::{
    atomic_write, import_lock, json::parse_object, same_url, sanitize_display_url,
    ClientInspection, ClientStatus, Endpoints, ImportOutcome, RollbackOutcome,
};
use router_core::affinity::sha256_hex;

pub(crate) const ID: &str = "claude-desktop";
pub(crate) const NEEDS_3P: &str = "请先在 Claude Desktop 启用第三方推理（3P）模式";
const PROFILE_ID: &str = "5f14aad4-13f4-4fd4-9965-7c722b0f8203";
const API_KEY: &str = "inferenceGatewayApiKey";

// Written before we touch either Claude file. Only our own new profile holds
// the DPAPI-sealed token; the backup contains the original library index.
#[derive(Serialize, Deserialize)]
struct SavedImport {
    version: u8,
    config_path: PathBuf,
    original_index: Option<String>,
    endpoint: String,
    token_fingerprint: String,
    sealed_key_fingerprint: String,
}

pub(crate) fn index_path(root: &Path) -> PathBuf {
    root.join("configLibrary").join("_meta.json")
}

fn profile_path(root: &Path, id: &str) -> PathBuf {
    root.join("configLibrary").join(format!("{id}.json"))
}

fn claude_model_entry(name: &str, label: &str, behaves_as: Option<&str>) -> Value {
    let mut entry = json!({
        "name": name,
        "labelOverride": label,
        "supports1m": true,
    });
    if let Some(model_id) = behaves_as {
        entry["behavesAs"] = Value::String(model_id.to_string());
    }
    entry
}

fn route_group_claude_name(id: &str) -> String {
    format!("route-{id}/claude-sonnet-4-6")
}

fn inference_models(ep: &Endpoints) -> Vec<Value> {
    let selected_id = ep.target_model.strip_prefix("route/");
    let mut models = Vec::new();
    if let Some(id) = selected_id {
        let label = ep
            .route_groups
            .iter()
            .find(|group| group.id == id)
            .map(|group| format!("RosterCast · {} (route/{id})", group.name))
            .unwrap_or_else(|| format!("RosterCast · route/{id}"));
        models.push(claude_model_entry(
            &route_group_claude_name(id),
            &label,
            Some("claude-sonnet-4-6"),
        ));
    }
    models.extend([
        claude_model_entry(
            "rostercast-auto/claude-sonnet-4-6",
            "RosterCast 自动分流 (auto)",
            Some("claude-sonnet-4-6"),
        ),
        claude_model_entry(
            "rostercast-fast/claude-haiku-4-5",
            "RosterCast 轻量档 (fast)",
            Some("claude-haiku-4-5"),
        ),
        claude_model_entry(
            "rostercast-strong/claude-opus-4-6",
            "RosterCast 旗舰档 (strong)",
            Some("claude-opus-4-6"),
        ),
    ]);
    models.extend(
        ep.route_groups
            .iter()
            .filter(|group| Some(group.id.as_str()) != selected_id)
            .map(|group| {
                claude_model_entry(
                    &route_group_claude_name(&group.id),
                    &format!("RosterCast · {} ({})", group.name, group.external_model()),
                    Some("claude-sonnet-4-6"),
                )
            }),
    );
    models
}

fn backup_path(backup_root: &Path) -> PathBuf {
    backup_root.join(ID).join("active.json")
}

fn read_optional(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(raw) => Ok(Some(raw)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("读取配置失败 ({}): {e}", path.display())),
    }
}

fn restore(path: &Path, raw: Option<&str>) -> Result<(), String> {
    if let Some(raw) = raw {
        return atomic_write(path, raw.as_bytes());
    }
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("删除配置失败 ({}): {e}", path.display())),
    }
}

pub(crate) fn is_3p(root: &Path) -> bool {
    read_optional(&root.join("claude_desktop_config.json"))
        .ok()
        .flatten()
        .and_then(|raw| parse_object(&raw, "Claude Desktop 设置").ok())
        .is_some_and(|obj| obj.get("deploymentMode").and_then(Value::as_str) == Some("3p"))
}

fn index(raw: Option<&str>) -> Result<Map<String, Value>, String> {
    let obj = parse_object(raw.unwrap_or_default(), "Claude Desktop 配置库索引")?;
    if obj.get("entries").is_some_and(|v| !v.is_array()) {
        return Err("Claude Desktop 配置库的 entries 不是数组，未修改配置".into());
    }
    Ok(obj)
}

fn applied(obj: &Map<String, Value>) -> Option<&str> {
    obj.get("appliedId").and_then(Value::as_str)
}

fn has_entry(obj: &Map<String, Value>, id: &str) -> bool {
    obj.get("entries")
        .and_then(Value::as_array)
        .is_some_and(|entries| entries.iter().any(|e| e["id"].as_str() == Some(id)))
}

fn select_profile(mut obj: Map<String, Value>) -> Map<String, Value> {
    if !has_entry(&obj, PROFILE_ID) {
        obj.entry("entries")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .expect("entries was validated by index()")
            .push(json!({"id": PROFILE_ID, "name": "Model Router"}));
    }
    obj.insert("appliedId".into(), json!(PROFILE_ID));
    obj
}

fn parse_backup(raw: &str, config_path: &Path) -> Result<SavedImport, String> {
    let saved: SavedImport = serde_json::from_str(raw)
        .map_err(|_| "无法读取 Claude Desktop 接入备份，未修改配置".to_string())?;
    if saved.version != 1 || saved.config_path != config_path {
        return Err("Claude Desktop 接入备份不属于当前配置目录，未修改配置".into());
    }
    Ok(saved)
}

fn is_uuid(id: &str) -> bool {
    // IDs are also filenames; never treat arbitrary strings from the index as paths.
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

pub(crate) fn inspect(
    root: &Path,
    backup_root: &Path,
    addr: &str,
    fingerprint: Option<&str>,
) -> ClientInspection {
    let _transaction = import_lock();
    let path = index_path(root);
    let saved = read_optional(&backup_path(backup_root))
        .ok()
        .flatten()
        .and_then(|raw| parse_backup(&raw, &path).ok());
    let mut out = ClientInspection {
        status: ClientStatus::default(),
        managed: saved.is_some(),
        has_backup: saved.is_some(),
        auth_current: saved.as_ref().is_none_or(|s| {
            fingerprint == Some(s.token_fingerprint.as_str())
                && read_optional(&profile_path(root, PROFILE_ID))
                    .ok()
                    .flatten()
                    .and_then(|raw| parse_object(&raw, "Claude Desktop 配置").ok())
                    .and_then(|profile| {
                        profile
                            .get(API_KEY)?
                            .as_str()
                            .map(|key| sha256_hex(key.as_bytes()))
                    })
                    .as_deref()
                    == Some(s.sealed_key_fingerprint.as_str())
        }),
    };
    let Some(meta) = read_optional(&path)
        .ok()
        .flatten()
        .and_then(|raw| index(Some(&raw)).ok())
    else {
        return out;
    };
    let Some(id) = applied(&meta).filter(|id| is_uuid(id)) else {
        return out;
    };
    let Some(profile) = read_optional(&profile_path(root, id))
        .ok()
        .flatten()
        .and_then(|raw| parse_object(&raw, "Claude Desktop 配置").ok())
    else {
        return out;
    };
    let base = profile
        .get("inferenceGatewayBaseUrl")
        .and_then(Value::as_str);
    let endpoint = saved.as_ref().map_or(addr, |saved| saved.endpoint.as_str());
    out.status = ClientStatus {
        imported: id == PROFILE_ID
            && has_entry(&meta, PROFILE_ID)
            && profile.get("inferenceProvider").and_then(Value::as_str) == Some("gateway")
            && base.is_some_and(|url| same_url(url, &Endpoints::new(endpoint, "").base())),
        points_to: base.map(sanitize_display_url),
        model: profile
            .get("inferenceModels")
            .and_then(|models| models.get(0))
            .and_then(|model| model.get("name"))
            .and_then(Value::as_str)
            .map(|name| router_core::config::normalize_gateway_model_alias(name).into_owned()),
    };
    out
}

pub(crate) fn apply(
    root: &Path,
    backup_root: &Path,
    ep: &Endpoints,
) -> Result<ImportOutcome, String> {
    let _transaction = import_lock();
    if !is_3p(root) {
        return Err(NEEDS_3P.into());
    }
    let path = index_path(root);
    let profile = profile_path(root, PROFILE_ID);
    let backup = backup_path(backup_root);
    let raw = read_optional(&path)?;
    let current = index(raw.as_deref())?;
    let prior_profile = read_optional(&profile)?;
    let prior_backup = read_optional(&backup)?;
    let prior = prior_backup
        .as_deref()
        .map(|raw| parse_backup(raw, &path))
        .transpose()?;
    if prior.is_none()
        && (prior_profile.is_some()
            || has_entry(&current, PROFILE_ID)
            || applied(&current) == Some(PROFILE_ID))
    {
        return Err("Model Router 的 3P 配置已存在但没有对应备份，未覆盖".into());
    }
    if let Some(prior) = &prior {
        // Allow retry after an interrupted write, but not when the user has
        // since selected another profile. Disconnect first in that case.
        if applied(&current) != Some(PROFILE_ID)
            && current != index(prior.original_index.as_deref())?
        {
            return Err("Claude Desktop 已切换配置，请先关闭接入开关，再重新接入".into());
        }
    }
    let selected = select_profile(current.clone());
    let key = seal_token(&ep.token)?;
    let profile_content = json!({
        "inferenceProvider": "gateway",
        "inferenceGatewayBaseUrl": ep.base(),
        "inferenceGatewayAuthScheme": "bearer",
        (API_KEY): key,
        "inferenceModels": inference_models(ep),
    });
    let saved = SavedImport {
        version: 1,
        config_path: path.clone(),
        original_index: prior.as_ref().map_or(raw, |s| s.original_index.clone()),
        endpoint: ep.addr.clone(),
        token_fingerprint: sha256_hex(ep.token.as_bytes()),
        sealed_key_fingerprint: sha256_hex(key.as_bytes()),
    };
    let backup_content = serde_json::to_vec_pretty(&saved).map_err(|e| e.to_string())?;
    let profile_content = serde_json::to_vec_pretty(&profile_content).map_err(|e| e.to_string())?;
    let index_content = serde_json::to_vec_pretty(&selected).map_err(|e| e.to_string())?;

    atomic_write(&backup, &backup_content)?;
    if let Err(err) = atomic_write(&profile, &profile_content) {
        restore(&backup, prior_backup.as_deref())
            .map_err(|undo| format!("{err}；恢复接入记录失败：{undo}"))?;
        return Err(err);
    }
    if selected != current {
        if let Err(err) = atomic_write(&path, &index_content) {
            // On failed repair keep the journal for a later safe disconnect.
            restore(&profile, prior_profile.as_deref())
                .and_then(|_| restore(&backup, prior_backup.as_deref()))
                .map_err(|undo| format!("{err}；恢复接入前状态失败：{undo}"))?;
            return Err(err);
        }
    }
    Ok(ImportOutcome {
        client_id: ID.into(),
        config_path: path.display().to_string(),
        backup_path: saved
            .original_index
            .is_some()
            .then(|| backup.display().to_string()),
        backup_created: prior.is_none(),
        config_was_absent: saved.original_index.is_none(),
        changes: vec![
            "启用 Model Router 3P 配置（Bearer 令牌通过 Windows DPAPI 加密）".into(),
            format!("inferenceGatewayBaseUrl → {}", ep.base()),
        ],
    })
}

pub(crate) fn rollback(root: &Path, backup_root: &Path) -> Result<RollbackOutcome, String> {
    let _transaction = import_lock();
    let path = index_path(root);
    let backup = backup_path(backup_root);
    let saved = parse_backup(
        &read_optional(&backup)?.ok_or_else(|| {
            "找不到 Claude Desktop 原配置备份，无法安全切回之前的配置".to_string()
        })?,
        &path,
    )?;
    let raw = read_optional(&path)?;
    let mut current = index(raw.as_deref())?;
    let original = index(saved.original_index.as_deref())?;
    if !has_entry(&current, PROFILE_ID) && applied(&current) != Some(PROFILE_ID) {
        // Already deselected (e.g. after a crash mid-rollback).
    } else if current == select_profile(original.clone()) {
        restore(&path, saved.original_index.as_deref())?;
    } else {
        // The app may have added/selected profiles after import. Remove only
        // our entry; don't undo the user's later edits to the library.
        if let Some(entries) = current.get_mut("entries").and_then(Value::as_array_mut) {
            entries.retain(|entry| entry["id"].as_str() != Some(PROFILE_ID));
        }
        if applied(&current) == Some(PROFILE_ID) {
            if let Some(id) = applied(&original).filter(|id| has_entry(&current, id)) {
                current.insert("appliedId".into(), json!(id));
            } else {
                current.remove("appliedId");
            }
        }
        let data = serde_json::to_vec_pretty(&current).map_err(|e| e.to_string())?;
        atomic_write(&path, &data)?;
    }
    restore(&profile_path(root, PROFILE_ID), None)?;
    restore(&backup, None)?;
    Ok(RollbackOutcome {
        client_id: ID.into(),
        config_path: path.display().to_string(),
        restored_from: Some(backup.display().to_string()),
    })
}

#[cfg(windows)]
const ENTROPY: &str = "anthropic.claude.crossProfileSecret.v1";
#[cfg(windows)]
const SEALED_PREFIX: &str = "__sealed__:v1:";

#[cfg(windows)]
fn seal_token(token: &str) -> Result<String, String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use std::{ptr, slice};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let value = json!({"configLibrary": {"key": API_KEY, "value": token}});
    let mut plaintext = format!("{ENTROPY}:{value}").into_bytes();
    let mut entropy = ENTROPY.as_bytes().to_vec();
    let data = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(plaintext.len()).map_err(|_| "Claude Desktop 令牌过长")?,
        pbData: plaintext.as_mut_ptr(),
    };
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // DPAPI allocates the output, which must be released with LocalFree.
    let ok = unsafe {
        CryptProtectData(
            &data,
            ptr::null(),
            &entropy,
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        return Err(format!(
            "无法加密 Claude Desktop 网关令牌: {}",
            std::io::Error::last_os_error()
        ));
    }
    let sealed = unsafe {
        let encoded = STANDARD.encode(slice::from_raw_parts(out.pbData, out.cbData as usize));
        LocalFree(out.pbData.cast());
        encoded
    };
    Ok(format!("{SEALED_PREFIX}{sealed}"))
}

#[cfg(not(windows))]
fn seal_token(_token: &str) -> Result<String, String> {
    Err("当前仅支持 Windows Claude Desktop 3P 一键接入".into())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const ORIGINAL: &str = "2d30a902-80df-45e4-b079-4a43a1398621";
    const ADDR: &str = "127.0.0.1:8787";
    const TOKEN: &str = "fake-router-token-for-test-only";

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(mode: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "router-test-3p-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir_all(dir.join("Claude-3p")).unwrap();
            fs::write(
                dir.join("Claude-3p/claude_desktop_config.json"),
                json!({"deploymentMode": mode}).to_string(),
            )
            .unwrap();
            Self(dir)
        }

        fn root(&self) -> PathBuf {
            self.0.join("Claude-3p")
        }
        fn backups(&self) -> PathBuf {
            self.0.join("backups")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn imports_and_refreshes_with_windows_dpapi_then_restores_original() {
        let f = Fixture::new("3p");
        let root = f.root();
        let ep = Endpoints::new(ADDR, TOKEN);
        let path = index_path(&root);
        let original_index = format!("\u{feff}{{\"appliedId\":\"{ORIGINAL}\",\"entries\":[{{\"id\":\"{ORIGINAL}\",\"name\":\"Other\"}}]}}\r\n");
        let original_profile =
            r#"{"inferenceGatewayBaseUrl":"https://other.invalid","custom":true}"#;
        atomic_write(&path, original_index.as_bytes()).unwrap();
        let other_path = profile_path(&root, ORIGINAL);
        atomic_write(&other_path, original_profile.as_bytes()).unwrap();
        let mode_path = root.join("claude_desktop_config.json");
        let mode_before = fs::read(&mode_path).unwrap();
        let out = apply(&root, &f.backups(), &ep).unwrap();
        assert!(out.backup_created);
        assert!(!format!("{out:?}").contains(TOKEN));
        assert!(!fs::read_to_string(backup_path(&f.backups()))
            .unwrap()
            .contains(TOKEN));
        let profile_text = fs::read_to_string(profile_path(&root, PROFILE_ID)).unwrap();
        assert!(!profile_text.contains(TOKEN));
        assert_eq!(
            applied(&index(read_optional(&path).unwrap().as_deref()).unwrap()),
            Some(PROFILE_ID)
        );
        let config: Value = serde_json::from_str(&profile_text).unwrap();
        assert_eq!(config["inferenceGatewayAuthScheme"], "bearer");
        assert_eq!(config["inferenceGatewayBaseUrl"], ep.base());
        assert_eq!(
            config["inferenceModels"][0]["name"],
            "rostercast-auto/claude-sonnet-4-6"
        );
        assert_eq!(
            config["inferenceModels"][0]["behavesAs"],
            "claude-sonnet-4-6"
        );
        let plaintext = unseal_for_test(config[API_KEY].as_str().unwrap());
        let payload = plaintext
            .strip_prefix("anthropic.claude.crossProfileSecret.v1:")
            .unwrap();
        let payload: Value = serde_json::from_str(payload).unwrap();
        assert_eq!(payload["configLibrary"]["key"], API_KEY);
        assert_eq!(payload["configLibrary"]["value"], TOKEN);
        let rotated = Endpoints::new("127.0.0.1:9876", "fake-rotated-token");
        let fingerprint = sha256_hex(rotated.token.as_bytes());
        let stale = inspect(&root, &f.backups(), &rotated.addr, Some(&fingerprint));
        assert!(stale.managed && stale.status.imported && !stale.auth_current);
        assert!(!apply(&root, &f.backups(), &rotated).unwrap().backup_created);
        let refreshed = inspect(&root, &f.backups(), &rotated.addr, Some(&fingerprint));
        assert!(refreshed.has_backup && refreshed.status.imported && refreshed.auth_current);
        rollback(&root, &f.backups()).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), original_index);
        assert_eq!(fs::read_to_string(other_path).unwrap(), original_profile);
        assert_eq!(fs::read(mode_path).unwrap(), mode_before);
        assert!(!profile_path(&root, PROFILE_ID).exists());
        assert!(!backup_path(&f.backups()).exists());
    }

    #[test]
    fn route_selection_updates_default_and_disconnect_restores_original_index() {
        let f = Fixture::new("3p");
        let root = f.root();
        let ep = Endpoints::new(ADDR, TOKEN);
        let path = index_path(&root);
        let original_index = format!(
            "{{\"appliedId\":\"{ORIGINAL}\",\"entries\":[{{\"id\":\"{ORIGINAL}\",\"name\":\"Other\"}}]}}"
        );
        atomic_write(&path, original_index.as_bytes()).unwrap();
        apply(&root, &f.backups(), &ep).unwrap();
        let route_groups = vec![
            crate::client_import::RouteGroupModel {
                id: "first".into(),
                name: "首选组".into(),
            },
            crate::client_import::RouteGroupModel {
                id: "second".into(),
                name: "审校组".into(),
            },
        ];
        let first = Endpoints::with_target(ADDR, TOKEN, "route/first", route_groups.clone());
        let second = Endpoints::with_target(ADDR, TOKEN, "route/second", route_groups);
        let first_out = apply(&root, &f.backups(), &first).unwrap();
        let second_out = apply(&root, &f.backups(), &second).unwrap();
        assert!(!first_out.backup_created);
        assert!(!second_out.backup_created);

        let profile: Value = serde_json::from_str(
            &read_optional(&profile_path(&root, PROFILE_ID))
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            profile["inferenceModels"][0]["name"],
            "route-second/claude-sonnet-4-6"
        );
        assert!(profile["inferenceModels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|model| model["name"] == "route-first/claude-sonnet-4-6"));
        let detected = inspect(&root, &f.backups(), ADDR, None);
        assert_eq!(detected.status.model.as_deref(), Some("route/second"));
        let saved: SavedImport =
            serde_json::from_str(&fs::read_to_string(backup_path(&f.backups())).unwrap()).unwrap();
        assert_eq!(
            saved.original_index.as_deref(),
            Some(original_index.as_str())
        );

        rollback(&root, &f.backups()).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), original_index);
        assert!(!profile_path(&root, PROFILE_ID).exists());
        assert!(!backup_path(&f.backups()).exists());
    }

    #[test]
    fn rollback_preserves_profiles_added_or_selected_after_import() {
        let f = Fixture::new("3p");
        let root = f.root();
        let ep = Endpoints::new(ADDR, TOKEN);
        let path = index_path(&root);
        apply(&root, &f.backups(), &ep).unwrap();
        let mut current = index(read_optional(&path).unwrap().as_deref()).unwrap();
        current["entries"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id": ORIGINAL, "name": "New profile"}));
        current.insert("appliedId".into(), json!(ORIGINAL));
        let index_text = serde_json::to_vec_pretty(&current).unwrap();
        atomic_write(&path, &index_text).unwrap();
        assert!(apply(&root, &f.backups(), &ep).is_err());
        assert_eq!(fs::read(&path).unwrap(), index_text);
        rollback(&root, &f.backups()).unwrap();
        let restored = index(read_optional(&path).unwrap().as_deref()).unwrap();
        assert_eq!(applied(&restored), Some(ORIGINAL));
        assert_eq!(
            restored["entries"],
            json!([{"id": ORIGINAL, "name": "New profile"}])
        );
        assert!(!profile_path(&root, PROFILE_ID).exists());
    }

    #[test]
    fn absent_index_round_trips_and_standard_mode_refuses_to_write() {
        let f = Fixture::new("3p");
        let root = f.root();
        let ep = Endpoints::new(ADDR, TOKEN);
        assert!(apply(&root, &f.backups(), &ep).unwrap().config_was_absent);
        rollback(&root, &f.backups()).unwrap();
        assert!(!index_path(&root).exists());
        assert!(!profile_path(&root, PROFILE_ID).exists());

        let f = Fixture::new("standard");
        let root = f.root();
        assert_eq!(apply(&root, &f.backups(), &ep).unwrap_err(), NEEDS_3P);
        assert!(!index_path(&root).exists());
        assert!(!f.backups().exists());
    }

    fn unseal_for_test(value: &str) -> String {
        use base64::{engine::general_purpose::STANDARD, Engine};
        use std::{ptr, slice};
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Cryptography::{
            CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        };

        let mut ciphertext = STANDARD
            .decode(value.strip_prefix("__sealed__:v1:").unwrap())
            .unwrap();
        let mut entropy = b"anthropic.claude.crossProfileSecret.v1".to_vec();
        let data = CRYPT_INTEGER_BLOB {
            cbData: ciphertext.len() as u32,
            pbData: ciphertext.as_mut_ptr(),
        };
        let entropy = CRYPT_INTEGER_BLOB {
            cbData: entropy.len() as u32,
            pbData: entropy.as_mut_ptr(),
        };
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        unsafe {
            let ok = CryptUnprotectData(
                &data,
                ptr::null_mut(),
                &entropy,
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            );
            assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
            let plain = slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            LocalFree(out.pbData.cast());
            String::from_utf8(plain).unwrap()
        }
    }
}
