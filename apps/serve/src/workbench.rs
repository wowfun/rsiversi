//! In-process `WebModuleGraph` (`/document/`) and `/plugins-http` ingress handlers.

use async_trait::async_trait;
use http::{HeaderMap, Method, Response, StatusCode};
use rsi_api_http::{
    ApplicationBody, ApplicationHandler, ApplicationRequestBody, ApplicationRequestContext,
    ApplicationRoutes, ApplicationUpstream, ApplicationWebSocket, application_body_empty,
    application_body_stream, http_asset_response,
};
use rsi_api_protocol::{ApiError, Result};
use rsi_host::HostPaths;
use rsi_meta::Context;
use rsi_packages::{PackageLease, PackageStore};
use rsi_plugin_host::{PluginHttpIngressContract, PluginWebModulesContract};
use rsi_settings_protocol::{SettingsAccessContract, SettingsSnapshot};
use rsi_web_assets::{
    AssetError, EnabledWebModuleSpec, SharedAssetPool, WebModuleGraph, WorkbenchSource,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

// The generated native index opts into the authenticated Profile snapshot.
const PREFERENCES_TAG: &str = "<!doctype html>\n<html data-rsi-preferences";

fn preferences_tag(snapshot: &SettingsSnapshot) -> String {
    rsi_counters::observe!(Fingerprinting);
    rsi_counters::observe!(Serialization);
    let json = serde_json::to_string(snapshot).expect("Settings snapshots contain JSON values");
    let mut tag = String::with_capacity(PREFERENCES_TAG.len() + json.len() + 24);
    tag.push_str(PREFERENCES_TAG);
    tag.push_str("='");
    let mut start = 0;
    for (index, special) in json.match_indices(['&', '\'', '<']) {
        tag.push_str(&json[start..index]);
        tag.push_str(match special {
            "&" => "&amp;",
            "'" => "&#39;",
            _ => "&lt;",
        });
        start = index + 1;
    }
    tag.push_str(&json[start..]);
    tag.push('\'');
    match snapshot.value["appearance"]["theme"].as_str() {
        Some("light") => tag.push_str(" data-theme=\"light\""),
        Some("dark") => tag.push_str(" data-theme=\"dark\""),
        _ => {}
    }
    tag
}

#[cfg(test)]
mod appearance_tests {
    use super::*;

    #[test]
    fn profile_boot_escapes_font_text_and_selects_the_accepted_palette() {
        let mut snapshot = SettingsSnapshot {
            scope_id: rsi_settings_protocol::SettingsScopeId::parse("a".repeat(32)).unwrap(),
            revision: 3,
            value: serde_json::json!({"appearance":{"theme":"dark","text_font_family":"O'Brien & Sons <Mono>"}}).try_into().unwrap(),
        };
        let tag = preferences_tag(&snapshot);
        assert!(tag.contains("O&#39;Brien &amp; Sons &lt;Mono>"));
        assert!(tag.ends_with(" data-theme=\"dark\""));
        snapshot.value = serde_json::json!({"appearance":{"theme":"system"}})
            .try_into()
            .unwrap();
        assert!(!preferences_tag(&snapshot).contains(" data-theme="));
    }
}

#[derive(Clone, Debug)]
enum RetainedWorkbenchInput {
    Directory(PathBuf),
    Package(Arc<PackageLease>),
}

#[derive(Debug)]
pub(crate) struct WorkbenchDocumentHandler {
    context: Context,
    paths: HostPaths,
    graph: Arc<WebModuleGraph>,
    trusted_inline_styles: bool,
    input: Mutex<RetainedWorkbenchInput>,
    staging_lock: tokio::sync::Mutex<()>,
    retired: CancellationToken,
    dirty_refresh: AtomicBool,
    retry_running: AtomicBool,
}

fn read_directory_workbench_tree(dir: &Path) -> std::result::Result<Option<Vec<u8>>, String> {
    let tree_path = dir.join("workbench.tree");
    let meta = match fs::symlink_metadata(&tree_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("stat {}: {err}", tree_path.display())),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!(
            "workbench.tree must be a regular non-symlink file inside {}",
            dir.display()
        ));
    }
    fs::read(&tree_path)
        .map(Some)
        .map_err(|e| format!("read {}: {e}", tree_path.display()))
}

fn active_enabled_web_modules(context: &Context) -> Vec<EnabledWebModuleSpec> {
    context
        .lookup_local::<PluginWebModulesContract>()
        .map_or_else(Vec::new, |mods| mods.0.clone())
}

impl WorkbenchDocumentHandler {
    pub(crate) fn route_prefixes() -> Vec<String> {
        vec!["/document".into(), "/plugins-http".into()]
    }

    pub(crate) async fn try_new(
        context: &Context,
        paths: &HostPaths,
        assets_dir: Option<&Path>,
        package_lease: Option<Arc<PackageLease>>,
        shared_pool: Option<SharedAssetPool>,
        trusted_inline_styles: bool,
        retired: CancellationToken,
    ) -> std::result::Result<Option<Arc<Self>>, String> {
        let retained_input = if let Some(lease) = package_lease {
            if !lease.manifest().exports.contains_key("workbench") {
                return Ok(None);
            }
            RetainedWorkbenchInput::Package(lease)
        } else if let Some(dir) = assets_dir {
            let dir_buf = dir.to_path_buf();
            let has_workbench =
                tokio::task::spawn_blocking(move || -> std::result::Result<bool, String> {
                    let doc_dir = dir_buf.join("document");
                    let has_doc_dir = fs::symlink_metadata(&doc_dir)
                        .is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir());
                    if has_doc_dir {
                        return Ok(true);
                    }
                    let tree_path = dir_buf.join("workbench.tree");
                    match fs::symlink_metadata(&tree_path) {
                        Ok(meta) if !meta.file_type().is_symlink() && meta.is_file() => Ok(true),
                        Ok(_) => Err(format!(
                            "workbench.tree must be a regular non-symlink file inside {}",
                            dir_buf.display()
                        )),
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
                        Err(err) => Err(format!("stat {}: {err}", tree_path.display())),
                    }
                })
                .await
                .map_err(|e| format!("probe workbench input task failed: {e}"))??;
            if !has_workbench {
                return Ok(None);
            }
            RetainedWorkbenchInput::Directory(dir.to_path_buf())
        } else {
            return Ok(None);
        };

        let graph = match shared_pool {
            Some(pool) => {
                WebModuleGraph::with_shared_pool(pool, rsi_desktop_bridge::protocol_descriptor())
            }
            None => WebModuleGraph::new(rsi_desktop_bridge::protocol_descriptor()),
        }
        .map_err(|e| format!("initialize workbench module graph: {e}"))?;
        let handler = Arc::new(Self {
            context: context.clone(),
            paths: paths.clone(),
            graph: Arc::new(graph),
            trusted_inline_styles,
            input: Mutex::new(retained_input),
            staging_lock: tokio::sync::Mutex::new(()),
            retired,
            dirty_refresh: AtomicBool::new(false),
            retry_running: AtomicBool::new(false),
        });
        match handler.stage_and_publish(None).await? {
            PublishAttempt::Published(_) => {}
            PublishAttempt::DeferredRetiring => {
                return Err("initial workbench publication exceeded capacity".into());
            }
        }
        Ok(Some(handler))
    }

    pub(crate) fn graph_owner(&self) -> Arc<WebModuleGraph> {
        Arc::clone(&self.graph)
    }

    /// Re-stages and publishes the workbench and active `HostProfile` `web_module` exports,
    /// returning `Ok(reload_required)`. Defers to background retry only when retiring leases hold
    /// all retiring slots or budget headroom (`RetiringGenerationsFull` or leased `Capacity`).
    pub(crate) async fn refresh(
        self: &Arc<Self>,
        updated_lease: Option<Arc<PackageLease>>,
    ) -> std::result::Result<bool, String> {
        match self.stage_and_publish(updated_lease).await? {
            PublishAttempt::Published(reload_required) => {
                self.dirty_refresh.store(false, Ordering::Release);
                Ok(reload_required)
            }
            PublishAttempt::DeferredRetiring => {
                self.schedule_capacity_retry();
                Ok(false)
            }
        }
    }

    fn schedule_capacity_retry(self: &Arc<Self>) {
        self.dirty_refresh.store(true, Ordering::Release);
        if self.retry_running.swap(true, Ordering::AcqRel) {
            return;
        }
        let handler = Arc::clone(self);
        let execution = self.context.runtime().execution();
        execution.spawn_detached(async move {
            let notify = handler.graph.lease_released();
            loop {
                if !handler.dirty_refresh.load(Ordering::Acquire) {
                    handler.retry_running.store(false, Ordering::Release);
                    if !handler.dirty_refresh.load(Ordering::Acquire)
                        || handler.retry_running.swap(true, Ordering::AcqRel)
                    {
                        break;
                    }
                }
                let notified = notify.notified();
                handler.dirty_refresh.store(false, Ordering::Release);
                match handler.stage_and_publish(None).await {
                    Ok(PublishAttempt::Published(_)) => continue,
                    Ok(PublishAttempt::DeferredRetiring) => {
                        handler.dirty_refresh.store(true, Ordering::Release);
                    }
                    Err(_) => {
                        handler.retry_running.store(false, Ordering::Release);
                        break;
                    }
                }
                tokio::select! {
                    biased;
                    () = handler.retired.cancelled() => {
                        handler.retry_running.store(false, Ordering::Release);
                        break;
                    }
                    () = notified => {}
                }
            }
        });
    }

    pub(crate) fn references_module_package(&self, package: &str) -> bool {
        if self.graph.current().is_some_and(|g| g.has_module(package)) {
            return true;
        }
        active_enabled_web_modules(&self.context)
            .iter()
            .any(|spec| spec.package == package)
    }

    async fn stage_and_publish(
        &self,
        updated_lease: Option<Arc<PackageLease>>,
    ) -> std::result::Result<PublishAttempt, String> {
        rsi_counters::observe!(Locking);
        let _staging_guard = self.staging_lock.lock().await;
        let candidate_input = match updated_lease {
            Some(lease) => {
                let next = RetainedWorkbenchInput::Package(lease);
                *rsi_counters::observe!(Locking, self.input.lock())
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = next.clone();
                next
            }
            None => rsi_counters::observe!(Locking, self.input.lock())
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        };

        let store_path = self.paths.data().join("packages");
        let enabled_specs = active_enabled_web_modules(&self.context);
        let graph = Arc::clone(&self.graph);
        let trusted_inline_styles = self.trusted_inline_styles;

        tokio::task::spawn_blocking(move || {
            let store = if store_path.is_dir() || !enabled_specs.is_empty() {
                Some(
                    PackageStore::open(&store_path)
                        .map_err(|e| format!("open package store {}: {e}", store_path.display()))?,
                )
            } else {
                None
            };

            let expected_prev = graph.current().map(|c| c.revision().to_owned());
            let archive_buf;
            let doc_dir;
            let source = match &candidate_input {
                RetainedWorkbenchInput::Package(lease) => WorkbenchSource::LeasedPackage(lease),
                RetainedWorkbenchInput::Directory(dir) => {
                    doc_dir = dir.join("document");
                    if fs::symlink_metadata(&doc_dir)
                        .is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
                    {
                        WorkbenchSource::Directory(&doc_dir)
                    } else {
                        archive_buf = read_directory_workbench_tree(dir)?.ok_or_else(|| {
                            format!("missing document/ or workbench.tree in {}", dir.display())
                        })?;
                        WorkbenchSource::Archive(&archive_buf)
                    }
                }
            };

            let candidate = match graph.stage_workbench(
                source,
                store.as_ref(),
                &enabled_specs,
                trusted_inline_styles,
            ) {
                Ok(cand) => cand,
                Err(AssetError::RetiringGenerationsFull) => {
                    return Ok(PublishAttempt::DeferredRetiring);
                }
                Err(AssetError::Capacity) if graph.retiring_lease_count() > 0 => {
                    return Ok(PublishAttempt::DeferredRetiring);
                }
                Err(e) => return Err(format!("stage workbench candidate: {e}")),
            };

            match candidate.publish(expected_prev.as_deref()) {
                Ok(published) => Ok(PublishAttempt::Published(published.reload_required)),
                Err(AssetError::RetiringGenerationsFull) => Ok(PublishAttempt::DeferredRetiring),
                Err(AssetError::Capacity) if graph.retiring_lease_count() > 0 => {
                    Ok(PublishAttempt::DeferredRetiring)
                }
                Err(e) => Err(format!("publish workbench candidate: {e}")),
            }
        })
        .await
        .map_err(|e| format!("workbench staging task failed: {e}"))?
    }
}

enum PublishAttempt {
    Published(bool),
    DeferredRetiring,
}

/// `/plugins-http` forwarding handler attached when `/document/` is not served (API-only `Serve`).
#[derive(Debug)]
pub(crate) struct PluginIngressOnlyHandler {
    context: Context,
}

pub(crate) fn plugin_ingress_upstream(
    context: &Context,
    retired: CancellationToken,
) -> std::result::Result<Arc<ApplicationRoutes>, String> {
    let handler = Arc::new(PluginIngressOnlyHandler {
        context: context.clone(),
    });
    let in_proc = ApplicationUpstream::in_process(handler, vec!["/plugins-http".into()], retired)
        .map_err(|e| e.to_string())?;
    Ok(Arc::new(ApplicationRoutes::new(Arc::new(in_proc))))
}

#[async_trait]
impl ApplicationHandler for PluginIngressOnlyHandler {
    fn is_public_webhook(&self, path: &str) -> bool {
        (path == "/plugins-http" || path.starts_with("/plugins-http/"))
            && self
                .context
                .lookup_local::<PluginHttpIngressContract>()
                .is_some_and(|ingress| ingress.is_public_webhook(path))
    }

    async fn handle_http(
        &self,
        context: ApplicationRequestContext,
        parts: http::request::Parts,
        body: ApplicationRequestBody,
    ) -> Result<Response<ApplicationBody>> {
        let path = parts.uri.path();
        if (path == "/plugins-http" || path.starts_with("/plugins-http/"))
            && let Some(ingress) = self.context.lookup_local::<PluginHttpIngressContract>()
        {
            return ingress.handle_http(context, parts, body).await;
        }
        Ok(Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(application_body_empty())
            .expect("constant 404"))
    }

    fn prepare_websocket(
        &self,
        context: &ApplicationRequestContext,
        parts: &http::request::Parts,
    ) -> Result<HeaderMap> {
        let path = parts.uri.path();
        if (path == "/plugins-http" || path.starts_with("/plugins-http/"))
            && let Some(ingress) = self.context.lookup_local::<PluginHttpIngressContract>()
        {
            return ingress.prepare_websocket(context, parts);
        }
        Err(ApiError::Invalid(
            "unsupported application WebSocket route".into(),
        ))
    }

    async fn handle_websocket(
        &self,
        context: ApplicationRequestContext,
        parts: http::request::Parts,
        socket: ApplicationWebSocket,
    ) {
        let path = parts.uri.path();
        if (path == "/plugins-http" || path.starts_with("/plugins-http/"))
            && let Some(ingress) = self.context.lookup_local::<PluginHttpIngressContract>()
        {
            ingress.handle_websocket(context, parts, socket).await;
        }
    }
}

fn resolve_document_origin(context: &ApplicationRequestContext, headers: &HeaderMap) -> String {
    if let Some(origin) = &context.public_origin {
        return origin.clone();
    }
    if let Some(host) = headers.get("host").and_then(|v| v.to_str().ok()) {
        return format!("http://{host}");
    }
    "http://127.0.0.1".into()
}

#[async_trait]
impl rsi_api_http::BrowserSessionBootstrap for WorkbenchDocumentHandler {
    async fn bootstrap_data(&self) -> rsi_api_http::BrowserBootstrapData {
        let profile_preferences =
            if let Some(settings) = self.context.lookup_local::<SettingsAccessContract>() {
                settings.read("rsi.client").await.ok().and_then(|snapshot| {
                    rsi_counters::observe!(Serialization, serde_json::to_value(snapshot)).ok()
                })
            } else {
                None
            };
        let boot_manifest = self.graph.current().and_then(|generation| {
            rsi_counters::observe!(
                Serialization,
                serde_json::to_value(generation.boot_manifest())
            )
            .ok()
        });
        rsi_api_http::BrowserBootstrapData {
            profile_preferences,
            boot_manifest,
        }
    }
}

#[async_trait]
impl ApplicationHandler for WorkbenchDocumentHandler {
    fn is_public_webhook(&self, path: &str) -> bool {
        (path == "/plugins-http" || path.starts_with("/plugins-http/"))
            && self
                .context
                .lookup_local::<PluginHttpIngressContract>()
                .is_some_and(|ingress| ingress.is_public_webhook(path))
    }

    async fn handle_http(
        &self,
        context: ApplicationRequestContext,
        parts: http::request::Parts,
        body: ApplicationRequestBody,
    ) -> Result<Response<ApplicationBody>> {
        let path = parts.uri.path();
        if path == "/plugins-http" || path.starts_with("/plugins-http/") {
            if let Some(ingress) = self.context.lookup_local::<PluginHttpIngressContract>() {
                return ingress.handle_http(context, parts, body).await;
            }
            return Ok(Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(application_body_empty())
                .expect("constant 404"));
        }

        if parts.method != Method::GET && parts.method != Method::HEAD {
            return Ok(Response::builder()
                .status(StatusCode::METHOD_NOT_ALLOWED)
                .body(application_body_empty())
                .expect("constant 405"));
        }

        if path == "/document" {
            return Ok(Response::builder()
                .status(StatusCode::PERMANENT_REDIRECT)
                .header("location", "/document/")
                .body(application_body_empty())
                .expect("constant 308"));
        }

        let origin = resolve_document_origin(&context, &parts.headers);
        let index = path == "/document/" || path == "/document/index.html";
        let asset = if index {
            Some(self.graph.document_html()?)
        } else {
            self.graph.get_asset(path)?
        };
        let personalized = asset.as_ref().filter(|asset| {
            index
                && asset
                    .bytes
                    .as_bytes()
                    .strip_prefix(PREFERENCES_TAG.as_bytes())
                    .is_some_and(|rest| rest.starts_with(b" "))
        });
        let suffix = personalized.map(|asset| {
            asset
                .bytes
                .clone()
                .into_bytes()
                .slice(PREFERENCES_TAG.len()..)
        });
        let mut resp = http_asset_response(asset, &parts.headers, &origin)?;
        if let Some(suffix) = suffix
            && let Some(settings) = self.context.lookup_local::<SettingsAccessContract>()
            && let Ok(snapshot) = settings.read("rsi.client").await
        {
            let tag = bytes::Bytes::from(preferences_tag(&snapshot));
            resp.headers_mut().insert(
                http::header::CACHE_CONTROL,
                http::HeaderValue::from_static("private, no-cache"),
            );
            resp.headers_mut().insert(
                http::header::CONTENT_LENGTH,
                (tag.len() + suffix.len()).into(),
            );
            if parts.method != Method::HEAD {
                *resp.body_mut() =
                    application_body_stream(futures_util::stream::iter([Ok(tag), Ok(suffix)]));
            }
        }
        if parts.method == Method::HEAD {
            *resp.body_mut() = application_body_empty();
        }
        Ok(resp)
    }

    fn prepare_websocket(
        &self,
        context: &ApplicationRequestContext,
        parts: &http::request::Parts,
    ) -> Result<HeaderMap> {
        let path = parts.uri.path();
        if (path == "/plugins-http" || path.starts_with("/plugins-http/"))
            && let Some(ingress) = self.context.lookup_local::<PluginHttpIngressContract>()
        {
            return ingress.prepare_websocket(context, parts);
        }
        Err(ApiError::Invalid(
            "unsupported application WebSocket route".into(),
        ))
    }

    async fn handle_websocket(
        &self,
        context: ApplicationRequestContext,
        parts: http::request::Parts,
        socket: ApplicationWebSocket,
    ) {
        let path = parts.uri.path();
        if (path == "/plugins-http" || path.starts_with("/plugins-http/"))
            && let Some(ingress) = self.context.lookup_local::<PluginHttpIngressContract>()
        {
            ingress.handle_websocket(context, parts, socket).await;
        }
    }
}
