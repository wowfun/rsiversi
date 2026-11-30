//! On-demand `0 -> 1 -> 0` `node` supervision for third-party Cordis bundles (`CordisPluginSidecar`).
use super::{Importer, Sessions, failure, preparing, presets::PresetSourceState, start_process};
use crate::dsh_gateway::{
    DshGateway, GatewayCaller, controllers::SidecarPluginBridge, mux::RemoteError,
    mux::random_uuid_v4,
};
use async_trait::async_trait;
use rsi_api_http::{ApplicationRoutes, ApplicationUpstream};
use rsi_credentials_protocol::SecretValue;
use rsi_extension::ExtensionContract;
use rsi_host::HostPaths;
use rsi_meta::{ConfigValue, Context};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{
        Arc, Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Mutex, oneshot, watch};
use tokio_util::sync::CancellationToken;

const WORKBENCH_INTERNAL_BUNDLE: &str = "@rsiversi/dsh-workbench";
const MAX_PROFILE_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_SIDECAR_RPC_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Returns `true` iff `profile/package.json` selects at least one enabled third-party bundle
/// in `dsh.profile.bundles` (excluding the internal `@rsiversi/dsh-workbench` layer).
pub(crate) fn profile_has_enabled_third_party_plugins(profile: &Path) -> bool {
    let manifest_path = profile.join("package.json");
    let Ok(meta) = std::fs::metadata(&manifest_path) else {
        return false;
    };
    if !meta.is_file() || meta.len() > MAX_PROFILE_MANIFEST_BYTES {
        return false;
    }
    let Ok(bytes) = std::fs::read(&manifest_path) else {
        return false;
    };
    let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
        return false;
    };
    doc.pointer("/dsh/profile/bundles")
        .and_then(Value::as_array)
        .is_some_and(|bundles| {
            bundles.iter().filter_map(Value::as_str).any(|name| {
                let trimmed = name.trim();
                !trimmed.is_empty() && trimmed != WORKBENCH_INTERNAL_BUNDLE
            })
        })
}

/// Returns `true` when `endpoint` requires waking the `node` Cordis sidecar (`0 -> 1`)
/// even if zero third-party plugins are currently enabled.
fn requires_sidecar_wakeup(endpoint: &str) -> bool {
    matches!(
        endpoint,
        "pluginManager/inspect"
            | "pluginManager/installBundle"
            | "pluginManager/updateBundle"
            | "pluginManager/removeBundle"
            | "pluginManager/setBundleEnabled"
            | "pluginManager/setPluginEnabled"
            | "pluginManager/setVersionExemption"
            | "pluginManager/listVersions"
            | "pluginManager/readBundleDetail"
            | "pluginMarket/search"
            | "pluginMarket/entry"
            | "pluginMarket/readEntryDetail"
            | "pluginMarket/setIndexes"
    )
}

/// Returns `true` when `endpoint` is a privileged plugin or market administration RPC.
fn requires_owner_authority(endpoint: &str) -> bool {
    endpoint.starts_with("pluginManager/") || endpoint.starts_with("pluginMarket/")
}

pub(super) fn merged_route_prefixes(configured: &[String]) -> Vec<String> {
    let mut all = BTreeSet::new();
    for route in configured {
        all.insert(route.clone());
    }
    for route in DshGateway::route_prefixes() {
        all.insert(route);
    }
    all.into_iter().collect()
}

#[derive(Clone)]
enum StartOutcome {
    Pending,
    Ready(Arc<ReadyGen>),
    Failed(Arc<str>),
}

struct PreparingGen {
    gen_id: u64,
    public_upstream: Arc<ApplicationUpstream>,
    callback_upstream: Arc<ApplicationUpstream>,
    stop: CancellationToken,
    outcome_rx: watch::Receiver<StartOutcome>,
    driver_task: Mutex<Option<rsi_meta::Task<()>>>,
}

impl std::fmt::Debug for PreparingGen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparingGen")
            .field("gen_id", &self.gen_id)
            .finish_non_exhaustive()
    }
}

struct ReadyGen {
    gen_id: u64,
    port: u16,
    key: SecretValue,
    public_upstream: Arc<ApplicationUpstream>,
    callback_upstream: Arc<ApplicationUpstream>,
    stop: CancellationToken,
    exited: CancellationToken,
    task: Mutex<Option<rsi_meta::Task<rsi_meta::Result<()>>>>,
}

impl std::fmt::Debug for ReadyGen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadyGen")
            .field("gen_id", &self.gen_id)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
enum SupervisorState {
    Native,
    Preparing(Arc<PreparingGen>),
    Ready(Arc<ReadyGen>),
    Draining(Arc<ReadyGen>),
    ShuttingDown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PublicRouteTarget {
    InProcess,
    Sidecar(u64),
}

struct ForwardGuard<'a>(&'a AtomicUsize);
impl Drop for ForwardGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Supervises the on-demand `0 -> 1 -> 0` `node` sidecar for third-party Cordis plugins.
#[derive(Debug)]
pub(super) struct CordisPluginSidecar {
    self_weak: Weak<Self>,
    scope: Context,
    paths: HostPaths,
    profile: PathBuf,
    process: ConfigValue,
    importer: Option<Importer>,
    configured_routes: Vec<String>,
    in_process_prefixes: Vec<String>,
    gateway: Arc<DshGateway>,
    public_routes: Arc<ApplicationRoutes>,
    base_sessions: Sessions,
    lifetime: CancellationToken,
    http_client: reqwest::Client,
    active_forwards: AtomicUsize,
    next_gen: AtomicU64,
    public_target: std::sync::Mutex<PublicRouteTarget>,
    initial_preparing: std::sync::Mutex<Option<(SecretValue, Arc<ApplicationUpstream>)>>,
    state: Mutex<SupervisorState>,
}

impl CordisPluginSidecar {
    #[expect(
        clippy::too_many_arguments,
        reason = "Direct ownership of gateway, routes, and process launch inputs"
    )]
    pub(super) fn new(
        scope: Context,
        paths: HostPaths,
        profile: PathBuf,
        process: ConfigValue,
        importer: Option<Importer>,
        configured_routes: Vec<String>,
        gateway: Arc<DshGateway>,
        public_routes: Arc<ApplicationRoutes>,
        base_sessions: Sessions,
        initial_preparing: Option<(SecretValue, Arc<ApplicationUpstream>)>,
        lifetime: CancellationToken,
    ) -> rsi_meta::Result<Arc<Self>> {
        let http_client = reqwest::Client::builder()
            .no_proxy()
            .pool_idle_timeout(Duration::from_secs(4))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(failure)?;
        let in_process_prefixes = merged_route_prefixes(&configured_routes);
        let initial_target = if initial_preparing.is_some() {
            PublicRouteTarget::Sidecar(1)
        } else {
            PublicRouteTarget::InProcess
        };
        Ok(Arc::new_cyclic(|weak| Self {
            self_weak: weak.clone(),
            scope,
            paths,
            profile,
            process,
            importer,
            configured_routes,
            in_process_prefixes,
            gateway,
            public_routes,
            base_sessions,
            lifetime,
            http_client,
            active_forwards: AtomicUsize::new(0),
            next_gen: AtomicU64::new(1),
            public_target: std::sync::Mutex::new(initial_target),
            initial_preparing: std::sync::Mutex::new(initial_preparing),
            state: Mutex::new(SupervisorState::Native),
        }))
    }

    pub(super) fn set_native_mode(&self) {
        if let Some(tools) = &self.base_sessions.tools {
            tools.set_native();
        }
        if let Some(peer) = &self.base_sessions.preset_peer {
            peer.send_replace(PresetSourceState::Native);
        }
        if let Some(fields) = &self.base_sessions.fields {
            fields.clear();
        }
    }

    fn set_preparing_mode(&self) {
        if let Some(tools) = &self.base_sessions.tools {
            tools.set_preparing();
        }
        if let Some(peer) = &self.base_sessions.preset_peer {
            peer.send_replace(PresetSourceState::Preparing);
        }
    }

    fn set_failed_mode(&self, reason: Arc<str>) {
        if let Some(tools) = &self.base_sessions.tools {
            tools.set_failed(reason.clone());
        }
        if let Some(peer) = &self.base_sessions.preset_peer {
            peer.send_replace(PresetSourceState::Failed(reason));
        }
        if let Some(fields) = &self.base_sessions.fields {
            fields.clear();
        }
    }

    fn has_private_work(&self) -> bool {
        self.base_sessions
            .tools
            .as_ref()
            .is_some_and(|t| t.has_active_work())
            || self
                .base_sessions
                .fields
                .as_ref()
                .is_some_and(|f| f.has_active_work())
    }

    fn fresh_in_process_upstream(&self) -> rsi_meta::Result<Arc<ApplicationUpstream>> {
        ApplicationUpstream::in_process(
            self.gateway.clone(),
            self.in_process_prefixes.clone(),
            self.lifetime.child_token(),
        )
        .map(Arc::new)
        .map_err(failure)
    }

    fn route_public_to_in_process(&self) -> rsi_meta::Result<()> {
        let mut target = self
            .public_target
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *target != PublicRouteTarget::InProcess {
            let next = self.fresh_in_process_upstream()?;
            *target = PublicRouteTarget::InProcess;
            self.public_routes.replace(next);
        }
        Ok(())
    }

    fn route_public_to_sidecar(&self, gen_id: u64, upstream: &Arc<ApplicationUpstream>) {
        let mut target = self
            .public_target
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *target != PublicRouteTarget::Sidecar(gen_id) {
            *target = PublicRouteTarget::Sidecar(gen_id);
            self.public_routes.replace(upstream.clone());
        }
    }

    pub(super) async fn ensure_started_and_routed(self: &Arc<Self>) -> rsi_meta::Result<()> {
        let ready = self.ensure_started(None).await?;
        self.route_public_to_sidecar(ready.gen_id, &ready.public_upstream);
        Ok(())
    }

    async fn ensure_started(
        self: &Arc<Self>,
        prepared_public: Option<(u64, SecretValue, Arc<ApplicationUpstream>)>,
    ) -> rsi_meta::Result<Arc<ReadyGen>> {
        let mut outcome_rx = loop {
            let mut guard = self.state.lock().await;
            if self.lifetime.is_cancelled() {
                return Err(failure("application is shutting down"));
            }
            match &*guard {
                SupervisorState::ShuttingDown => {
                    return Err(failure("application is shutting down"));
                }
                SupervisorState::Ready(ready)
                    if !ready.stop.is_cancelled() && !ready.exited.is_cancelled() =>
                {
                    return Ok(ready.clone());
                }
                SupervisorState::Preparing(prep) => {
                    break prep.outcome_rx.clone();
                }
                SupervisorState::Draining(draining) => {
                    let prev_task = draining.task.lock().await.take();
                    let stop = draining.stop.clone();
                    let pub_up = draining.public_upstream.clone();
                    let cb_up = draining.callback_upstream.clone();
                    *guard = SupervisorState::Native;
                    drop(guard);
                    stop.cancel();
                    pub_up.retire();
                    cb_up.retire();
                    if let Some(t) = prev_task {
                        let _ = t.await;
                    }
                    continue;
                }
                SupervisorState::Ready(stale) => {
                    let prev_task = stale.task.lock().await.take();
                    let stop = stale.stop.clone();
                    let pub_up = stale.public_upstream.clone();
                    let cb_up = stale.callback_upstream.clone();
                    *guard = SupervisorState::Native;
                    drop(guard);
                    stop.cancel();
                    pub_up.retire();
                    cb_up.retire();
                    if let Some(t) = prev_task {
                        let _ = t.await;
                    }
                    continue;
                }
                SupervisorState::Native => {}
            }

            let (gen_id, key, public_upstream) = if let Some(supplied) = prepared_public {
                supplied
            } else if let Some((init_key, init_up)) = self
                .initial_preparing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                let id = self.next_gen.fetch_add(1, Ordering::Relaxed);
                (id, init_key, init_up)
            } else {
                let id = self.next_gen.fetch_add(1, Ordering::Relaxed);
                let (k, up) = preparing(&self.configured_routes, &self.lifetime)?;
                (id, k, up)
            };

            let (_, callback_upstream) = preparing(&self.configured_routes, &self.lifetime)?;
            let mut sessions = self.base_sessions.clone();
            sessions.routes = callback_upstream.clone();

            self.set_preparing_mode();
            let child_scope = self
                .scope
                .clone()
                .isolate_local_fresh::<ExtensionContract>()?
                .0;
            let stop = self.lifetime.child_token();
            let exited = CancellationToken::new();
            let exited_notify = exited.clone();
            let (ready_tx, ready_rx) = oneshot::channel();
            let (outcome_tx, outcome_rx) = watch::channel(StartOutcome::Pending);

            let paths = self.paths.clone();
            let profile = self.profile.clone();
            let process = self.process.clone();
            let importer = self.importer.clone();
            let launch_key = key.clone();
            let launch_pub = public_upstream.clone();
            let launch_stop = stop.clone();

            let proc_task = self
                .scope
                .runtime()
                .execution()
                .clone()
                .spawn(async move {
                    let outcome = start_process(
                        child_scope,
                        paths,
                        profile,
                        process,
                        importer,
                        launch_key,
                        launch_pub,
                        sessions,
                        launch_stop,
                        Some(ready_tx),
                    )
                    .await;
                    exited_notify.cancel();
                    outcome
                });

            let prep = Arc::new(PreparingGen {
                gen_id,
                public_upstream: public_upstream.clone(),
                callback_upstream: callback_upstream.clone(),
                stop: stop.clone(),
                outcome_rx: outcome_rx.clone(),
                driver_task: Mutex::new(None),
            });
            *guard = SupervisorState::Preparing(prep.clone());

            let supervisor = self.clone();
            let driver = self.scope.runtime().execution().clone().spawn(async move {
                match ready_rx.await {
                    Ok(port) => {
                        let ready_gen = Arc::new(ReadyGen {
                            gen_id,
                            port,
                            key,
                            public_upstream: public_upstream.clone(),
                            callback_upstream: callback_upstream.clone(),
                            stop: stop.clone(),
                            exited: exited.clone(),
                            task: Mutex::new(Some(proc_task)),
                        });
                        let mut state_guard = supervisor.state.lock().await;
                        if matches!(&*state_guard, SupervisorState::ShuttingDown)
                            || supervisor.lifetime.is_cancelled()
                        {
                            drop(state_guard);
                            stop.cancel();
                            public_upstream.retire();
                            callback_upstream.retire();
                            if let Some(t) = ready_gen.task.lock().await.take() {
                                let _ = t.await;
                            }
                            let _ = outcome_tx.send(StartOutcome::Failed(
                                "application is shutting down".into(),
                            ));
                            return;
                        }
                        *state_guard = SupervisorState::Ready(ready_gen.clone());
                        drop(state_guard);
                        let _ = outcome_tx.send(StartOutcome::Ready(ready_gen.clone()));
                        supervisor.spawn_sidecar_monitor(ready_gen);
                    }
                    Err(_) => {
                        stop.cancel();
                        public_upstream.retire();
                        callback_upstream.retire();
                        let reason: Arc<str> = match proc_task.await {
                            Ok(Err(err)) => err.to_string().into(),
                            Ok(Ok(())) => {
                                "Cordis plugin sidecar exited before publishing readiness".into()
                            }
                            Err(join_err) => join_err.to_string().into(),
                        };
                        let mut state_guard = supervisor.state.lock().await;
                        if matches!(&*state_guard, SupervisorState::Preparing(p) if p.gen_id == gen_id)
                        {
                            *state_guard = SupervisorState::Native;
                        }
                        let shutting_down = matches!(&*state_guard, SupervisorState::ShuttingDown)
                            || supervisor.lifetime.is_cancelled();
                        drop(state_guard);

                        if !shutting_down {
                            if profile_has_enabled_third_party_plugins(&supervisor.profile) {
                                supervisor.set_failed_mode(reason.clone());
                            } else {
                                supervisor.set_native_mode();
                                let _ = supervisor.route_public_to_in_process();
                            }
                        }
                        let _ = outcome_tx.send(StartOutcome::Failed(reason));
                    }
                }
            });
            *prep.driver_task.lock().await = Some(driver);
            break outcome_rx;
        };

        loop {
            let current = outcome_rx.borrow_and_update().clone();
            match current {
                StartOutcome::Ready(ready) => return Ok(ready),
                StartOutcome::Failed(reason) => return Err(failure(reason)),
                StartOutcome::Pending => {}
            }
            outcome_rx
                .changed()
                .await
                .map_err(|_| failure("Cordis plugin sidecar startup driver stopped"))?;
        }
    }

    fn spawn_sidecar_monitor(self: &Arc<Self>, ready: Arc<ReadyGen>) {
        let this = self.clone();
        let _ = self.scope.runtime().execution().clone().spawn(async move {
            let mut idle_ticks = 0_u8;
            loop {
                tokio::select! {
                    biased;
                    () = this.lifetime.cancelled() => return,
                    () = ready.stop.cancelled() => return,
                    () = ready.exited.cancelled() => {
                        if this.lifetime.is_cancelled() || ready.stop.is_cancelled() {
                            return;
                        }
                        if profile_has_enabled_third_party_plugins(&this.profile) {
                            let next_gen = this.next_gen.fetch_add(1, Ordering::Relaxed);
                            let prepared = preparing(&this.configured_routes, &this.lifetime).ok().map(|(k, up)| {
                                this.route_public_to_sidecar(next_gen, &up);
                                this.set_preparing_mode();
                                (next_gen, k, up)
                            });
                            tokio::select! {
                                biased;
                                () = this.lifetime.cancelled() => {
                                    if let Some((_, _, up)) = prepared {
                                        up.retire();
                                    }
                                    return;
                                }
                                () = tokio::time::sleep(Duration::from_secs(1)) => {}
                            }
                            if let Ok(restarted) = this.ensure_started(prepared).await {
                                this.route_public_to_sidecar(restarted.gen_id, &restarted.public_upstream);
                            }
                        } else {
                            let _ = this.reconcile_if_idle().await;
                        }
                        return;
                    }
                    () = tokio::time::sleep(Duration::from_millis(450)) => {}
                }

                if this.active_forwards.load(Ordering::Acquire) == 0
                    && ready.public_upstream.active_http_requests() == 0
                    && !profile_has_enabled_third_party_plugins(&this.profile)
                {
                    idle_ticks = idle_ticks.saturating_add(1);
                    if idle_ticks >= 4 && this.reconcile_if_idle().await {
                        return;
                    }
                } else {
                    idle_ticks = 0;
                }
            }
        });
    }

    /// If zero third-party bundles are enabled, stops new sidecar intake immediately, drains any
    /// in-flight public HTTP or private model-tool/field work, swaps routes back to `InProcess`
    /// `DshGateway`, and reaps the `node` sidecar (`1 -> 0`).
    pub(super) async fn reconcile_if_idle(&self) -> bool {
        if profile_has_enabled_third_party_plugins(&self.profile) {
            return false;
        }
        // Stop new Agent Turn / Preset / DeepSeek-field intake from entering the retiring sidecar.
        self.set_native_mode();

        if self.active_forwards.load(Ordering::Acquire) == 0 {
            let can_switch_public = {
                let guard = self.state.lock().await;
                match &*guard {
                    SupervisorState::Ready(r) | SupervisorState::Draining(r) => {
                        r.public_upstream.active_http_requests() == 0
                    }
                    SupervisorState::Native => true,
                    SupervisorState::Preparing(_) | SupervisorState::ShuttingDown => false,
                }
            };
            if can_switch_public {
                let _ = self.route_public_to_in_process();
            }
        }

        if self.active_forwards.load(Ordering::Acquire) != 0 || self.has_private_work() {
            let mut guard = self.state.lock().await;
            if let SupervisorState::Ready(ready) = &*guard {
                *guard = SupervisorState::Draining(ready.clone());
            }
            return false;
        }

        let mut guard = self.state.lock().await;
        if profile_has_enabled_third_party_plugins(&self.profile)
            || self.active_forwards.load(Ordering::Acquire) != 0
            || self.has_private_work()
        {
            return false;
        }

        match &*guard {
            SupervisorState::Ready(active) | SupervisorState::Draining(active) => {
                if active.public_upstream.active_http_requests() != 0 {
                    return false;
                }
                let active = active.clone();
                *guard = SupervisorState::Native;
                drop(guard);
                let _ = self.route_public_to_in_process();
                active.stop.cancel();
                active.public_upstream.retire();
                active.callback_upstream.retire();
                if let Some(task) = active.task.lock().await.take() {
                    let _ = task.await;
                }
                true
            }
            SupervisorState::Native => {
                let _ = self.route_public_to_in_process();
                true
            }
            SupervisorState::Preparing(_) | SupervisorState::ShuttingDown => false,
        }
    }

    pub(super) async fn shutdown(&self) -> Result<(), String> {
        self.lifetime.cancel();
        self.gateway.set_sidecar(None);
        self.public_routes.retire();
        let prev = std::mem::replace(&mut *self.state.lock().await, SupervisorState::ShuttingDown);
        match prev {
            SupervisorState::Preparing(prep) => {
                prep.stop.cancel();
                prep.public_upstream.retire();
                prep.callback_upstream.retire();
                let driver = prep.driver_task.lock().await.take();
                if let Some(d) = driver {
                    d.await.map_err(|e| e.to_string())?;
                }
            }
            SupervisorState::Ready(active) | SupervisorState::Draining(active) => {
                active.stop.cancel();
                active.public_upstream.retire();
                active.callback_upstream.retire();
                if let Some(task) = active.task.lock().await.take() {
                    task.await
                        .map_err(|e| e.to_string())?
                        .map_err(|e| e.to_string())?;
                }
            }
            SupervisorState::Native | SupervisorState::ShuttingDown => {}
        }
        Ok(())
    }

    async fn is_running(&self) -> bool {
        let guard = self.state.lock().await;
        matches!(
            &*guard,
            SupervisorState::Ready(s) if !s.stop.is_cancelled() && !s.exited.is_cancelled()
        )
    }
}

#[async_trait]
impl SidecarPluginBridge for CordisPluginSidecar {
    async fn forward_unary(
        &self,
        endpoint: &str,
        args: &Value,
        caller: &GatewayCaller,
    ) -> Result<Option<Value>, RemoteError> {
        if requires_owner_authority(endpoint) && !caller.is_owner {
            return Err(RemoteError::new(
                "remote-access/denied",
                "Plugin administration requires Host owner authority",
                Value::Null,
            ));
        }

        if !self.is_running().await && !requires_sidecar_wakeup(endpoint) {
            return Ok(None);
        }

        let Some(this) = self.self_weak.upgrade() else {
            return Err(RemoteError::internal("Cordis plugin sidecar has retired"));
        };

        self.active_forwards.fetch_add(1, Ordering::AcqRel);
        let forward_guard = ForwardGuard(&self.active_forwards);

        let ready = this
            .ensure_started(None)
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?;

        let callback = ready
            .callback_upstream
            .open_browser_callback(
                &caller.actual_device,
                Some(caller.domain_principal.clone()),
                true,
            )
            .map_err(|e| RemoteError::internal(e.to_string()))?;

        let normalized_args = if args.is_object() {
            args.clone()
        } else {
            json!({})
        };
        let body_bytes = encode_sidecar_rpc_request(endpoint, &normalized_args)
            .map_err(|e| RemoteError::bad_request(format!("encode RPC request: {e}")))?;

        let mut req_builder = self
            .http_client
            .post(format!("http://127.0.0.1:{}/api/{endpoint}", ready.port))
            .header("x-rsi-upstream-key", ready.key.expose_secret())
            .header("x-rsi-upstream-request", callback.id())
            .header("content-type", "application/json");
        if caller.is_owner {
            req_builder = req_builder.header("x-rsi-upstream-owner", "1");
        }
        let response = req_builder
            .body(body_bytes)
            .send()
            .await
            .map_err(|e| RemoteError::internal(format!("sidecar RPC transport error: {e}")))?;

        let mut payload_bytes = Vec::new();
        let mut resp = response;
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| RemoteError::internal(format!("sidecar RPC read error: {e}")))?
        {
            if payload_bytes.len().saturating_add(chunk.len()) > MAX_SIDECAR_RPC_RESPONSE_BYTES {
                return Err(RemoteError::internal("sidecar RPC response exceeds limit"));
            }
            payload_bytes.extend_from_slice(&chunk);
        }
        drop(callback);

        let envelope: Value = serde_json::from_slice(&payload_bytes)
            .map_err(|e| RemoteError::internal(format!("invalid sidecar RPC JSON: {e}")))?;

        let has_enabled = profile_has_enabled_third_party_plugins(&self.profile);
        if has_enabled {
            let switch_this = this.clone();
            let switch_gen = ready.gen_id;
            let switch_up = ready.public_upstream.clone();
            let _ = self.scope.runtime().execution().clone().spawn(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                if profile_has_enabled_third_party_plugins(&switch_this.profile) {
                    switch_this.route_public_to_sidecar(switch_gen, &switch_up);
                }
            });
        }

        drop(forward_guard);
        if !has_enabled {
            let _ = self.reconcile_if_idle().await;
        }

        decode_sidecar_rpc_response(&envelope).map(Some)
    }
}

fn encode_sidecar_rpc_request(endpoint: &str, args: &Value) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(&json!({
        "type": "client-request",
        "rpcId": random_uuid_v4(),
        "method": endpoint,
        "payload": { "args": args },
    }))
}

fn decode_sidecar_rpc_response(envelope: &Value) -> Result<Value, RemoteError> {
    let result_obj = envelope.get("result").unwrap_or(envelope);
    match result_obj.get("ok").and_then(Value::as_bool) {
        Some(true) => Ok(result_obj.get("value").cloned().unwrap_or(Value::Null)),
        Some(false) => {
            let err_obj = result_obj.get("error").cloned().unwrap_or_else(|| json!({}));
            let code = err_obj
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("gateway/internal");
            let message = err_obj
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("plugin sidecar error");
            let details = err_obj
                .get("details")
                .cloned()
                .unwrap_or_else(|| json!({}));
            Err(RemoteError::new(code, message, details))
        }
        None => Err(RemoteError::internal("unrecognized sidecar RPC envelope")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_enablement_ignores_internal_workbench_bundle_and_detects_third_party() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!profile_has_enabled_third_party_plugins(dir.path()));

        std::fs::write(
            dir.path().join("package.json"),
            serde_json::to_vec(&json!({
                "name": "rsi-managed-profile",
                "private": true,
                "dependencies": { "dsh-cost-meter": "1.9.96" },
                "dsh": { "profile": { "bundles": ["@rsiversi/dsh-workbench"] } }
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(!profile_has_enabled_third_party_plugins(dir.path()));

        std::fs::write(
            dir.path().join("package.json"),
            serde_json::to_vec(&json!({
                "name": "rsi-managed-profile",
                "private": true,
                "dependencies": { "dsh-cost-meter": "1.9.96" },
                "dsh": {
                    "profile": {
                        "bundles": ["@rsiversi/dsh-workbench", "dsh-cost-meter"]
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(profile_has_enabled_third_party_plugins(dir.path()));

        std::fs::write(
            dir.path().join("package.json"),
            serde_json::to_vec(&json!({
                "name": "rsi-managed-profile",
                "private": true,
                "dependencies": { "dsh-cost-meter": "1.9.96" },
                "dsh": { "profile": { "bundles": [] } }
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(!profile_has_enabled_third_party_plugins(dir.path()));
    }

    #[test]
    fn readonly_plugin_inventory_queries_do_not_wake_sidecar_and_require_owner() {
        assert!(!requires_sidecar_wakeup("pluginManager/listBundles"));
        assert!(!requires_sidecar_wakeup("pluginManager/listPlugins"));
        assert!(!requires_sidecar_wakeup("pluginManager/registries"));
        assert!(!requires_sidecar_wakeup("pluginMarket/listIndexes"));
        assert!(requires_sidecar_wakeup("pluginManager/inspect"));
        assert!(requires_sidecar_wakeup("pluginManager/installBundle"));
        assert!(requires_sidecar_wakeup("pluginManager/setBundleEnabled"));
        assert!(requires_sidecar_wakeup("pluginManager/removeBundle"));
        assert!(requires_sidecar_wakeup("pluginMarket/search"));

        assert!(requires_owner_authority("pluginManager/installBundle"));
        assert!(requires_owner_authority("pluginMarket/setIndexes"));
        assert!(!requires_owner_authority("session/prompt"));
    }

    #[test]
    fn sidecar_rpc_envelope_matches_dsh_client_connection_contract() {
        let req_bytes = encode_sidecar_rpc_request(
            "pluginManager/installBundle",
            &json!({ "spec": "dsh-cost-meter@1.9.96", "options": { "enable": true } }),
        )
        .unwrap();
        let req: Value = serde_json::from_slice(&req_bytes).unwrap();
        assert_eq!(req["type"], "client-request");
        assert_eq!(req["method"], "pluginManager/installBundle");
        assert_eq!(req["payload"]["args"]["spec"], "dsh-cost-meter@1.9.96");
        assert!(req["rpcId"].as_str().is_some_and(|s| !s.is_empty()));

        let ok_val = decode_sidecar_rpc_response(&json!({
            "type": "server-response",
            "rpcId": "rpc-1",
            "result": { "ok": true, "value": { "restartRequired": false } }
        }))
        .unwrap();
        assert_eq!(ok_val["restartRequired"], false);

        let err = decode_sidecar_rpc_response(&json!({
            "type": "server-response",
            "rpcId": "rpc-2",
            "result": {
                "ok": false,
                "error": {
                    "code": "plugin-manager/invalid-spec",
                    "message": "invalid spec",
                    "details": { "spec": "" }
                }
            }
        }))
        .unwrap_err();
        assert_eq!(err.code, "plugin-manager/invalid-spec");
    }
}
