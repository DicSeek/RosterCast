use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter};

use router_core::config::Config;
use router_core::controller::{GatewayController, GatewayStatus};

use crate::keyring_store::DesktopSecretProvider;
use crate::mock_server::MockServerManager;
use crate::storage::AppSettings;

mod ai;
mod availability;
mod clients;
mod config;
mod diagnostics;
mod gateway;
mod secrets;

pub use ai::*;
pub use availability::*;
pub use clients::*;
pub use config::*;
pub use diagnostics::*;
pub use gateway::*;
pub use secrets::*;

pub struct DesktopState {
    pub controller: Arc<GatewayController>,
    pub secrets: Arc<DesktopSecretProvider>,
    pub mock_server: Arc<MockServerManager>,
    pub settings: RwLock<AppSettings>,
    pub config_load_warning: RwLock<Option<String>>,
    /// 启动时配置文件解析失败的备份路径。为真时禁止用默认配置覆盖原文件。
    pub config_corrupt_backup: RwLock<Option<PathBuf>>,
    /// 客户端探测结果缓存：「客户端接入」页每次进入都会调用，探测本身要跑
    /// 8 个 CLI 子进程 + 2 次 PowerShell（P1-10）。配置/地址/令牌指纹任一变化
    /// 都会让缓存失效，另有 TTL 兜底。
    pub client_detection_cache: RwLock<Option<ClientDetectionCache>>,
}

/// TTL for the cached client detection snapshot.
pub const CLIENT_DETECTION_TTL: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct ClientDetectionCache {
    pub at: Instant,
    pub key: ClientDetectionCacheKey,
    pub detections: Vec<ClientDetectionItem>,
}

/// Everything the detection rows depend on; comparing it is cheap now that
/// `Config` is `PartialEq`.
#[derive(Clone, PartialEq)]
pub struct ClientDetectionCacheKey {
    pub cfg: Config,
    pub addr: String,
    pub token_fingerprint: Option<String>,
}

fn emit_status(app: &AppHandle, status: &GatewayStatus) {
    let _ = app.emit("router://status-changed", status);
}
