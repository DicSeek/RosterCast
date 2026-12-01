use tauri::{AppHandle, State};

use router_core::controller::GatewayStatus;
use router_core::routing::{PreviewRouteInput, PreviewRouteResult, RuntimeModeOverride};
use router_core::telemetry::{MetricsSummary, RequestTelemetry};

use crate::mock_server::{build_mock_config, build_mock_secrets, MockDemoStatus};
use crate::storage::load_or_init_config_outcome;

use super::{emit_status, DesktopState};

#[tauri::command]
pub async fn get_gateway_status(state: State<'_, DesktopState>) -> Result<GatewayStatus, String> {
    Ok(state.controller.status().await)
}

#[tauri::command]
pub async fn start_gateway(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<GatewayStatus, String> {
    let status = state.controller.start(state.secrets.as_ref()).await?;
    emit_status(&app, &status);
    Ok(status)
}

#[tauri::command]
pub async fn stop_gateway(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<GatewayStatus, String> {
    let status = state.controller.stop().await?;
    emit_status(&app, &status);
    Ok(status)
}

#[tauri::command]
pub async fn restart_gateway(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<GatewayStatus, String> {
    let status = state.controller.restart(state.secrets.as_ref()).await?;
    emit_status(&app, &status);
    Ok(status)
}

#[tauri::command]
pub async fn set_runtime_mode_override(
    app: AppHandle,
    state: State<'_, DesktopState>,
    mode: RuntimeModeOverride,
) -> Result<GatewayStatus, String> {
    let status = state.controller.set_mode_override(mode);
    emit_status(&app, &status);
    Ok(status)
}

#[tauri::command]
pub async fn set_runtime_auto_route_target(
    app: AppHandle,
    state: State<'_, DesktopState>,
    target: String,
) -> Result<GatewayStatus, String> {
    let status = state.controller.set_auto_route_target(target)?;
    emit_status(&app, &status);
    Ok(status)
}

#[tauri::command]
pub async fn preview_route_decision(
    state: State<'_, DesktopState>,
    input: PreviewRouteInput,
    candidate_config: Option<router_core::config::Config>,
) -> Result<PreviewRouteResult, String> {
    match candidate_config {
        Some(config) => {
            config
                .validate_structure()
                .map_err(|error| error.to_string())?;
            Ok(state.controller.preview_route_with_config(&config, &input))
        }
        None => Ok(state.controller.preview_route(&input)),
    }
}

// All four commands return inert values. No persist/reload/start/affinity writes.
#[tauri::command]
pub fn build_hybrid_migration_draft(
    state: State<'_, DesktopState>,
    legacy_group: router_core::config::RouteGroup,
    candidate_config: Option<router_core::config::Config>,
) -> router_core::routing::drafts::MigrationDraftOutcome {
    let config = candidate_config.unwrap_or_else(|| state.controller.config_snapshot());
    router_core::routing::drafts::build_hybrid_migration_draft(&config, &legacy_group)
}

fn validate_preview_group(
    config: &router_core::config::Config,
    group: &router_core::config::RouteGroup,
) -> Result<(), String> {
    let mut config = config.clone();
    config.route_groups.retain(|g| g.id != group.id);
    config.route_groups.push(group.clone());
    config
        .validate_structure()
        .map(|_| ())
        .map_err(|_| "组草案未通过结构校验（不回显规则/样例正文）".into())
}

#[tauri::command]
pub fn replay_route_group_comparison(
    state: State<'_, DesktopState>,
    legacy_group: router_core::config::RouteGroup,
    candidate_group: router_core::config::RouteGroup,
    cases: Vec<PreviewRouteInput>,
    candidate_config: Option<router_core::config::Config>,
) -> Result<Vec<router_core::routing::drafts::ReplayComparisonItem>, String> {
    let config = candidate_config.unwrap_or_else(|| state.controller.config_snapshot());
    validate_preview_group(&config, &legacy_group)?;
    validate_preview_group(&config, &candidate_group)?;
    Ok(state
        .controller
        .replay_route_groups(&config, &legacy_group, &candidate_group, &cases))
}

#[tauri::command]
pub fn rollback_route_group_to_legacy(
    group: router_core::config::RouteGroup,
) -> Result<router_core::config::RouteGroup, String> {
    router_core::routing::drafts::rollback_group_to_legacy(&group)
}

#[tauri::command]
pub fn check_route_group_examples(
    state: State<'_, DesktopState>,
    group: router_core::config::RouteGroup,
    candidate_config: Option<router_core::config::Config>,
) -> Result<Vec<router_core::routing::drafts::RouteExampleCheck>, String> {
    let config = candidate_config.unwrap_or_else(|| state.controller.config_snapshot());
    validate_preview_group(&config, &group)?;
    Ok(state.controller.check_route_group_examples(&config, &group))
}

#[tauri::command]
pub async fn get_recent_requests(
    state: State<'_, DesktopState>,
    limit: Option<usize>,
) -> Result<Vec<RequestTelemetry>, String> {
    const DEFAULT_RECENT_LIMIT: usize = 100;
    const MAX_RECENT_LIMIT: usize = 500;
    let limit = limit
        .unwrap_or(DEFAULT_RECENT_LIMIT)
        .clamp(1, MAX_RECENT_LIMIT);
    Ok(state.controller.telemetry().recent_limited(limit))
}

#[tauri::command]
pub async fn get_metrics_summary(state: State<'_, DesktopState>) -> Result<MetricsSummary, String> {
    Ok(state.controller.telemetry().summary())
}

#[tauri::command]
pub async fn clear_recent_requests(state: State<'_, DesktopState>) -> Result<(), String> {
    state.controller.telemetry().clear_recent();
    Ok(())
}

#[tauri::command]
pub async fn start_mock_demo_mode(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<(GatewayStatus, MockDemoStatus), String> {
    let current_cfg = state.controller.config_snapshot();
    let listen = current_cfg.server.listen.clone();
    let mock_addr = state.mock_server.ensure_started().await?;
    let mock_cfg = build_mock_config(listen, mock_addr);

    state.secrets.set_mock_overrides(Some(build_mock_secrets()));
    let _ = state.controller.stop().await;
    state
        .controller
        .reload_config(mock_cfg, state.secrets.as_ref())
        .await?;
    let gw_status = state.controller.start(state.secrets.as_ref()).await?;
    let mock_status = state.mock_server.status().await;
    emit_status(&app, &gw_status);
    Ok((gw_status, mock_status))
}

#[tauri::command]
pub async fn stop_mock_demo_mode(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<(GatewayStatus, MockDemoStatus), String> {
    state.secrets.set_mock_overrides(None);
    state.mock_server.stop().await;
    let _ = state.controller.stop().await;

    let outcome = load_or_init_config_outcome();
    *state.config_load_warning.write().expect("warning lock") = outcome.warning.clone();
    *state.config_corrupt_backup.write().expect("corrupt lock") = outcome.corrupt_backup;
    let gw_status = state.controller.reset_stopped_config(outcome.config).await;
    let mock_status = state.mock_server.status().await;
    emit_status(&app, &gw_status);
    Ok((gw_status, mock_status))
}

#[tauri::command]
pub async fn get_mock_demo_status(
    state: State<'_, DesktopState>,
) -> Result<MockDemoStatus, String> {
    Ok(state.mock_server.status().await)
}
