pub mod affinity;
pub mod api;
pub mod config;
pub mod controller;
pub mod routing;
pub mod secrets;
pub mod telemetry;
pub mod upstream;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::api::{build_router, AppState};
use crate::config::{Config, ResolvedSecrets};

pub fn run_check(config_path: &Path) -> Result<Vec<String>, String> {
    let (cfg, _secrets, warnings) =
        Config::load_and_check(config_path).map_err(|e| e.to_string())?;
    let aliases: Vec<&str> = cfg
        .available_aliases()
        .into_iter()
        .map(|a| a.as_str())
        .collect();
    tracing::debug!(
        listen = %cfg.server.listen,
        aliases = ?aliases,
        "configuration check succeeded"
    );
    Ok(warnings)
}

pub type SpawnedGateway = (
    SocketAddr,
    watch::Sender<bool>,
    tokio::task::JoinHandle<Result<(), String>>,
);

/// Starts the gateway on an already-bound `TcpListener` for tests and returns
/// `(bound_addr, shutdown_sender, join_handle)`.
pub fn spawn_gateway(
    config: Config,
    secrets: ResolvedSecrets,
    listener: TcpListener,
) -> Result<SpawnedGateway, String> {
    let addr = listener
        .local_addr()
        .map_err(|e| format!("failed to inspect listener address: {e}"))?;
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let state = Arc::new(AppState::new(config, secrets, shutdown_rx.clone())?);
    let app = build_router(state);

    let handle = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                while !*shutdown_rx.borrow() {
                    if shutdown_rx.changed().await.is_err() {
                        break;
                    }
                }
            })
            .await
            .map_err(|e| format!("gateway server error: {e}"))
    });

    Ok((addr, shutdown_tx, handle))
}
