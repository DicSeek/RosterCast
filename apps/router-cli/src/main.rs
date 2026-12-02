mod cli;
mod connect;
mod report;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use router_core::config::Config;
use router_core::controller::GatewayController;
use router_core::secrets::EnvSecretProvider;
use router_core::telemetry::init_tracing;

use crate::cli::{help_text, parse_args, version_text, CheckOptions, Command, ServeOptions};

fn resolve_data_dir(explicit: Option<PathBuf>, config_path: Option<&Path>) -> PathBuf {
    if let Some(dir) = explicit {
        return dir;
    }
    if let Ok(env_dir) = std::env::var("ROUTER_DATA_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.trim().is_empty() {
                return PathBuf::from(appdata).join("model-router");
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.trim().is_empty() {
                return PathBuf::from(xdg).join("model-router");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            if !home.trim().is_empty() {
                return PathBuf::from(home)
                    .join(".local")
                    .join("share")
                    .join("model-router");
            }
        }
    }
    if let Some(parent) = config_path.and_then(Path::parent) {
        if !parent.as_os_str().is_empty() {
            return parent.join(".model-router-data");
        }
    }
    PathBuf::from(".model-router-data")
}

fn load_config_with_overrides(
    path: &Path,
    listen_override: Option<&str>,
    allow_non_loopback_override: bool,
) -> Result<Config, String> {
    let mut cfg = Config::from_file(path).map_err(|e| e.to_string())?;
    if let Some(listen) = listen_override {
        cfg.server.listen = listen.to_string();
    }
    if allow_non_loopback_override {
        cfg.server.allow_non_loopback = true;
    }
    Ok(cfg)
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                tracing::info!("SIGINT received; draining active requests");
            }
            _ = async {
                match sigterm.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => {
                tracing::info!("SIGTERM received; draining active requests");
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("shutdown signal received; draining active requests");
    }
}

fn file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    Some((modified, meta.len()))
}

async fn reload_from_disk(
    controller: &GatewayController,
    config_path: &Path,
    listen_override: Option<&str>,
    allow_non_loopback_override: bool,
    trigger: &str,
) {
    let cfg = match load_config_with_overrides(
        config_path,
        listen_override,
        allow_non_loopback_override,
    ) {
        Ok(c) => c,
        Err(err) => {
            tracing::warn!(trigger, error = %err, "config reload skipped: failed to read/parse config");
            return;
        }
    };
    match cfg.validate_structure() {
        Ok(warnings) => {
            for w in warnings {
                tracing::warn!(trigger, warning = %w, "reloaded config warning");
            }
        }
        Err(err) => {
            tracing::warn!(trigger, error = %err, "config reload rejected: validation failed; keeping active config");
            return;
        }
    }
    match controller.reload_config(cfg, &EnvSecretProvider).await {
        Ok(status) => {
            tracing::info!(
                trigger,
                listen = ?status.listen_addr,
                responses_enabled = status.responses_enabled,
                messages_enabled = status.messages_enabled,
                "config hot-reloaded"
            );
        }
        Err(err) => {
            tracing::warn!(trigger, error = %err, "config hot-reload failed; keeping active config");
        }
    }
}

async fn run_serve(opts: ServeOptions) -> ExitCode {
    init_tracing();

    let cfg = match load_config_with_overrides(
        &opts.config,
        opts.listen.as_deref(),
        opts.allow_non_loopback,
    ) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("startup failed: {err}");
            return ExitCode::from(1);
        }
    };
    let warnings = match cfg.validate_structure() {
        Ok(w) => w,
        Err(err) => {
            eprintln!("startup failed: {err}");
            return ExitCode::from(1);
        }
    };
    for w in &warnings {
        tracing::warn!(warning = %w, "configuration warning");
    }

    let initial_onnx_cfg = cfg.routing.semantic_routing.onnx.clone();
    let controller = Arc::new(GatewayController::new(cfg));

    if !opts.no_persist {
        let data_dir = resolve_data_dir(opts.data_dir.clone(), Some(&opts.config));
        if let Err(err) = std::fs::create_dir_all(&data_dir) {
            tracing::warn!(
                data_dir = %data_dir.display(),
                error = %err,
                "failed to create data directory; continuing with in-memory state"
            );
        } else {
            let telemetry = controller.telemetry();
            if let Err(err) = telemetry
                .semantic()
                .attach_storage(data_dir.join("semantic_memory.json"))
            {
                tracing::warn!(error = %err, "failed to attach semantic_memory.json");
            }
            if let Err(err) = telemetry
                .bandit()
                .attach_storage(data_dir.join("bandit_state.json"))
            {
                tracing::warn!(error = %err, "failed to attach bandit_state.json");
            }
            if let Err(err) = telemetry
                .bandit()
                .attach_shadow_log(data_dir.join("bandit_shadow.jsonl"))
            {
                tracing::warn!(error = %err, "failed to attach bandit_shadow.jsonl");
            }
            if let Err(err) = telemetry
                .ledger()
                .attach_storage(data_dir.join("savings_ledger.json"))
            {
                tracing::warn!(error = %err, "failed to attach savings_ledger.json");
            }
            tracing::info!(data_dir = %data_dir.display(), "persistent router state attached");
        }
    }

    if let Some(onnx_cfg) = initial_onnx_cfg {
        let semantic = controller.telemetry().semantic().clone();
        std::thread::spawn(move || {
            if let Err(err) = semantic.load_onnx_from_config(&onnx_cfg) {
                tracing::warn!(
                    error = %err,
                    "failed to load configured ONNX embedder; falling back to built-in hash embedder"
                );
            } else {
                tracing::info!("loaded local ONNX sentence embedder");
            }
        });
    }

    let status = match controller.start(&EnvSecretProvider).await {
        Ok(s) => s,
        Err(err) => {
            eprintln!("startup failed: {err}");
            return ExitCode::from(1);
        }
    };

    tracing::info!(
        listen = ?status.listen_addr,
        responses_enabled = status.responses_enabled,
        messages_enabled = status.messages_enabled,
        watch = opts.watch,
        "model-router-cli listening"
    );

    // Optional Unix SIGHUP hot-reload listener.
    #[cfg(unix)]
    let sighup_handle = {
        let ctrl = controller.clone();
        let cfg_path = opts.config.clone();
        let listen = opts.listen.clone();
        let allow_non_loopback = opts.allow_non_loopback;
        tokio::spawn(async move {
            use tokio::signal::unix::{signal, SignalKind};
            if let Ok(mut sighup) = signal(SignalKind::hangup()) {
                while sighup.recv().await.is_some() {
                    reload_from_disk(
                        &ctrl,
                        &cfg_path,
                        listen.as_deref(),
                        allow_non_loopback,
                        "SIGHUP",
                    )
                    .await;
                }
            }
        })
    };

    // Optional cross-platform config file polling watcher (`--watch` / `ROUTER_WATCH=true`).
    let watch_handle = if opts.watch {
        let ctrl = controller.clone();
        let cfg_path = opts.config.clone();
        let listen = opts.listen.clone();
        let allow_non_loopback = opts.allow_non_loopback;
        Some(tokio::spawn(async move {
            let mut last_stamp = file_stamp(&cfg_path);
            let mut last_bytes = std::fs::read(&cfg_path).ok();
            let mut interval = tokio::time::interval(Duration::from_secs(2));
            interval.tick().await;
            loop {
                interval.tick().await;
                let stamp = file_stamp(&cfg_path);
                if stamp != last_stamp {
                    last_stamp = stamp;
                    let bytes = std::fs::read(&cfg_path).ok();
                    if bytes.is_some() && bytes != last_bytes {
                        last_bytes = bytes;
                        reload_from_disk(
                            &ctrl,
                            &cfg_path,
                            listen.as_deref(),
                            allow_non_loopback,
                            "watch",
                        )
                        .await;
                    }
                }
            }
        }))
    } else {
        None
    };

    wait_for_shutdown_signal().await;

    #[cfg(unix)]
    sighup_handle.abort();
    if let Some(h) = watch_handle {
        h.abort();
    }

    match controller.stop().await {
        Ok(_) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error during shutdown: {err}");
            ExitCode::from(1)
        }
    }
}

fn run_check(opts: CheckOptions) -> ExitCode {
    let cfg = match load_config_with_overrides(
        &opts.config,
        opts.listen.as_deref(),
        opts.allow_non_loopback,
    ) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("check failed: {err}");
            return ExitCode::from(1);
        }
    };
    let warnings = match cfg.validate_structure() {
        Ok(w) => w,
        Err(err) => {
            eprintln!("check failed: {err}");
            return ExitCode::from(1);
        }
    };
    if let Err(err) = cfg.resolve_secrets() {
        eprintln!("check failed: {err}");
        return ExitCode::from(1);
    }
    for w in &warnings {
        eprintln!("warning: {w}");
    }
    println!("OK: configuration and required environment variables are valid.");
    ExitCode::SUCCESS
}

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
        Command::Check(opts) => run_check(opts),
        Command::Serve(opts) => run_serve(opts).await,
        Command::Connect(opts) => match Config::from_file(&opts.config) {
            Ok(cfg) => {
                print!("{}", connect::render_connect_guide(&cfg, &opts));
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("connect failed: {err}");
                ExitCode::from(1)
            }
        },
        Command::Stats(opts) => {
            let data_dir = resolve_data_dir(opts.data_dir, None);
            match report::load_stats_payload(&data_dir, opts.days, opts.tz_offset_minutes) {
                Ok((ledger, bandit)) => {
                    if opts.json {
                        let payload = serde_json::json!({
                            "data_dir": data_dir.display().to_string(),
                            "savings_ledger": ledger,
                            "bandit": bandit,
                        });
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".into())
                        );
                    } else {
                        print!("{}", report::format_stats_text(&data_dir, &ledger, &bandit));
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("stats failed: {err}");
                    ExitCode::from(1)
                }
            }
        }
        Command::ShadowReport(opts) => {
            let log_path = match opts.log_path {
                Some(p) => p,
                None => resolve_data_dir(opts.data_dir, None).join("bandit_shadow.jsonl"),
            };
            match report::load_shadow_report(&log_path) {
                Ok(rep) => {
                    if opts.json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&rep).unwrap_or_else(|_| "{}".into())
                        );
                    } else {
                        print!("{}", report::format_shadow_report_text(&log_path, &rep));
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("shadow-report failed: {err}");
                    ExitCode::from(1)
                }
            }
        }
    }
}
