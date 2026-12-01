use std::net::SocketAddr;
use std::sync::{Arc, RwLock as StdRwLock};
use std::time::{Duration, Instant};

use axum::{extract::Request, Router};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::{watch, Mutex, Semaphore};
use tokio::task::JoinHandle;
use tower::ServiceExt;

use crate::affinity::{AffinityStore, AffinityTarget};
use crate::api::{build_router, AppState};
use crate::config::{Config, ResolvedSecrets};
use crate::routing::selector::preview_route_decision;
use crate::routing::{PreviewRouteInput, PreviewRouteResult, RuntimeModeOverride};
use crate::secrets::SecretProvider;
use crate::telemetry::TelemetryHub;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatewayStatus {
    pub running: bool,
    pub listen_addr: Option<String>,
    pub configured_listen: String,
    pub responses_enabled: bool,
    pub messages_enabled: bool,
    pub mode_override: RuntimeModeOverride,
    pub auto_route_target: String,
    pub uptime_secs: Option<u64>,
    pub last_error: Option<String>,
}

struct RunningServer {
    addr: SocketAddr,
    started_at: Instant,
    shutdown_tx: watch::Sender<bool>,
    join_handle: JoinHandle<Result<(), String>>,
    router: Arc<StdRwLock<Router>>,
    concurrency: Arc<Semaphore>,
}

struct LifecycleState {
    running: Option<RunningServer>,
    last_secrets: Option<ResolvedSecrets>,
    last_error: Option<String>,
}

/// Manages the embedded gateway and its live routing mode for desktop and other hosts.
pub struct GatewayController {
    config: StdRwLock<Config>,
    telemetry: Arc<TelemetryHub>,
    affinity: StdRwLock<Arc<AffinityStore>>,
    mode_override: Arc<StdRwLock<RuntimeModeOverride>>,
    auto_route_target: Arc<StdRwLock<String>>,
    lifecycle: Mutex<LifecycleState>,
    status_snapshot: StdRwLock<GatewayStatus>,
}

impl GatewayController {
    pub fn new(config: Config) -> Self {
        let affinity = Arc::new(AffinityStore::new(
            Duration::from_secs(config.routing.affinity_ttl_secs.max(1)),
            config.routing.affinity_capacity.max(1),
        ));
        let lifecycle = LifecycleState {
            running: None,
            last_secrets: None,
            last_error: None,
        };
        let snapshot = build_status(&config, &lifecycle, RuntimeModeOverride::Auto);
        Self {
            config: StdRwLock::new(config),
            telemetry: Arc::new(TelemetryHub::default()),
            affinity: StdRwLock::new(affinity),
            mode_override: Arc::new(StdRwLock::new(RuntimeModeOverride::Auto)),
            auto_route_target: Arc::new(StdRwLock::new("auto".into())),
            lifecycle: Mutex::new(lifecycle),
            status_snapshot: StdRwLock::new(snapshot),
        }
    }

    pub fn telemetry(&self) -> Arc<TelemetryHub> {
        self.telemetry.clone()
    }

    pub fn config_snapshot(&self) -> Config {
        self.config.read().expect("config lock poisoned").clone()
    }

    pub fn mode_override(&self) -> RuntimeModeOverride {
        *self.mode_override.read().expect("mode lock poisoned")
    }

    pub fn set_mode_override(&self, mode: RuntimeModeOverride) -> GatewayStatus {
        *self.mode_override.write().expect("mode lock poisoned") = mode;
        let mut snap = self.status_snapshot.write().expect("status lock poisoned");
        snap.mode_override = mode;
        snap.clone()
    }

    /// Only in-memory gateway control. Holding the config read lock prevents a
    /// concurrent reload from publishing between validation and selection.
    pub fn set_auto_route_target(&self, target: String) -> Result<GatewayStatus, String> {
        let cfg = self.config.read().expect("config lock poisoned");
        if target != "auto"
            && !cfg
                .route_group_for_model(&target)
                .is_some_and(|g| g.enabled)
        {
            return Err("全局 auto 目标必须为 auto 或当前已启用的 route/<id>".into());
        }
        *self
            .auto_route_target
            .write()
            .expect("auto target lock poisoned") = target.clone();
        let mut snap = self.status_snapshot.write().expect("status lock poisoned");
        snap.auto_route_target = target;
        Ok(snap.clone())
    }

    pub fn status_sync(&self) -> GatewayStatus {
        self.status_snapshot
            .read()
            .expect("status lock poisoned")
            .clone()
    }

    pub async fn status(&self) -> GatewayStatus {
        let mut guard = self.lifecycle.lock().await;
        if guard
            .running
            .as_ref()
            .is_some_and(|srv| srv.join_handle.is_finished())
        {
            let finished = guard.running.take().expect("finished server is present");
            match finished.join_handle.await {
                Ok(Err(err)) => guard.last_error = Some(err),
                Ok(Ok(())) => {}
                Err(err) => {
                    guard.last_error =
                        Some(format!("gateway server task aborted or panicked: {err}"))
                }
            }
        }
        self.sync_snapshot(&self.config_snapshot(), &guard)
    }

    pub fn preview_route(&self, input: &PreviewRouteInput) -> PreviewRouteResult {
        self.preview_route_with_config(&self.config_snapshot(), input)
    }

    /// Local-only comparison; reads the binding store but never mutates runtime state.
    pub fn replay_route_groups(
        &self,
        config: &Config,
        legacy: &crate::config::RouteGroup,
        candidate: &crate::config::RouteGroup,
        cases: &[PreviewRouteInput],
    ) -> Vec<crate::routing::drafts::ReplayComparisonItem> {
        let affinity = self
            .affinity
            .read()
            .expect("affinity lock poisoned")
            .clone();
        crate::routing::drafts::replay_route_group_comparison(
            config, &affinity, legacy, candidate, cases,
        )
    }

    pub fn check_route_group_examples(
        &self,
        config: &Config,
        group: &crate::config::RouteGroup,
    ) -> Vec<crate::routing::drafts::RouteExampleCheck> {
        let affinity = self
            .affinity
            .read()
            .expect("affinity lock poisoned")
            .clone();
        crate::routing::drafts::check_route_group_examples(config, &affinity, group)
    }

    /// Preview a structurally validated draft without writing or activating it.
    pub fn preview_route_with_config(
        &self,
        cfg: &Config,
        input: &PreviewRouteInput,
    ) -> PreviewRouteResult {
        let affinity = self
            .affinity
            .read()
            .expect("affinity lock poisoned")
            .clone();
        let mut input = input.clone();
        if input.requested_model.trim().is_empty() || input.requested_model.trim() == "auto" {
            let target = self
                .auto_route_target
                .read()
                .expect("auto target lock poisoned")
                .clone();
            if target != "auto"
                && !cfg
                    .route_group_for_model(&target)
                    .is_some_and(|g| g.enabled)
            {
                return PreviewRouteResult {
                    ok: false,
                    resolved_alias: None,
                    target_tier: None,
                    selected_model: None,
                    selected_provider: None,
                    reason_code: "no_qualified_candidate".into(),
                    estimated_cost_usd: None,
                    error_message: Some(format!(
                        "全局 auto 目标 '{target}' 已删除或禁用，请重新选择路由目标"
                    )),
                    route_group: target.strip_prefix("route/").map(str::to_string),
                    matched_rule: None,
                    classifier_notice: None,
                    ..Default::default()
                };
            }
            input.requested_model = target;
        }
        preview_route_decision(cfg, &affinity, self.mode_override(), &input)
    }

    pub async fn start(
        &self,
        secrets_provider: &dyn SecretProvider,
    ) -> Result<GatewayStatus, String> {
        let mut guard = self.lifecycle.lock().await;
        let cfg = self.config_snapshot();
        if guard
            .running
            .as_ref()
            .is_some_and(|s| !s.join_handle.is_finished())
        {
            return Ok(self.sync_snapshot(&cfg, &guard));
        }
        guard.running.take();
        let prepared = async {
            cfg.validate_structure().map_err(|e| e.to_string())?;
            let secrets = cfg
                .resolve_secrets_with(secrets_provider)
                .map_err(|e| e.to_string())?;
            let (listener, addr) = bind_listener(&cfg.server.listen).await?;
            let (tx, rx) = watch::channel(false);
            let mut state = self.prepare_state(&cfg, &secrets, rx)?;
            state.affinity =
                self.update_affinity(&cfg, &cfg, guard.last_secrets.as_ref(), &secrets);
            Ok::<_, String>((spawn_listener(listener, addr, tx, state), secrets))
        }
        .await;
        match prepared {
            Ok((server, secrets)) => {
                guard.running = Some(server);
                guard.last_secrets = Some(secrets);
                guard.last_error = None;
                Ok(self.sync_snapshot(&cfg, &guard))
            }
            Err(msg) => {
                guard.last_error = Some(msg.clone());
                self.sync_snapshot(&cfg, &guard);
                Err(msg)
            }
        }
    }

    pub async fn stop(&self) -> Result<GatewayStatus, String> {
        let mut guard = self.lifecycle.lock().await;
        let cfg = self.config_snapshot();
        if let Some(srv) = guard.running.take() {
            stop_server(srv, Duration::from_millis(cfg.server.shutdown_grace_ms)).await;
        }
        Ok(self.sync_snapshot(&cfg, &guard))
    }

    pub async fn restart(
        &self,
        secrets_provider: &dyn SecretProvider,
    ) -> Result<GatewayStatus, String> {
        self.stop().await?;
        self.start(secrets_provider).await
    }

    pub async fn reload_config(
        &self,
        new_config: Config,
        secrets_provider: &dyn SecretProvider,
    ) -> Result<GatewayStatus, String> {
        self.reload_config_persist(new_config, secrets_provider, |_| Ok(()))
            .await
    }

    /// Validate, reserve any new listener, and construct the upstream client
    /// before committing storage. Only after that succeeds do new HTTP requests
    /// see the new state; in-flight requests keep their original snapshot.
    pub async fn reload_config_persist(
        &self,
        new_config: Config,
        secrets_provider: &dyn SecretProvider,
        persist: impl FnOnce(&Config) -> Result<(), String> + Send,
    ) -> Result<GatewayStatus, String> {
        let mut guard = self.lifecycle.lock().await;
        new_config.validate_structure().map_err(|e| e.to_string())?;
        let secrets = new_config
            .resolve_secrets_with(secrets_provider)
            .map_err(|e| e.to_string())?;
        let old_config = self.config_snapshot();
        if new_config == old_config && guard.last_secrets.as_ref() == Some(&secrets) {
            persist(&new_config)?;
            return Ok(self.sync_snapshot(&new_config, &guard));
        }

        let mut replacement = None;
        let running = guard
            .running
            .as_ref()
            .filter(|s| !s.join_handle.is_finished());
        let pending = if let Some(old) = running {
            let new_addr: SocketAddr = new_config.server.listen.parse().expect("validated address");
            let same_listener =
                new_config.server.listen == old_config.server.listen || new_addr == old.addr;
            let rx = if same_listener {
                old.shutdown_tx.subscribe()
            } else {
                let (listener, addr) = bind_listener(&new_config.server.listen)
                    .await
                    .map_err(|e| format!("reload 失败：{e}"))?;
                let (tx, rx) = watch::channel(false);
                replacement = Some((listener, addr, tx));
                rx
            };
            let mut state = self.prepare_state(&new_config, &secrets, rx)?;
            if same_listener
                && new_config.server.max_concurrency == old_config.server.max_concurrency
            {
                state.concurrency = old.concurrency.clone();
            }
            Some(state)
        } else {
            None
        };

        // No await or fallible operation after persistence and before publication.
        persist(&new_config)?;
        let affinity = self.update_affinity(
            &old_config,
            &new_config,
            guard.last_secrets.as_ref(),
            &secrets,
        );
        if let Some(mut state) = pending {
            state.affinity = affinity;
            if let Some((listener, addr, tx)) = replacement {
                let server = spawn_listener(listener, addr, tx, state);
                if let Some(old) = guard.running.replace(server) {
                    let _ = old.shutdown_tx.send(true);
                    tokio::spawn(stop_server(
                        old,
                        Duration::from_millis(old_config.server.shutdown_grace_ms),
                    ));
                }
            } else if let Some(old) = guard.running.as_mut() {
                old.concurrency = state.concurrency.clone();
                *old.router.write().expect("router lock poisoned") = build_router(Arc::new(state));
            }
        }
        *self.config.write().expect("config lock poisoned") = new_config.clone();
        guard.last_secrets = Some(secrets);
        guard.last_error = None;
        Ok(self.sync_snapshot(&new_config, &guard))
    }

    /// Stops any running server and resets stored config without requiring secrets to resolve.
    pub async fn reset_stopped_config(&self, new_config: Config) -> GatewayStatus {
        let mut guard = self.lifecycle.lock().await;
        let old_cfg = self.config_snapshot();
        if let Some(old_srv) = guard.running.take() {
            stop_server(
                old_srv,
                Duration::from_millis(old_cfg.server.shutdown_grace_ms),
            )
            .await;
        }
        *self.config.write().expect("config lock poisoned") = new_config.clone();
        guard.last_secrets = None;
        *self.affinity.write().expect("affinity lock poisoned") = Arc::new(AffinityStore::new(
            Duration::from_secs(new_config.routing.affinity_ttl_secs),
            new_config.routing.affinity_capacity,
        ));
        guard.last_error = None;
        self.sync_snapshot(&new_config, &guard)
    }

    fn prepare_state(
        &self,
        cfg: &Config,
        secrets: &ResolvedSecrets,
        shutdown: watch::Receiver<bool>,
    ) -> Result<AppState, String> {
        let mut state = AppState::with_shared(
            cfg.clone(),
            secrets.clone(),
            shutdown,
            self.telemetry.clone(),
            self.affinity
                .read()
                .expect("affinity lock poisoned")
                .clone(),
            self.mode_override.clone(),
        )?;
        state.auto_route_target = self.auto_route_target.clone();
        Ok(state)
    }

    fn update_affinity(
        &self,
        old: &Config,
        new: &Config,
        old_secrets: Option<&ResolvedSecrets>,
        secrets: &ResolvedSecrets,
    ) -> Arc<AffinityStore> {
        // A pool model may serve either slot (and custom routes). Tier belongs
        // to the recorded selection, not to the asset; preserve both identities.
        let targets = new.models.iter().flat_map(|m| {
            new.provider_by_name(&m.provider)
                .into_iter()
                .flat_map(move |p| {
                    [crate::config::Tier::Flash, crate::config::Tier::Flagship].map(|tier| {
                        AffinityTarget {
                            protocol: p.protocol,
                            provider: p.name.clone(),
                            model_id: m.id.clone(),
                            tier,
                        }
                    })
                })
        });
        let compatible = |target: &AffinityTarget| {
            let (Some(a), Some(b), Some(old_secrets)) = (
                old.provider_by_name(&target.provider),
                new.provider_by_name(&target.provider),
                old_secrets,
            ) else {
                return false;
            };
            a.protocol == b.protocol
                && a.base_url.trim_end_matches('/') == b.base_url.trim_end_matches('/')
                && a.effective_auth_mode() == b.effective_auth_mode()
                && a.default_anthropic_version == b.default_anthropic_version
                && old_secrets.provider_keys.get(&target.provider)
                    == secrets.provider_keys.get(&target.provider)
        };
        let mut store = self.affinity.write().expect("affinity lock poisoned");
        *store = Arc::new(store.reconfigure(
            Duration::from_secs(new.routing.affinity_ttl_secs),
            new.routing.affinity_capacity,
            targets,
            compatible,
        ));
        store.clone()
    }

    fn sync_snapshot(&self, cfg: &Config, guard: &LifecycleState) -> GatewayStatus {
        let mut snap = build_status(cfg, guard, self.mode_override());
        snap.auto_route_target = self
            .auto_route_target
            .read()
            .expect("auto target lock poisoned")
            .clone();
        *self.status_snapshot.write().expect("status lock poisoned") = snap.clone();
        snap
    }
}

async fn bind_listener(listen: &str) -> Result<(TcpListener, SocketAddr), String> {
    let listener = TcpListener::bind(listen)
        .await
        .map_err(|e| format!("failed to bind {listen}: {e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("failed to inspect bound address: {e}"))?;
    Ok((listener, addr))
}

fn spawn_listener(
    listener: TcpListener,
    addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
    state: AppState,
) -> RunningServer {
    let concurrency = state.concurrency.clone();
    let router = Arc::new(StdRwLock::new(build_router(Arc::new(state))));
    let live = router.clone();
    let app = Router::new().fallback(move |request: Request| {
        let snapshot = live.read().expect("router lock poisoned").clone();
        async move {
            snapshot
                .oneshot(request)
                .await
                .expect("router is infallible")
        }
    });
    let mut shutdown = shutdown_tx.subscribe();
    let join_handle = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown.wait_for(|flag| *flag).await;
            })
            .await
            .map_err(|e| format!("gateway server error: {e}"))
    });
    RunningServer {
        addr,
        started_at: Instant::now(),
        shutdown_tx,
        join_handle,
        router,
        concurrency,
    }
}

async fn stop_server(srv: RunningServer, grace: Duration) {
    let _ = srv.shutdown_tx.send(true);
    let mut handle = srv.join_handle;
    if tokio::time::timeout(grace, &mut handle).await.is_err() {
        handle.abort();
    }
}

fn build_status(
    cfg: &Config,
    guard: &LifecycleState,
    mode_override: RuntimeModeOverride,
) -> GatewayStatus {
    let (running, listen_addr, uptime_secs) = match guard.running.as_ref() {
        Some(srv) if !srv.join_handle.is_finished() => (
            true,
            Some(srv.addr.to_string()),
            Some(srv.started_at.elapsed().as_secs()),
        ),
        _ => (false, None, None),
    };
    GatewayStatus {
        running,
        listen_addr,
        configured_listen: cfg.server.listen.clone(),
        responses_enabled: cfg.server.responses,
        messages_enabled: cfg.server.messages,
        mode_override,
        auto_route_target: "auto".into(),
        uptime_secs,
        last_error: guard.last_error.clone(),
    }
}
