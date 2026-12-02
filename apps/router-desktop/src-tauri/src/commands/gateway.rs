use tauri::{AppHandle, State};

use router_core::controller::GatewayStatus;
use router_core::routing::{PreviewRouteInput, PreviewRouteResult, RuntimeModeOverride};
use router_core::telemetry::{MetricsSummary, RequestTelemetry, SavingsLedgerSnapshot};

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

// Returns inert regression check values. No persist/reload/start/affinity writes.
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
pub async fn get_savings_ledger(
    state: State<'_, DesktopState>,
    days: Option<usize>,
    utc_offset_minutes: Option<i32>,
) -> Result<SavingsLedgerSnapshot, String> {
    Ok(state
        .controller
        .telemetry()
        .ledger()
        .snapshot(days.unwrap_or(7), utc_offset_minutes.unwrap_or(0)))
}

#[tauri::command]
pub async fn reset_savings_ledger(
    state: State<'_, DesktopState>,
    days: Option<usize>,
    utc_offset_minutes: Option<i32>,
) -> Result<SavingsLedgerSnapshot, String> {
    let telemetry = state.controller.telemetry();
    let ledger = telemetry.ledger();
    ledger.reset()?;
    Ok(ledger.snapshot(days.unwrap_or(7), utc_offset_minutes.unwrap_or(0)))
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
    // 离线演示模式的模拟流量不计入持久化 7 天真实账本，避免污染真实省钱数据。
    state
        .controller
        .telemetry()
        .ledger()
        .set_recording_enabled(false);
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
    state
        .controller
        .telemetry()
        .ledger()
        .set_recording_enabled(true);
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

#[tauri::command]
pub async fn record_semantic_feedback(
    state: State<'_, DesktopState>,
    route_group: String,
    prompt_text: String,
    target: router_core::config::RouteMember,
) -> Result<router_core::routing::semantic::SemanticMemorySummary, String> {
    state
        .controller
        .telemetry()
        .semantic()
        .record_feedback(&route_group, &prompt_text, target)
}

#[tauri::command]
pub async fn list_semantic_feedback(
    state: State<'_, DesktopState>,
) -> Result<Vec<router_core::routing::semantic::SemanticMemorySummary>, String> {
    Ok(state.controller.telemetry().semantic().list_entries())
}

#[tauri::command]
pub async fn delete_semantic_feedback(
    state: State<'_, DesktopState>,
    id: String,
) -> Result<bool, String> {
    state.controller.telemetry().semantic().delete_entry(&id)
}

#[tauri::command]
pub async fn get_bandit_stats(
    state: State<'_, DesktopState>,
) -> Result<router_core::routing::bandit::BanditStatsSnapshot, String> {
    Ok(state.controller.telemetry().bandit().stats())
}

#[tauri::command]
pub async fn reset_bandit_state(
    state: State<'_, DesktopState>,
) -> Result<router_core::routing::bandit::BanditStatsSnapshot, String> {
    state.controller.telemetry().bandit().reset()?;
    Ok(state.controller.telemetry().bandit().stats())
}

pub(crate) fn default_onnx_model_dir() -> std::path::PathBuf {
    crate::storage::app_data_dir()
        .join("models")
        .join("multilingual-e5-small")
}

#[tauri::command]
pub async fn get_semantic_engine_status(
    state: State<'_, DesktopState>,
) -> Result<router_core::routing::semantic::SemanticEngineStatus, String> {
    Ok(state.controller.telemetry().semantic().status())
}

async fn download_file_atomic(
    client: &reqwest::Client,
    url: &str,
    dest: &std::path::Path,
) -> Result<(), String> {
    use std::io::Write;
    use tokio_stream::StreamExt;

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建模型目录失败: {e}"))?;
    }
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("下载请求失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("模型下载返回状态码 {}", resp.status()));
    }
    let tmp = dest.with_extension("download.tmp");
    let mut file = std::fs::File::create(&tmp).map_err(|e| format!("创建临时模型文件失败: {e}"))?;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("读取下载流失败: {e}"))?;
        file.write_all(&bytes)
            .map_err(|e| format!("写入模型文件失败: {e}"))?;
    }
    file.flush().map_err(|e| format!("刷新模型文件失败: {e}"))?;
    drop(file);
    std::fs::rename(&tmp, dest).or_else(|_| {
        let _ = std::fs::remove_file(dest);
        std::fs::rename(&tmp, dest).map_err(|e| format!("落盘模型文件失败: {e}"))
    })
}

#[tauri::command]
pub async fn download_default_onnx_model(
    state: State<'_, DesktopState>,
    use_mirror: bool,
) -> Result<router_core::routing::semantic::SemanticEngineStatus, String> {
    let base = if use_mirror {
        "https://hf-mirror.com/Xenova/multilingual-e5-small/resolve/main"
    } else {
        "https://huggingface.co/Xenova/multilingual-e5-small/resolve/main"
    };
    let dir = default_onnx_model_dir();
    let model_path = dir.join("model.onnx");
    let tokenizer_path = dir.join("tokenizer.json");

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(600))
        .build()
        .map_err(|e| format!("初始化下载客户端失败: {e}"))?;

    if !tokenizer_path.exists() {
        download_file_atomic(&client, &format!("{base}/tokenizer.json"), &tokenizer_path).await?;
    }
    if !model_path.exists() {
        download_file_atomic(
            &client,
            &format!("{base}/onnx/model_quantized.onnx"),
            &model_path,
        )
        .await?;
    }

    let cfg = router_core::routing::semantic::OnnxEmbedderConfig {
        model_path: model_path.to_string_lossy().to_string(),
        tokenizer_path: Some(tokenizer_path.to_string_lossy().to_string()),
        dim: router_core::routing::semantic::DEFAULT_EMBEDDING_DIM,
        max_seq_len: 256,
    };
    let semantic = state.controller.telemetry().semantic().clone();
    tokio::task::spawn_blocking(move || semantic.load_onnx_from_config(&cfg))
        .await
        .map_err(|e| format!("加载 ONNX 模型任务异常: {e}"))?
}

#[tauri::command]
pub async fn load_local_onnx_model(
    state: State<'_, DesktopState>,
    model_path: String,
    tokenizer_path: Option<String>,
) -> Result<router_core::routing::semantic::SemanticEngineStatus, String> {
    let trimmed = model_path.trim().to_string();
    if trimmed.is_empty() {
        return Err("请填写本地 .onnx 模型文件路径".into());
    }
    let cfg = router_core::routing::semantic::OnnxEmbedderConfig {
        model_path: trimmed,
        tokenizer_path: tokenizer_path
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        dim: router_core::routing::semantic::DEFAULT_EMBEDDING_DIM,
        max_seq_len: 256,
    };
    let semantic = state.controller.telemetry().semantic().clone();
    tokio::task::spawn_blocking(move || semantic.load_onnx_from_config(&cfg))
        .await
        .map_err(|e| format!("加载 ONNX 模型任务异常: {e}"))?
}

#[tauri::command]
pub async fn unload_onnx_model(
    state: State<'_, DesktopState>,
) -> Result<router_core::routing::semantic::SemanticEngineStatus, String> {
    state
        .controller
        .telemetry()
        .semantic()
        .switch_to_hash_fallback()
}
