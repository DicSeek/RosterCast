pub mod client_antigravity;
pub mod client_claude;
mod client_claude_desktop;
pub mod client_codex;
pub mod client_import;
pub mod client_opencode;
pub mod commands;
pub mod keyring_store;
pub mod mock_server;
pub mod storage;
pub mod win_paths;

use std::sync::{Arc, RwLock};
use std::time::Duration;

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, WindowEvent};

use router_core::controller::GatewayController;
use router_core::routing::RuntimeModeOverride;
use router_core::telemetry::{MetricsSummary, RequestTelemetry, TelemetryHub};

use crate::commands::DesktopState;
use crate::keyring_store::DesktopSecretProvider;
use crate::mock_server::MockServerManager;
use crate::storage::{load_or_init_config_outcome, load_settings_outcome};

const METRICS_THROTTLE: Duration = Duration::from_millis(120);

/// Release builds run under `windows_subsystem = "windows"`, so stderr goes
/// nowhere. Mirror tracing output to a rolling file under the app data dir;
/// the diagnostic export attaches its tail (P2-17).
fn init_file_logging() {
    use tracing_subscriber::prelude::*;

    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        tracing_subscriber::EnvFilter::new("router_core=info,router_cli=info,router_desktop=info")
    });

    match tracing_appender::rolling::Builder::new()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("router")
        .filename_suffix("log")
        .max_log_files(5)
        .build(storage::log_dir())
    {
        Ok(appender) => {
            let file_layer = tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(appender);
            let _ = tracing_subscriber::registry()
                .with(filter)
                .with(file_layer)
                .try_init();
        }
        Err(err) => {
            // 落盘失败也不能让应用起不来：退回 stderr 记录器。
            eprintln!("无法初始化日志文件，日志只输出到标准错误: {err}");
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_target(false)
                .try_init()
                .ok();
        }
    }
}

pub(crate) async fn run_telemetry_forwarder<FReq, FMet>(
    mut rx: tokio::sync::broadcast::Receiver<RequestTelemetry>,
    telemetry_hub: Arc<TelemetryHub>,
    mut emit_request: FReq,
    mut emit_metrics: FMet,
) where
    FReq: FnMut(&RequestTelemetry),
    FMet: FnMut(&MetricsSummary),
{
    let mut last_metrics_emit = tokio::time::Instant::now() - METRICS_THROTTLE;
    let mut pending_trailing = false;
    let trailing_sleep = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(trailing_sleep);

    let schedule_or_emit = |last_emit: &mut tokio::time::Instant,
                            pending: &mut bool,
                            sleep: &mut std::pin::Pin<&mut tokio::time::Sleep>,
                            emit_fn: &mut FMet| {
        let elapsed = last_emit.elapsed();
        if elapsed >= METRICS_THROTTLE {
            let summary = telemetry_hub.summary();
            emit_fn(&summary);
            *last_emit = tokio::time::Instant::now();
            *pending = false;
        } else if !*pending {
            let remaining = METRICS_THROTTLE - elapsed;
            sleep
                .as_mut()
                .reset(tokio::time::Instant::now() + remaining);
            *pending = true;
        }
    };

    loop {
        tokio::select! {
            recv_res = rx.recv() => {
                match recv_res {
                    Ok(item) => {
                        emit_request(&item);
                        schedule_or_emit(
                            &mut last_metrics_emit,
                            &mut pending_trailing,
                            &mut trailing_sleep,
                            &mut emit_metrics,
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        schedule_or_emit(
                            &mut last_metrics_emit,
                            &mut pending_trailing,
                            &mut trailing_sleep,
                            &mut emit_metrics,
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        if pending_trailing {
                            let summary = telemetry_hub.summary();
                            emit_metrics(&summary);
                        }
                        break;
                    }
                }
            }
            _ = &mut trailing_sleep, if pending_trailing => {
                let summary = telemetry_hub.summary();
                emit_metrics(&summary);
                last_metrics_emit = tokio::time::Instant::now();
                pending_trailing = false;
            }
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    init_file_logging();

    let load_outcome = load_or_init_config_outcome();
    let initial_cfg = load_outcome.config.clone();
    // 配置与应用设置各自的告警合并展示，避免一条覆盖另一条。
    let settings_outcome = load_settings_outcome();
    let load_warning = [
        load_outcome.warning.clone(),
        settings_outcome.warning.clone(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    let load_warning = if load_warning.is_empty() {
        None
    } else {
        Some(load_warning.join("\n"))
    };
    let initial_settings = settings_outcome.settings;

    let secrets = Arc::new(DesktopSecretProvider::new());
    commands::ensure_local_token_if_needed(&secrets, &initial_cfg);

    let initial_onnx_cfg = initial_cfg.routing.semantic_routing.onnx.clone();
    let controller = Arc::new(GatewayController::new(initial_cfg));
    if let Err(err) = controller
        .telemetry()
        .semantic()
        .attach_storage(storage::app_data_dir().join("semantic_memory.json"))
    {
        tracing::warn!(error = %err, "加载语义反馈记忆库失败，将使用内存模式");
    }
    if let Err(err) = controller
        .telemetry()
        .bandit()
        .attach_storage(storage::app_data_dir().join("bandit_state.json"))
    {
        tracing::warn!(error = %err, "加载在线学习权重失败，将使用内存模式");
    }
    if let Err(err) = controller
        .telemetry()
        .bandit()
        .attach_shadow_log(storage::app_data_dir().join("bandit_shadow.jsonl"))
    {
        tracing::warn!(error = %err, "挂载 Bandit 影子决策日志失败");
    }
    if let Err(err) = controller
        .telemetry()
        .ledger()
        .attach_storage(storage::app_data_dir().join("savings_ledger.json"))
    {
        tracing::warn!(error = %err, "加载 7 天省钱与提速账本失败，将使用内存模式");
    }
    // If a local ONNX model is configured or already downloaded on disk, load it in the background.
    {
        let semantic = controller.telemetry().semantic().clone();
        let auto_onnx = initial_onnx_cfg.or_else(|| {
            let dir = commands::default_onnx_model_dir();
            let model = dir.join("model.onnx");
            let tok = dir.join("tokenizer.json");
            (model.exists() && tok.exists()).then(|| {
                router_core::routing::semantic::OnnxEmbedderConfig {
                    model_path: model.to_string_lossy().to_string(),
                    tokenizer_path: Some(tok.to_string_lossy().to_string()),
                    dim: router_core::routing::semantic::DEFAULT_EMBEDDING_DIM,
                    max_seq_len: 256,
                }
            })
        });
        if let Some(cfg) = auto_onnx {
            std::thread::spawn(move || {
                if let Err(err) = semantic.load_onnx_from_config(&cfg) {
                    tracing::warn!(error = %err, "启动时自动加载本地 ONNX 句向量模型失败，继续使用内置轻量向量");
                }
            });
        }
    }
    let mock_server = Arc::new(MockServerManager::default());

    let desktop_state = DesktopState {
        controller: controller.clone(),
        secrets: secrets.clone(),
        mock_server: mock_server.clone(),
        settings: RwLock::new(initial_settings),
        config_load_warning: RwLock::new(load_warning),
        config_corrupt_backup: RwLock::new(load_outcome.corrupt_backup),
        client_detection_cache: RwLock::new(None),
    };

    tauri::Builder::default()
        .manage(desktop_state)
        .setup(move |app| {
            let app_handle = app.handle().clone();

            // 客户端已接入本网关时，网关没跑就等于客户端不可用：按设置自动启动。
            if app
                .state::<DesktopState>()
                .settings
                .read()
                .map(|s| s.autostart_gateway)
                .unwrap_or(false)
            {
                let autostart_handle = app_handle.clone();
                tauri::async_runtime::spawn(async move {
                    let state = autostart_handle.state::<DesktopState>();
                    match state.controller.start(state.secrets.as_ref()).await {
                        Ok(status) => {
                            let _ = autostart_handle.emit("router://status-changed", &status);
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "网关自动启动失败");
                        }
                    }
                });
            }

            // Forward TelemetryHub real-time completions to the frontend UI
            let telemetry_hub = controller.telemetry();
            let rx = telemetry_hub.subscribe();
            let emit_handle = app_handle.clone();
            tauri::async_runtime::spawn(async move {
                run_telemetry_forwarder(
                    rx,
                    telemetry_hub,
                    |item| {
                        let _ = emit_handle.emit("router://request-completed", item);
                    },
                    |summary| {
                        let _ = emit_handle.emit("router://metrics-updated", summary);
                    },
                )
                .await;
            });

            // Build system tray menu
            let open_item = MenuItem::with_id(app, "open", "打开主窗口", true, None::<&str>)?;
            let toggle_item =
                MenuItem::with_id(app, "toggle_gateway", "启动 / 停止网关", true, None::<&str>)?;
            let mode_auto = MenuItem::with_id(
                app,
                "mode_auto",
                "模式：自动路由 (auto)",
                true,
                None::<&str>,
            )?;
            let mode_flash = MenuItem::with_id(
                app,
                "mode_flash",
                "模式：临时强制 Flash",
                true,
                None::<&str>,
            )?;
            let mode_flagship = MenuItem::with_id(
                app,
                "mode_flagship",
                "模式：临时强制旗舰",
                true,
                None::<&str>,
            )?;
            let quit_item = MenuItem::with_id(app, "quit", "退出程序", true, None::<&str>)?;

            let tray_menu = Menu::with_items(
                app,
                &[
                    &open_item,
                    &toggle_item,
                    &mode_auto,
                    &mode_flash,
                    &mode_flagship,
                    &quit_item,
                ],
            )?;

            let mut tray_builder = TrayIconBuilder::with_id("main-tray")
                .menu(&tray_menu)
                .tooltip("RosterCast — 本地大模型路由网关")
                .on_menu_event(|app, event| {
                    let id = event.id().as_ref();
                    match id {
                        "open" => show_main_window(app),
                        "toggle_gateway" => {
                            let h = app.clone();
                            tauri::async_runtime::spawn(async move {
                                let state = h.state::<DesktopState>();
                                let st = state.controller.status().await;
                                let next = if st.running {
                                    state.controller.stop().await
                                } else {
                                    state.controller.start(state.secrets.as_ref()).await
                                };
                                if let Ok(s) = next {
                                    let _ = h.emit("router://status-changed", &s);
                                }
                            });
                        }
                        "mode_auto" => {
                            let state = app.state::<DesktopState>();
                            let s = state
                                .controller
                                .set_mode_override(RuntimeModeOverride::Auto);
                            let _ = app.emit("router://status-changed", &s);
                        }
                        "mode_flash" => {
                            let state = app.state::<DesktopState>();
                            let s = state
                                .controller
                                .set_mode_override(RuntimeModeOverride::ForceFlash);
                            let _ = app.emit("router://status-changed", &s);
                        }
                        "mode_flagship" => {
                            let state = app.state::<DesktopState>();
                            let s = state
                                .controller
                                .set_mode_override(RuntimeModeOverride::ForceFlagship);
                            let _ = app.emit("router://status-changed", &s);
                        }
                        "quit" => {
                            let h = app.clone();
                            tauri::async_runtime::spawn(async move {
                                let state = h.state::<DesktopState>();
                                let _ = state.controller.stop().await;
                                state.mock_server.stop().await;
                                h.exit(0);
                            });
                        }
                        _ => {}
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                });

            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            tray_builder.build(app)?;

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let close_to_tray = window
                    .app_handle()
                    .state::<DesktopState>()
                    .settings
                    .read()
                    .map(|s| s.close_to_tray)
                    .unwrap_or(true);
                if close_to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                } else {
                    let h = window.app_handle().clone();
                    tauri::async_runtime::spawn(async move {
                        let state = h.state::<DesktopState>();
                        let _ = state.controller.stop().await;
                        state.mock_server.stop().await;
                        h.exit(0);
                    });
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_gateway_status,
            commands::start_gateway,
            commands::stop_gateway,
            commands::restart_gateway,
            commands::get_config,
            commands::validate_config,
            commands::save_config_draft,
            commands::save_and_reload_config,
            commands::set_secret,
            commands::delete_secret,
            commands::fetch_provider_models,
            commands::test_model_availability,
            commands::generate_route_group_draft,
            commands::list_secret_statuses,
            commands::generate_local_token,
            commands::set_runtime_mode_override,
            commands::set_runtime_auto_route_target,
            commands::preview_route_decision,
            commands::check_route_group_examples,
            commands::get_recent_requests,
            commands::get_metrics_summary,
            commands::get_savings_ledger,
            commands::reset_savings_ledger,
            commands::clear_recent_requests,
            commands::record_semantic_feedback,
            commands::list_semantic_feedback,
            commands::delete_semantic_feedback,
            commands::get_bandit_stats,
            commands::reset_bandit_state,
            commands::get_semantic_engine_status,
            commands::download_default_onnx_model,
            commands::load_local_onnx_model,
            commands::unload_onnx_model,
            commands::start_mock_demo_mode,
            commands::stop_mock_demo_mode,
            commands::get_mock_demo_status,
            commands::detect_local_clients,
            commands::generate_client_snippets,
            commands::load_client_access,
            commands::refresh_client_access,
            commands::connect_client,
            commands::disconnect_client,
            commands::get_app_settings,
            commands::save_app_settings,
            commands::open_config_dir,
            commands::export_diagnostic_report,
        ])
        .run(tauri::generate_context!())
        .expect("error while running RosterCast desktop application");
}

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use router_core::config::{ModelAlias, Protocol, Tier};
    use router_core::telemetry::{CostStatus, UsageStats};

    #[cfg(not(debug_assertions))]
    #[test]
    fn release_build_embeds_frontend_assets() {
        assert!(!tauri::is_dev(), "release desktop must use embedded assets");
        let context: tauri::Context<tauri::Wry> = tauri::generate_context!();
        assert!(context.assets().get(&"index.html".into()).is_some());
        let asset_paths: Vec<_> = context.assets().iter().map(|(path, _)| path).collect();
        assert!(asset_paths.iter().any(|path| path.ends_with(".js")));
        assert!(asset_paths.iter().any(|path| path.ends_with(".css")));
    }

    fn sample_item(id: &str) -> RequestTelemetry {
        RequestTelemetry {
            audit: Default::default(),
            request_id: id.to_string(),
            timestamp_ms: 1000,
            protocol: Protocol::Responses,
            route_group: None,
            matched_rule: None,
            requested_model: "auto".to_string(),
            alias: ModelAlias::Auto,
            target_tier: Some(Tier::Flash),
            actual_model: Some("flash-1".to_string()),
            provider: Some("p1".to_string()),
            reason_code: "narrow_task".to_string(),
            attempts: 1,
            ttft_ms: Some(10),
            duration_ms: 20,
            status: "completed".to_string(),
            error_code: None,
            usage: UsageStats {
                input_tokens: Some(100),
                output_tokens: Some(50),
                ..Default::default()
            },
            estimated_cost_usd: Some(0.0001),
            actual_cost_usd: Some(0.0001),
            baseline_flagship_cost_usd: Some(0.001),
            cost_status: CostStatus::Reconciled,
        }
    }

    #[tokio::test]
    async fn metrics_throttle_flushes_trailing_summary_after_burst() {
        let hub = Arc::new(TelemetryHub::new(64));
        let rx = hub.subscribe();

        let (req_tx, mut req_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let (met_tx, mut met_rx) = tokio::sync::mpsc::unbounded_channel::<u64>();

        let hub_clone = hub.clone();
        let forwarder = tokio::spawn(async move {
            run_telemetry_forwarder(
                rx,
                hub_clone,
                |item| {
                    let _ = req_tx.send(item.request_id.clone());
                },
                |summary| {
                    let _ = met_tx.send(summary.total_requests);
                },
            )
            .await;
        });

        for i in 0..5 {
            hub.record(sample_item(&format!("r-{i}")));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let mut totals = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            while let Ok(t) = met_rx.try_recv() {
                totals.push(t);
            }
            if totals.last().copied() == Some(5) {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("timed out waiting for trailing metrics flush; totals={totals:?}");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        forwarder.abort();

        let mut req_ids = Vec::new();
        while let Ok(id) = req_rx.try_recv() {
            req_ids.push(id);
        }
        assert_eq!(req_ids.len(), 5);
        assert_eq!(totals.last().copied(), Some(5));
    }
}
