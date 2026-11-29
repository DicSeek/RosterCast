mod cli;

use std::process::ExitCode;

use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::cli::{help_text, parse_args, version_text, Command};
use router_core::api::{build_router, AppState};
use router_core::config::Config;
use router_core::telemetry::init_tracing;

#[tokio::main]
async fn main() -> ExitCode {
    let cmd = match parse_args(std::env::args()) {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };

    match cmd {
        Command::Help => {
            print!("{}", help_text());
            ExitCode::SUCCESS
        }
        Command::Version => {
            println!("{}", version_text());
            ExitCode::SUCCESS
        }
        Command::Check { config } => match router_core::run_check(&config) {
            Ok(warnings) => {
                for w in &warnings {
                    eprintln!("warning: {w}");
                }
                println!("OK: configuration and required environment variables are valid.");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("check failed: {err}");
                ExitCode::from(1)
            }
        },
        Command::Serve { config } => {
            init_tracing();
            let (cfg, secrets, warnings) = match Config::load_and_check(&config) {
                Ok(v) => v,
                Err(err) => {
                    eprintln!("startup failed: {err}");
                    return ExitCode::from(1);
                }
            };
            for w in &warnings {
                tracing::warn!(warning = %w, "configuration warning");
            }

            let listener = match TcpListener::bind(&cfg.server.listen).await {
                Ok(l) => l,
                Err(err) => {
                    eprintln!("failed to bind {}: {err}", cfg.server.listen);
                    return ExitCode::from(1);
                }
            };

            let listen_addr = cfg.server.listen.clone();
            let grace = std::time::Duration::from_millis(cfg.server.shutdown_grace_ms);
            let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
            let state = match AppState::new(cfg, secrets, shutdown_rx.clone()) {
                Ok(s) => std::sync::Arc::new(s),
                Err(err) => {
                    eprintln!("startup failed: {err}");
                    return ExitCode::from(1);
                }
            };

            tracing::info!(
                listen = %listen_addr,
                responses_enabled = state.config.server.responses,
                messages_enabled = state.config.server.messages,
                "model-router-cli listening"
            );

            let app = build_router(state);
            let (signal_done_tx, signal_done_rx) = tokio::sync::oneshot::channel::<()>();

            tokio::spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                tracing::info!("shutdown signal received; draining active requests");
                let _ = shutdown_tx.send(true);
                let _ = signal_done_tx.send(());
            });

            let mut server_task = tokio::spawn(async move {
                axum::serve(listener, app)
                    .with_graceful_shutdown(async move {
                        while !*shutdown_rx.borrow() {
                            if shutdown_rx.changed().await.is_err() {
                                break;
                            }
                        }
                    })
                    .await
            });

            tokio::select! {
                res = &mut server_task => {
                    match res {
                        Ok(Ok(())) => ExitCode::SUCCESS,
                        Ok(Err(e)) => {
                            eprintln!("server error: {e}");
                            ExitCode::from(1)
                        }
                        Err(e) => {
                            eprintln!("server task panicked: {e}");
                            ExitCode::from(1)
                        }
                    }
                }
                _ = signal_done_rx => {
                    match tokio::time::timeout(grace, server_task).await {
                        Ok(Ok(Ok(()))) => ExitCode::SUCCESS,
                        Ok(Ok(Err(e))) => {
                            eprintln!("server error during shutdown: {e}");
                            ExitCode::from(1)
                        }
                        Ok(Err(e)) => {
                            eprintln!("server task panicked during shutdown: {e}");
                            ExitCode::from(1)
                        }
                        Err(_) => {
                            tracing::warn!(grace_ms = grace.as_millis() as u64, "bounded shutdown timeout reached; forcing exit");
                            ExitCode::SUCCESS
                        }
                    }
                }
            }
        }
    }
}
