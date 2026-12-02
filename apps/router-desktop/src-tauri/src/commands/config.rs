use std::path::Path;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use router_core::config::Config;
use router_core::controller::GatewayStatus;

use crate::storage::{config_file_path, save_config_atomic};

use super::{emit_status, DesktopState};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigPayload {
    /// Authoritative controller snapshot for every runtime-facing page.
    pub config: Config,
    /// Independently editable disk draft; may be incomplete and not active.
    pub draft_config: Option<Config>,
    pub has_unapplied_changes: bool,
    pub draft_error: Option<String>,
    pub config_path: String,
    pub load_warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationResult {
    pub valid: bool,
    pub warnings: Vec<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveConfigResult {
    pub status: GatewayStatus,
    pub warnings: Vec<String>,
}

#[tauri::command]
pub async fn get_config(state: State<'_, DesktopState>) -> Result<ConfigPayload, String> {
    let config = state.controller.config_snapshot();
    let path = config_file_path();
    // Parsing only: incomplete drafts remain editable, with no secret lookup,
    // initialization, backup, or mutation of the running controller.
    let (draft_config, draft_error) = match Config::from_file(&path) {
        Ok(draft) => (Some(draft), None),
        Err(error) => (None, Some(format!("读取磁盘草稿失败：{error}"))),
    };
    let has_unapplied_changes = draft_config.as_ref().is_some_and(|draft| draft != &config);
    Ok(ConfigPayload {
        config,
        draft_config,
        has_unapplied_changes,
        draft_error,
        config_path: path.display().to_string(),
        load_warning: state
            .config_load_warning
            .read()
            .expect("warning lock")
            .clone(),
    })
}

#[tauri::command]
pub async fn validate_config(config: Config) -> Result<ValidationResult, String> {
    match config.validate_structure() {
        Ok(warnings) => Ok(ValidationResult {
            valid: true,
            warnings,
            error: None,
        }),
        Err(err) => Ok(ValidationResult {
            valid: false,
            warnings: Vec::new(),
            error: Some(err.to_string()),
        }),
    }
}

/// 启动时配置文件解析失败、界面正拿默认配置顶着时，拒绝把默认配置写回磁盘。
fn ensure_config_not_corrupt(state: &DesktopState) -> Result<(), String> {
    if let Some(backup) = state
        .config_corrupt_backup
        .read()
        .expect("corrupt lock")
        .clone()
    {
        return Err(format!(
            "启动时配置文件无法解析，界面当前显示的是内置默认配置。为避免覆盖你的原配置，保存已被阻止；原文件备份在 {}。请先修复配置文件或从备份恢复后重启应用。",
            backup.display()
        ));
    }
    Ok(())
}

pub(crate) async fn save_and_reload_config_inner(
    state: &DesktopState,
    config: Config,
    config_path: &Path,
) -> Result<SaveConfigResult, String> {
    ensure_config_not_corrupt(state)?;
    let warnings = config.validate_structure().map_err(|e| e.to_string())?;
    let real_secrets = state.secrets.real_only();
    let status = state
        .controller
        .reload_config_persist(config, &real_secrets, |cfg| {
            save_config_atomic(config_path, cfg)
        })
        .await?;

    // Failed validation, listener reservation or storage must not stop mock mode.
    state.secrets.set_mock_overrides(None);
    state.mock_server.stop().await;
    state
        .controller
        .telemetry()
        .ledger()
        .set_recording_enabled(true);

    *state.config_load_warning.write().expect("warning lock") = None;
    Ok(SaveConfigResult { status, warnings })
}

#[tauri::command]
pub async fn save_and_reload_config(
    app: AppHandle,
    state: State<'_, DesktopState>,
    config: Config,
) -> Result<SaveConfigResult, String> {
    let res = save_and_reload_config_inner(&state, config, &config_file_path()).await?;
    emit_status(&app, &res.status);
    Ok(res)
}

/// Saves only the disk draft without strict endpoint completeness or secrets.
/// Even a stopped controller keeps its snapshot until an explicit apply, so a
/// concurrent gateway start can never be reset/stopped by a draft save.
#[tauri::command]
pub async fn save_config_draft(
    state: State<'_, DesktopState>,
    config: Config,
) -> Result<GatewayStatus, String> {
    ensure_config_not_corrupt(&state)?;
    save_config_atomic(&config_file_path(), &config)?;
    *state.config_load_warning.write().expect("warning lock") = None;

    Ok(state.controller.status().await)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ApplyFixture {
        state: DesktopState,
        addr: String,
        config_path: std::path::PathBuf,
        upstream_release: Arc<tokio::sync::Notify>,
        token: String,
    }

    impl ApplyFixture {
        async fn new() -> Self {
            use axum::{body::Body, http::HeaderMap, routing::post, Json, Router};
            use router_core::config::SecretSource;
            use serde_json::{json, Value};
            use std::sync::atomic::{AtomicU32, Ordering};
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let unique = format!(
                "{}_{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            let key = format!("MODEL_ROUTER_RC_TEST_KEY_{unique}");
            let token_name = format!("MODEL_ROUTER_RC_TEST_TOKEN_{unique}");
            let token = "local-test-token".to_string();
            std::env::set_var(&key, "up-v1");
            std::env::set_var(&token_name, &token);
            let upstream_release = Arc::new(tokio::sync::Notify::new());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let upstream = listener.local_addr().unwrap();
            let route = |release: Arc<tokio::sync::Notify>, prefix: &'static str| {
                post(
                    move |headers: HeaderMap, Json(req): Json<Value>| async move {
                        let auth = headers
                            .get("authorization")
                            .and_then(|h| h.to_str().ok())
                            .unwrap_or("");
                        let id = format!("{prefix}-{}", auth.trim_start_matches("Bearer "));
                        if req["stream"] == true {
                            let (tx, rx) = tokio::sync::mpsc::channel::<
                                Result<bytes::Bytes, std::io::Error>,
                            >(4);
                            tokio::spawn(async move {
                                let first = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ready\"}\n\n";
                                if tx.send(Ok(first.into())).await.is_err() {
                                    return;
                                }
                                tokio::select! { _ = release.notified() => {}, _ = tx.closed() => return }
                                let done = format!("data: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"{id}\",\"status\":\"completed\"}}}}\n\n");
                                let _ = tx.send(Ok(done.into())).await;
                            });
                            return (
                                [("content-type", "text/event-stream")],
                                Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(rx)),
                            );
                        }
                        let reply =
                            json!({"id":id,"status":"completed","output":[],"model":req["model"]});
                        (
                            [("content-type", "application/json")],
                            Body::from(reply.to_string()),
                        )
                    },
                )
            };
            let app = Router::new()
                .route("/v1/responses", route(upstream_release.clone(), "p1"))
                .route(
                    "/second/v1/responses",
                    route(upstream_release.clone(), "p2"),
                );
            tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let mut cfg = build_mock_config("127.0.0.1:0".to_string(), upstream);
            cfg.server.token_env = token_name;
            cfg.server.token_source = SecretSource::Env;
            cfg.server.stream_idle_timeout_ms = 3000;
            cfg.providers
                .retain(|p| p.protocol == router_core::config::Protocol::Responses);
            cfg.models.retain(|m| m.provider == cfg.providers[0].name);
            cfg.providers[0].api_key_env = key.clone();
            cfg.providers[0].secret_source = SecretSource::Env;
            let mut second = cfg.providers[0].clone();
            second.name = "second".into();
            second.base_url = format!("http://{upstream}/second/v1");
            second.api_key_env = format!("{key}_SECOND");
            std::env::set_var(&second.api_key_env, "second-fixed");
            let mut model = cfg
                .models
                .iter()
                .find(|m| m.id == "mock-resp-flagship")
                .unwrap()
                .clone();
            cfg.models.retain(|m| m.id == "mock-resp-flash");
            model.provider = second.name.clone();
            cfg.models.push(model);
            cfg.providers.push(second);
            cfg.routing.basic_routing = Some(router_core::config::BasicRoutingConfig {
                flash: vec![router_core::config::RouteMember {
                    provider: cfg.models[0].provider.clone(),
                    id: cfg.models[0].id.clone(),
                }],
                flagship: vec![router_core::config::RouteMember {
                    provider: cfg.models[1].provider.clone(),
                    id: cfg.models[1].id.clone(),
                }],
            });
            let dir = std::env::temp_dir().join(format!("model-router-rc-{unique}"));
            std::fs::create_dir(&dir).unwrap();
            let config_path = dir.join("config.toml");
            save_config_atomic(&config_path, &cfg).unwrap();
            let state = DesktopState {
                controller: Arc::new(GatewayController::new(cfg)),
                secrets: Arc::new(DesktopSecretProvider::new()),
                mock_server: Arc::new(MockServerManager::default()),
                settings: RwLock::new(AppSettings::default()),
                config_load_warning: RwLock::new(None),
                config_corrupt_backup: RwLock::new(None),
                client_detection_cache: RwLock::new(None),
            };
            let addr = state
                .controller
                .start(state.secrets.as_ref())
                .await
                .unwrap()
                .listen_addr
                .unwrap();
            Self {
                state,
                addr,
                config_path,
                upstream_release,
                token,
            }
        }

        async fn post(&self, payload: serde_json::Value) -> reqwest::Response {
            reqwest::Client::new()
                .post(format!("http://{}/v1/responses", self.addr))
                .timeout(std::time::Duration::from_secs(5))
                .bearer_auth(&self.token)
                .json(&payload)
                .send()
                .await
                .unwrap()
        }

        fn config(&self) -> Config {
            self.state.controller.config_snapshot()
        }

        async fn apply(&self, config: Config) -> Result<SaveConfigResult, String> {
            save_and_reload_config_inner(&self.state, config, &self.config_path).await
        }

        async fn assert_unchanged(&self, before: &Config, disk: &[u8]) {
            assert_eq!(&self.config(), before, "runtime config changed on failure");
            assert_eq!(std::fs::read(&self.config_path).unwrap(), disk);
            assert_eq!(
                self.state.controller.status().await.listen_addr.as_deref(),
                Some(self.addr.as_str())
            );
            assert_eq!(
                self.post(serde_json::json!({"model":"fast","input":"ok"}))
                    .await
                    .status(),
                200
            );
        }
    }

    impl Drop for ApplyFixture {
        fn drop(&mut self) {
            let cfg = self.state.controller.config_snapshot();
            std::env::remove_var(cfg.server.token_env);
            for p in cfg.providers {
                std::env::remove_var(p.api_key_env);
            }
            let _ = std::fs::remove_dir_all(self.config_path.parent().unwrap());
        }
    }

    #[tokio::test]
    async fn rc_apply_noop_keeps_session_and_listener() {
        let f = ApplyFixture::new().await;
        let first: serde_json::Value = f
            .post(serde_json::json!({"model":"fast","input":"hi"}))
            .await
            .json()
            .await
            .unwrap();
        let result = f.apply(f.config()).await.unwrap();
        assert_eq!(result.status.listen_addr.as_deref(), Some(f.addr.as_str()));
        let res = f.post(serde_json::json!({"model":"auto","input":"go on","previous_response_id":first["id"]})).await;
        assert_eq!(res.status(), 200, "{}", res.text().await.unwrap());
    }

    #[tokio::test]
    async fn rc_apply_explicit_empty_basic_slots_preserves_custom_only_config() {
        use router_core::config::{BasicRoutingConfig, RouteGroup, RouteMember, RouteNoMatch};
        let f = ApplyFixture::new().await;
        let mut cfg = f.config();
        let members: Vec<_> = cfg
            .models
            .iter()
            .map(|model| RouteMember {
                provider: model.provider.clone(),
                id: model.id.clone(),
            })
            .collect();
        cfg.route_groups.push(RouteGroup {
            hard_rules: Vec::new(),
            roles: Vec::new(),
            id: "custom-only".into(),
            name: "Custom only".into(),
            description: String::new(),
            enabled: true,
            default_member: members[0].clone(),
            members,
            default_fallbacks: vec![],
            allow_member_fallback: false,
            on_no_match: RouteNoMatch::Default,
            classifier: None,
        });
        cfg.routing.basic_routing = Some(BasicRoutingConfig::default());
        let applied = f.apply(cfg.clone()).await.unwrap();
        assert!(applied.status.running);
        assert_eq!(f.config(), cfg);
        assert_eq!(Config::from_file(&f.config_path).unwrap(), cfg);
        for alias in ["auto", "fast", "strong"] {
            let response = f
                .post(serde_json::json!({"model":alias,"input":"hello"}))
                .await;
            assert_eq!(response.status(), 503);
            let body: serde_json::Value = response.json().await.unwrap();
            assert_eq!(body["error"]["code"], "no_qualified_candidate");
        }
        assert_eq!(
            f.post(serde_json::json!({"model":"route/custom-only","input":"hello"}))
                .await
                .status(),
            200
        );
        f.state.controller.stop().await.unwrap();
    }

    #[tokio::test]
    async fn rc_apply_compatible_with_stream_in_flight() {
        let f = ApplyFixture::new().await;
        let mut res = f
            .post(serde_json::json!({"model":"fast","input":"go","stream":true}))
            .await;
        assert!(String::from_utf8_lossy(&res.chunk().await.unwrap().unwrap()).contains("ready"));
        let mut changed = f.config();
        changed.server.chat = Some(false);
        changed.routing.affinity_capacity += 4;
        let result = f.apply(changed.clone()).await.unwrap();
        assert_eq!(result.status.listen_addr.as_deref(), Some(f.addr.as_str()));
        assert_eq!(Config::from_file(&f.config_path).unwrap(), changed);
        f.upstream_release.notify_one();
        assert!(res.text().await.unwrap().contains("response.completed"));
        assert_eq!(f.post(serde_json::json!({"model":"fast","input":"go on","previous_response_id":"p1-up-v1"})).await.status(), 200);
    }

    #[tokio::test]
    async fn rc_apply_rejects_invalid_and_occupied_address_without_changes() {
        let f = ApplyFixture::new().await;
        let before = f.config();
        let disk = std::fs::read(&f.config_path).unwrap();
        let mut changed = before.clone();
        changed.server.listen = "0.0.0.0:5555".into();
        assert!(f.apply(changed).await.is_err());
        f.assert_unchanged(&before, &disk).await;
        let occupied = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut changed = before.clone();
        changed.server.listen = occupied.local_addr().unwrap().to_string();
        let mut stream = f
            .post(serde_json::json!({"model":"fast","input":"go","stream":true}))
            .await;
        assert!(stream.chunk().await.unwrap().is_some());
        assert!(f.apply(changed).await.unwrap_err().contains("bind"));
        f.assert_unchanged(&before, &disk).await;
        f.upstream_release.notify_one();
        assert!(stream.text().await.unwrap().contains("response.completed"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn rc_apply_write_failure_preserves_disk_runtime_and_http() {
        use std::os::windows::fs::OpenOptionsExt;
        let f = ApplyFixture::new().await;
        let before = f.config();
        let disk = std::fs::read(&f.config_path).unwrap();
        // Deny FILE_SHARE_DELETE to force the atomic replacement itself to fail.
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&f.config_path)
            .unwrap();
        let mut changed = before.clone();
        changed.server.messages = false;
        assert!(f.apply(changed).await.is_err(), "locked file was replaced");
        drop(lock);
        f.assert_unchanged(&before, &disk).await;
    }

    #[tokio::test]
    async fn rc_apply_rotated_key_only_invalidates_affected_bindings() {
        let f = ApplyFixture::new().await;
        let first: serde_json::Value = f
            .post(serde_json::json!({"model":"fast","input":"one"}))
            .await
            .json()
            .await
            .unwrap();
        let second: serde_json::Value = f
            .post(serde_json::json!({"model":"strong","input":"two"}))
            .await
            .json()
            .await
            .unwrap();
        assert_eq!(first["id"], "p1-up-v1");
        assert_eq!(second["id"], "p2-second-fixed");
        let mut old_stream = f
            .post(serde_json::json!({"model":"fast","input":"go","stream":true}))
            .await;
        assert!(old_stream.chunk().await.unwrap().is_some());
        let cfg = f.config();
        std::env::set_var(&cfg.providers[0].api_key_env, "up-v2");
        f.apply(cfg).await.unwrap();
        f.upstream_release.notify_one();
        assert!(old_stream
            .text()
            .await
            .unwrap()
            .contains("response.completed"));
        assert_eq!(f.post(serde_json::json!({"model":"auto","input":"continue","previous_response_id":first["id"]})).await.status(), 409);
        assert_eq!(f.post(serde_json::json!({"model":"auto","input":"continue","previous_response_id":second["id"]})).await.status(), 200);
        let new: serde_json::Value = f
            .post(serde_json::json!({"model":"fast","input":"new"}))
            .await
            .json()
            .await
            .unwrap();
        assert_eq!(new["id"], "p1-up-v2", "the new key must reach the upstream");
    }
    use crate::mock_server::{build_mock_config, build_mock_secrets};
    use crate::storage::default_starter_config;
    use std::sync::{Arc, RwLock};

    use crate::keyring_store::DesktopSecretProvider;
    use crate::mock_server::MockServerManager;
    use router_core::controller::GatewayController;

    use crate::storage::AppSettings;

    /// 启动时配置解析失败 → 界面拿默认配置顶着。此时任何保存都必须被拒绝，
    /// 否则用户随手一点就会把原文件盖成默认配置（P0-4）。
    #[tokio::test]
    async fn corrupt_config_state_blocks_both_save_paths() {
        let controller = Arc::new(GatewayController::new(default_starter_config()));
        let backup = std::env::temp_dir().join("config.toml.corrupt-1");
        let state = DesktopState {
            controller,
            secrets: Arc::new(DesktopSecretProvider::new()),
            mock_server: Arc::new(MockServerManager::default()),
            settings: RwLock::new(AppSettings::default()),
            config_load_warning: RwLock::new(Some("corrupt".to_string())),
            config_corrupt_backup: RwLock::new(Some(backup.clone())),
            client_detection_cache: RwLock::new(None),
        };

        let draft_err = ensure_config_not_corrupt(&state).expect_err("draft save must be blocked");
        assert!(
            draft_err.contains(&backup.display().to_string()),
            "{draft_err}"
        );

        let tmp = std::env::temp_dir().join(format!("mr_blocked_save_{}.toml", std::process::id()));
        let reload_err = save_and_reload_config_inner(&state, default_starter_config(), &tmp)
            .await
            .expect_err("apply save must be blocked");
        assert!(
            reload_err.contains(&backup.display().to_string()),
            "{reload_err}"
        );
        assert!(!tmp.exists(), "blocked save must not touch the target file");
    }

    #[tokio::test]
    async fn save_and_reload_failure_preserves_running_mock_gateway() {
        let mock_server = Arc::new(MockServerManager::default());
        let mock_addr = mock_server.ensure_started().await.expect("mock upstream");
        let mock_cfg = build_mock_config("127.0.0.1:0".to_string(), mock_addr);

        let secrets = Arc::new(DesktopSecretProvider::new());
        secrets.set_mock_overrides(Some(build_mock_secrets()));

        let controller = Arc::new(GatewayController::new(mock_cfg));
        controller.telemetry().ledger().set_recording_enabled(false);
        let gw_status = controller
            .start(secrets.as_ref())
            .await
            .expect("mock gateway starts");
        assert!(gw_status.running);
        let original_addr = gw_status.listen_addr.clone();

        let state = DesktopState {
            controller: controller.clone(),
            secrets: secrets.clone(),
            mock_server: mock_server.clone(),
            settings: RwLock::new(AppSettings::default()),
            config_load_warning: RwLock::new(None),
            config_corrupt_backup: RwLock::new(None),
            client_detection_cache: RwLock::new(None),
        };

        // Real config whose secret names are guaranteed absent in keyring/env
        let mut real_cfg = default_starter_config();
        real_cfg.server.token_env = "NONEXISTENT_ROUTER_TEST_TOKEN_V21".to_string();
        for p in &mut real_cfg.providers {
            p.api_key_env = "NONEXISTENT_PROVIDER_TEST_KEY_V21".to_string();
        }

        let tmp_path =
            std::env::temp_dir().join(format!("model_router_v21_test_{}.toml", std::process::id()));
        let err = save_and_reload_config_inner(&state, real_cfg, &tmp_path)
            .await
            .expect_err("missing real secrets must fail");
        assert!(err.contains("NONEXISTENT_ROUTER_TEST_TOKEN_V21"));
        assert!(!tmp_path.exists());

        // Mock demo mode and running gateway must remain completely uninterrupted
        let after_gw = state.controller.status().await;
        assert!(after_gw.running);
        assert_eq!(after_gw.listen_addr, original_addr);
        let after_mock = state.mock_server.status().await;
        assert!(after_mock.active);
        assert!(
            !state.controller.telemetry().ledger().is_recording_enabled(),
            "failed reload must not re-enable real ledger recording while mock mode is still active"
        );

        let _ = state.controller.stop().await;
        state.mock_server.stop().await;
    }
}
