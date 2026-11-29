//! On-demand `0 -> 1 -> 0` `node` supervision for third-party Cordis bundles (`CordisPluginSidecar`).
use super::{Importer, Sessions, failure, preparing, start_process};
use crate::dsh_gateway::{
    DshGateway, controllers::SidecarPluginBridge, mux::RemoteError, mux::random_uuid_v4,
};
use async_trait::async_trait;
use rsi_api_http::{ApplicationRoutes, ApplicationUpstream};
use rsi_api_protocol::{AuthenticatedDevice, CallOrigin};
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
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Mutex, oneshot};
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

struct ActiveSidecar {
    port: u16,
    key: SecretValue,
    upstream: Arc<ApplicationUpstream>,
    stop: CancellationToken,
    exited: CancellationToken,
    task: rsi_meta::Task<rsi_meta::Result<()>>,
}

impl std::fmt::Debug for ActiveSidecar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActiveSidecar")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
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
    preset_in_process: Option<Arc<AtomicBool>>,
    lifetime: CancellationToken,
    http_client: reqwest::Client,
    active_forwards: AtomicUsize,
    routing_to_sidecar: AtomicBool,
    initial_preparing: std::sync::Mutex<Option<(SecretValue, Arc<ApplicationUpstream>)>>,
    state: Mutex<Option<ActiveSidecar>>,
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
        preset_in_process: Option<Arc<AtomicBool>>,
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
        let initially_routed = initial_preparing.is_some();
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
            preset_in_process,
            lifetime,
            http_client,
            active_forwards: AtomicUsize::new(0),
            routing_to_sidecar: AtomicBool::new(initially_routed),
            initial_preparing: std::sync::Mutex::new(initial_preparing),
            state: Mutex::new(None),
        }))
    }

    pub(super) fn set_native_mode(&self, in_process: bool) {
        if let Some(tools) = &self.base_sessions.tools {
            tools.set_in_process(in_process);
        }
        if let Some(flag) = &self.preset_in_process {
            flag.store(in_process, Ordering::Release);
        }
        if let Some(peer) = &self.base_sessions.preset_peer {
            if in_process {
                peer.send_replace(Weak::new());
            } else {
                peer.send_modify(|_| {});
            }
        }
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

    fn switch_public_to_in_process(&self) -> rsi_meta::Result<()> {
        let next = self.fresh_in_process_upstream()?;
        self.routing_to_sidecar.store(false, Ordering::Release);
        self.set_native_mode(true);
        self.public_routes.replace(next);
        Ok(())
    }

    fn switch_public_to_sidecar(&self, upstream: &Arc<ApplicationUpstream>) {
        if !self.routing_to_sidecar.swap(true, Ordering::AcqRel) {
            self.public_routes.replace(upstream.clone());
        }
    }

    pub(super) async fn ensure_started_and_routed(self: &Arc<Self>) -> rsi_meta::Result<()> {
        let (_, _, upstream) = self.ensure_started().await?;
        self.switch_public_to_sidecar(&upstream);
        Ok(())
    }

    async fn ensure_started(
        self: &Arc<Self>,
    ) -> rsi_meta::Result<(u16, SecretValue, Arc<ApplicationUpstream>)> {
        let mut guard = self.state.lock().await;
        if let Some(existing) = guard.as_ref() {
            if !existing.stop.is_cancelled() && !existing.exited.is_cancelled() {
                return Ok((
                    existing.port,
                    existing.key.clone(),
                    existing.upstream.clone(),
                ));
            }
            if let Some(stale) = guard.take() {
                stale.stop.cancel();
                let _ = stale.task.await;
            }
        }

        if self.lifetime.is_cancelled() {
            return Err(failure("application is shutting down"));
        }

        self.set_native_mode(false);
        let (key, sidecar_upstream) = if let Some(initial) = self
            .initial_preparing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            initial
        } else {
            preparing(&self.configured_routes, &self.lifetime)?
        };
        let mut sessions = self.base_sessions.clone();
        sessions.routes = sidecar_upstream.clone();

        let child_scope = self
            .scope
            .clone()
            .isolate_local_fresh::<ExtensionContract>()?
            .0;
        let stop = self.lifetime.child_token();
        let exited = CancellationToken::new();
        let exited_notify = exited.clone();
        let (ready_tx, ready_rx) = oneshot::channel();

        let paths = self.paths.clone();
        let profile = self.profile.clone();
        let process = self.process.clone();
        let importer = self.importer.clone();
        let launch_key = key.clone();
        let launch_stop = stop.clone();

        let task = self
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
                    sessions,
                    launch_stop,
                    Some(ready_tx),
                )
                .await;
                exited_notify.cancel();
                outcome
            });

        let port = match ready_rx.await {
            Ok(port) => port,
            Err(_) => {
                stop.cancel();
                let join_res = task.await.map_err(|e| failure(e.to_string()))?;
                if !profile_has_enabled_third_party_plugins(&self.profile) {
                    self.set_native_mode(true);
                }
                return match join_res {
                    Err(err) => Err(err),
                    Ok(()) => Err(failure(
                        "Cordis plugin sidecar exited before publishing readiness",
                    )),
                };
            }
        };

        let active = ActiveSidecar {
            port,
            key: key.clone(),
            upstream: sidecar_upstream.clone(),
            stop: stop.clone(),
            exited: exited.clone(),
            task,
        };
        *guard = Some(active);
        drop(guard);

        self.spawn_sidecar_monitor(stop, exited, sidecar_upstream.clone());
        Ok((port, key, sidecar_upstream))
    }

    fn spawn_sidecar_monitor(
        self: &Arc<Self>,
        stop: CancellationToken,
        exited: CancellationToken,
        sidecar_upstream: Arc<ApplicationUpstream>,
    ) {
        let this = self.clone();
        let _ = self.scope.runtime().execution().clone().spawn(async move {
            let mut idle_ticks = 0_u8;
            loop {
                tokio::select! {
                    biased;
                    () = this.lifetime.cancelled() => return,
                    () = stop.cancelled() => return,
                    () = exited.cancelled() => {
                        if this.lifetime.is_cancelled() || stop.is_cancelled() {
                            return;
                        }
                        if profile_has_enabled_third_party_plugins(&this.profile) {
                            tokio::select! {
                                biased;
                                () = this.lifetime.cancelled() => return,
                                () = tokio::time::sleep(Duration::from_secs(1)) => {}
                            }
                            let _ = this.ensure_started_and_routed().await;
                        } else {
                            let _ = this.reconcile_if_idle().await;
                        }
                        return;
                    }
                    () = tokio::time::sleep(Duration::from_millis(450)) => {}
                }

                if this.active_forwards.load(Ordering::Acquire) == 0
                    && sidecar_upstream.active_http_requests() == 0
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

    /// If zero third-party bundles are enabled and zero unary/HTTP requests are in flight,
    /// swaps routes back to `InProcess` `DshGateway` and reaps the `node` sidecar (`1 -> 0`).
    pub(super) async fn reconcile_if_idle(&self) -> bool {
        if self.active_forwards.load(Ordering::Acquire) != 0
            || profile_has_enabled_third_party_plugins(&self.profile)
        {
            return false;
        }
        let mut guard = self.state.lock().await;
        if self.active_forwards.load(Ordering::Acquire) != 0
            || profile_has_enabled_third_party_plugins(&self.profile)
            || guard
                .as_ref()
                .is_some_and(|active| active.upstream.active_http_requests() != 0)
        {
            return false;
        }
        let Some(active) = guard.take() else {
            if self.routing_to_sidecar.load(Ordering::Acquire) {
                let _ = self.switch_public_to_in_process();
            } else {
                self.set_native_mode(true);
            }
            return true;
        };
        let _ = self.switch_public_to_in_process();
        active.stop.cancel();
        active.upstream.retire();
        let _ = active.task.await;
        true
    }

    pub(super) async fn shutdown(&self) -> Result<(), String> {
        self.lifetime.cancel();
        let active = self.state.lock().await.take();
        if let Some(active) = active {
            active.stop.cancel();
            active.upstream.retire();
            active
                .task
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    async fn is_running(&self) -> bool {
        let guard = self.state.lock().await;
        guard
            .as_ref()
            .is_some_and(|s| !s.stop.is_cancelled() && !s.exited.is_cancelled())
    }
}

#[async_trait]
impl SidecarPluginBridge for CordisPluginSidecar {
    async fn forward_unary(
        &self,
        endpoint: &str,
        args: &Value,
        caller: &CallOrigin,
    ) -> Result<Option<Value>, RemoteError> {
        if !self.is_running().await && !requires_sidecar_wakeup(endpoint) {
            return Ok(None);
        }

        let Some(this) = self.self_weak.upgrade() else {
            return Err(RemoteError::internal("Cordis plugin sidecar has retired"));
        };

        self.active_forwards.fetch_add(1, Ordering::AcqRel);
        let forward_guard = ForwardGuard(&self.active_forwards);

        let (port, key, sidecar_upstream) = this
            .ensure_started()
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?;

        let device_id = match caller {
            CallOrigin::Device(dev) => dev.id.clone(),
            _ => self
                .base_sessions
                .owner
                .owner_id()
                .await
                .map_err(|e| RemoteError::internal(e.to_string()))?,
        };
        let callback = sidecar_upstream
            .open_callback(&AuthenticatedDevice {
                id: device_id,
                revoked: self.lifetime.child_token(),
            })
            .map_err(|e| RemoteError::internal(e.to_string()))?;

        let normalized_args = if args.is_object() {
            args.clone()
        } else {
            json!({})
        };
        let body_bytes = encode_sidecar_rpc_request(endpoint, &normalized_args)
            .map_err(|e| RemoteError::bad_request(format!("encode RPC request: {e}")))?;

        let response = self
            .http_client
            .post(format!("http://127.0.0.1:{port}/api/{endpoint}"))
            .header("x-rsi-upstream-key", key.expose_secret())
            .header("x-rsi-upstream-owner", "1")
            .header("x-rsi-upstream-request", callback.id())
            .header("content-type", "application/json")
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
        if has_enabled && !self.routing_to_sidecar.load(Ordering::Acquire) {
            let switch_this = this.clone();
            let switch_up = sidecar_upstream.clone();
            let _ = self.scope.runtime().execution().clone().spawn(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                if profile_has_enabled_third_party_plugins(&switch_this.profile) {
                    switch_this.switch_public_to_sidecar(&switch_up);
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

        // Internal workbench bundle alone -> 0 enabled third-party plugins (`0` node.exe)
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

        // Enabling `dsh-cost-meter` -> `true` (`0 -> 1` node.exe)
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

        // Disabling `dsh-cost-meter` -> `false` (`1 -> 0` node.exe)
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
    fn readonly_plugin_inventory_queries_do_not_wake_sidecar() {
        assert!(!requires_sidecar_wakeup("pluginManager/listBundles"));
        assert!(!requires_sidecar_wakeup("pluginManager/listPlugins"));
        assert!(!requires_sidecar_wakeup("pluginManager/registries"));
        assert!(!requires_sidecar_wakeup("pluginMarket/listIndexes"));
        assert!(requires_sidecar_wakeup("pluginManager/inspect"));
        assert!(requires_sidecar_wakeup("pluginManager/installBundle"));
        assert!(requires_sidecar_wakeup("pluginManager/setBundleEnabled"));
        assert!(requires_sidecar_wakeup("pluginManager/removeBundle"));
        assert!(requires_sidecar_wakeup("pluginMarket/search"));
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
