//! In-process `WebModuleGraph` (`/document/`) and `/plugins-http` ingress handlers.

use async_trait::async_trait;
use http::{HeaderMap, Method, Response, StatusCode};
use rsi_api_http::{
    ApplicationBody, ApplicationHandler, ApplicationRequestBody, ApplicationRequestContext,
    ApplicationRoutes, ApplicationUpstream, ApplicationWebSocket, application_body_empty,
    http_asset_response,
};
use rsi_api_protocol::{ApiError, ProtocolDescriptor, Result};
use rsi_host::HostPaths;
use rsi_meta::Context;
use rsi_packages::{PackageLease, PackageStore};
use rsi_plugin_host::{PluginHttpIngressContract, PluginWebModulesContract};
use rsi_web_assets::{AssetError, EnabledWebModuleSpec, WebModuleGraph, WorkbenchSource};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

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
    desktop_bridge: ProtocolDescriptor,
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

        let handler = Arc::new(Self {
            context: context.clone(),
            paths: paths.clone(),
            graph: Arc::new(WebModuleGraph::new()),
            desktop_bridge: rsi_desktop_bridge::protocol_descriptor(),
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
        handler
            .graph
            .render_document_html(&handler.desktop_bridge)
            .map_err(|e| format!("render /document/ HTML: {e:?}"))?;
        Ok(Some(handler))
    }

    pub(crate) fn graph_owner(&self) -> (Arc<WebModuleGraph>, ProtocolDescriptor) {
        (Arc::clone(&self.graph), self.desktop_bridge.clone())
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
                self.graph
                    .render_document_html(&self.desktop_bridge)
                    .map_err(|e| format!("render /document/ HTML after refresh: {e:?}"))?;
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
        let exec = self.context.runtime().execution().clone();
        drop(exec.spawn(async move {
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
                    Ok(PublishAttempt::Published(_)) => {
                        let _ = handler.graph.render_document_html(&handler.desktop_bridge);
                        continue;
                    }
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
        }));
    }

    pub(crate) fn references_module_package(&self, package: &str) -> bool {
        if self
            .graph
            .current()
            .is_some_and(|g| g.enabled_module_ids().iter().any(|id| id == package))
        {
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
        let _staging_guard = self.staging_lock.lock().await;
        let candidate_input = match updated_lease {
            Some(lease) => {
                let next = RetainedWorkbenchInput::Package(lease);
                *self
                    .input
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = next.clone();
                next
            }
            None => self
                .input
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        };

        let store_path = self.paths.data().join("packages");
        let enabled_specs = active_enabled_web_modules(&self.context);
        let graph = Arc::clone(&self.graph);
        let desktop_bridge = self.desktop_bridge.clone();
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

            let candidate = match graph.stage_workbench_with_bridge(
                source,
                store.as_ref(),
                &enabled_specs,
                trusted_inline_styles,
                &desktop_bridge,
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
        let asset = if path == "/document/" || path == "/document/index.html" {
            Some(self.graph.render_document_html(&self.desktop_bridge)?)
        } else {
            self.graph.get_asset(path)?
        };
        let mut resp = http_asset_response(asset, &parts.headers, &origin)?;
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
