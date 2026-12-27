//! In-process `WebModuleGraph` (`/document/`) and `/plugins-http` ingress handlers.

use async_trait::async_trait;
use http::{HeaderMap, Method, Response, StatusCode};
use rsi_api_http::{
    ApplicationBody, ApplicationHandler, ApplicationRequestBody, ApplicationRequestContext,
    ApplicationRoutes, ApplicationUpstream, ApplicationWebSocket, BoundApplicationRoute,
    VerifiedCaller, application_body_empty, application_body_stream, http_asset_response,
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
        Arc,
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
mod tests {
    use super::*;

    #[tokio::test]
    async fn directory_workbench_leaves_an_unused_package_store_untouched() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let paths = HostPaths::new(
            root.join("config"),
            root.join("data"),
            root.join("state"),
            root.join("cache"),
            root.join("tmp"),
        )
        .unwrap();
        let web = root.join("web");
        let packages = paths.data().join("packages");
        rsi_files_native_fs::create_absolute_directory_no_follow(&packages).unwrap();
        fs::create_dir(&web).unwrap();
        let runtime = rsi_meta::Runtime::default();
        let context = runtime.root();
        let start = || {
            WorkbenchDocumentHandler::try_new(
                &context,
                &paths,
                Some(&web),
                None,
                None,
                false,
                CancellationToken::new(),
            )
        };
        assert!(start().await.unwrap().is_none());
        let document = web.join("document");
        fs::write(&document, b"not a directory").unwrap();
        assert!(start().await.is_err());
        fs::remove_file(&document).unwrap();
        fs::create_dir(&document).unwrap();
        fs::write(document.join("index.html"), "<html><head></head></html>").unwrap();
        let handler = start().await.unwrap().unwrap();
        assert!(!handler.refresh(None).await.unwrap());
        let revision = handler.graph.current().unwrap().revision().to_owned();
        fs::rename(&document, web.join("away")).unwrap();
        assert!(handler.refresh(None).await.is_err());
        assert_eq!(handler.graph.current().unwrap().revision(), revision);
        assert!(fs::read_dir(packages).unwrap().next().is_none());
        drop(handler);
        assert!(runtime.shutdown().await.is_clean());
    }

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

#[derive(Debug)]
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
    input: Arc<tokio::sync::Mutex<RetainedWorkbenchInput>>,
    retired: CancellationToken,
    dirty_refresh: AtomicBool,
    retry_running: AtomicBool,
}

fn active_enabled_web_modules(context: &Context) -> (Vec<EnabledWebModuleSpec>, bool) {
    context
        .lookup_local::<PluginWebModulesContract>()
        .map_or_else(
            || (Vec::new(), false),
            |mods| (mods.modules.clone(), mods.trusted_inline_styles),
        )
}

/// Applies the active plugin-host browser inline-style policy to a staged `WebAssetControl`
/// by reconfiguring its immutable `/index.html` bundle policy when it changed.
pub(crate) fn sync_host_inline_styles(context: &Context, assets: &rsi_web_assets::WebAssetControl) {
    let trusted_inline_styles = context
        .lookup_local::<PluginWebModulesContract>()
        .is_some_and(|mods| mods.trusted_inline_styles);
    let _ = assets.reconfigure_inline_styles(trusted_inline_styles);
}

fn plugin_host_settled(status: &rsi_host::ProfileStatus) -> bool {
    !status.observed().iter().any(|node| {
        let matches_host = matches!(
            node.factory(),
            rsi_meta::FactoryIdentity::Linked { plugin, .. }
                | rsi_meta::FactoryIdentity::Native { plugin, .. }
                if plugin.as_str() == rsi_plugin_host::PLUGIN_HOST_ID
        );
        matches_host
            && matches!(
                node.state(),
                rsi_host::ProfileInstanceState::Pending(_)
                    | rsi_host::ProfileInstanceState::Loading
            )
    })
}

/// Waits briefly for an enabled, actively-loading `rsi.plugin.host` leaf to publish its
/// initial `PluginWebModulesContract` / `PluginHttpIngressContract` before exposing a
/// cold-booted Web listener. Returns immediately when `rsi.plugin.host` is already active,
/// disabled, absent, or failed.
pub(crate) async fn wait_for_plugin_host_if_loading(context: &Context) {
    if context.lookup_local::<PluginWebModulesContract>().is_some() {
        return;
    }
    let Some(control) = context.lookup_local::<rsi_host::ProfileControlContract>() else {
        return;
    };
    let mut status = control.subscribe();
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        status.wait_for(plugin_host_settled),
    )
    .await;
}

/// Subscribes to `PluginWebModulesChanged` if registered on `context`, invoking `callback`
/// with the announced `trusted_inline_styles` flag whenever `rsi.plugin.host` publishes or
/// withdraws its browser module and style policy.
pub(crate) fn on_plugin_web_modules_changed<F>(
    context: &Context,
    callback: F,
) -> Option<rsi_meta::LocalEventHandle>
where
    F: Fn(bool) + Send + Sync + 'static,
{
    struct Callback<F>(F);
    impl<F> std::fmt::Debug for Callback<F> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("PluginWebModulesChangedCallback")
        }
    }
    impl<F: Fn(bool) + Send + Sync + 'static>
        rsi_meta::ContainedEmitEventHandler<rsi_plugin_host::PluginWebModulesChanged>
        for Callback<F>
    {
        fn handle(&self, value: &bool) {
            (self.0)(*value);
        }
    }
    context
        .on_contained_emit::<rsi_plugin_host::PluginWebModulesChanged, _>(
            Arc::new(Callback(callback)),
            rsi_meta::LocalEventOptions::default(),
        )
        .ok()
}

pub(crate) fn apply_plugin_web_modules(
    context: &Context,
    assets: Arc<rsi_web_assets::WebAssetControl>,
    workbench: Option<Arc<WorkbenchDocumentHandler>>,
    trusted_inline_styles: bool,
) {
    let _ = assets.reconfigure_inline_styles(trusted_inline_styles);
    let execution = context.runtime().execution();
    let context = context.clone();
    execution.spawn_detached(async move {
        // The event can arrive before activation promotes the new supplies.
        sync_host_inline_styles(&context, &assets);
        if let Some(handler) = workbench {
            let _ = handler.refresh(None).await;
        }
    });
}

fn is_plugin_http_path(path: &str) -> bool {
    path == "/plugins-http" || path.starts_with("/plugins-http/")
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
            input: Arc::new(tokio::sync::Mutex::new(retained_input)),
            retired,
            dirty_refresh: AtomicBool::new(false),
            retry_running: AtomicBool::new(false),
        });
        match handler.stage_and_publish(None).await? {
            PublishAttempt::Absent => return Ok(None),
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
            PublishAttempt::Absent => Err("workbench source disappeared".into()),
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
                    Ok(PublishAttempt::Absent) | Err(_) => {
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
            .0
            .iter()
            .any(|spec| spec.package == package)
    }

    async fn stage_and_publish(
        &self,
        updated_lease: Option<Arc<PackageLease>>,
    ) -> std::result::Result<PublishAttempt, String> {
        let mut input = rsi_counters::observe!(Locking, self.input.clone().lock_owned().await);
        if let Some(lease) = updated_lease {
            *input = RetainedWorkbenchInput::Package(lease);
        }
        let (enabled_specs, plugin_trusted_inline_styles) =
            active_enabled_web_modules(&self.context);
        let store_path = (!enabled_specs.is_empty()).then(|| self.paths.data().join("packages"));
        let graph = Arc::clone(&self.graph);
        let trusted_inline_styles = self.trusted_inline_styles || plugin_trusted_inline_styles;

        tokio::task::spawn_blocking(move || {
            let doc_dir;
            let tree_path;
            let source = match &*input {
                RetainedWorkbenchInput::Package(lease) => WorkbenchSource::LeasedPackage(lease),
                RetainedWorkbenchInput::Directory(dir) => {
                    doc_dir = dir.join("document");
                    if has_entry(&doc_dir)? {
                        WorkbenchSource::Directory(&doc_dir)
                    } else {
                        tree_path = dir.join("workbench.tree");
                        if !has_entry(&tree_path)? {
                            return Ok(PublishAttempt::Absent);
                        }
                        WorkbenchSource::Archive(&tree_path)
                    }
                }
            };
            let store = store_path
                .map(|path| {
                    PackageStore::open(&path)
                        .map_err(|e| format!("open package store {}: {e}", path.display()))
                })
                .transpose()?;
            let previous = graph.current();
            let result = graph
                .stage_workbench(
                    source,
                    store.as_ref(),
                    &enabled_specs,
                    trusted_inline_styles,
                )
                .and_then(|candidate| candidate.publish(previous.as_ref().map(|g| g.revision())));
            match result {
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

// Distinguish absence from a malformed source. The assets owner opens
// the selected entry without following links and checks its type.
fn has_entry(path: &Path) -> std::result::Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!("stat {}: {err}", path.display())),
    }
}

pub(super) fn require_static_document(
    assets: &rsi_web_assets::WebAssetControl,
) -> std::result::Result<(), String> {
    if assets
        .requires_application_document()
        .map_err(|err| err.to_string())?
    {
        return Err("Web bundle requires verified workbench runtime assets; rebuild or reinstall the web package".into());
    }
    Ok(())
}

enum PublishAttempt {
    Absent,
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
    fn owns_authenticated_prefix(&self, path: &str) -> bool {
        self.context
            .lookup_local::<PluginHttpIngressContract>()
            .is_some_and(|ingress| ingress.owns_authenticated_prefix(path))
    }

    fn bind_public_route(&self, method: &Method, path: &str) -> Option<BoundApplicationRoute> {
        is_plugin_http_path(path)
            .then(|| self.context.lookup_local::<PluginHttpIngressContract>())
            .flatten()
            .and_then(|ingress| ingress.bind_public_route(method, path))
    }

    fn bind_authenticated_route(
        &self,
        caller: &VerifiedCaller,
        method: &Method,
        path: &str,
        upgrade: bool,
    ) -> Result<Option<BoundApplicationRoute>> {
        let Some(ingress) = self.context.lookup_local::<PluginHttpIngressContract>() else {
            return Ok(None);
        };
        if is_plugin_http_path(path) || ingress.owns_authenticated_prefix(path) {
            return ingress.bind_authenticated_route(caller, method, path, upgrade);
        }
        Ok(None)
    }

    async fn handle_http(
        &self,
        context: ApplicationRequestContext,
        parts: http::request::Parts,
        body: ApplicationRequestBody,
    ) -> Result<Response<ApplicationBody>> {
        let path = parts.uri.path();
        if (context.bound_route.is_some() || is_plugin_http_path(path))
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
        if (context.bound_route.is_some() || is_plugin_http_path(path))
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
        if (context.bound_route.is_some() || is_plugin_http_path(path))
            && let Some(ingress) = self.context.lookup_local::<PluginHttpIngressContract>()
        {
            ingress.handle_websocket(context, parts, socket).await;
        }
    }
}

#[async_trait]
impl rsi_api_http::BrowserSessionBootstrap for WorkbenchDocumentHandler {
    async fn bootstrap_data(
        &self,
        identity: rsi_api_http::BootstrapIdentity<'_>,
    ) -> Result<rsi_api_http::BrowserBootstrapData> {
        let preferences =
            if let Some(settings) = self.context.lookup_local::<SettingsAccessContract>() {
                settings.read("rsi.client").await.ok()
            } else {
                None
            };
        let theme = preferences
            .as_ref()
            .and_then(|snapshot| snapshot.value["appearance"]["theme"].as_str());
        let generation = self.graph.current();
        identity.encode(
            preferences.as_ref(),
            generation.as_ref().map(|graph| graph.boot_manifest()),
            theme,
        )
    }
}

#[async_trait]
impl ApplicationHandler for WorkbenchDocumentHandler {
    fn owns_authenticated_prefix(&self, path: &str) -> bool {
        self.context
            .lookup_local::<PluginHttpIngressContract>()
            .is_some_and(|ingress| ingress.owns_authenticated_prefix(path))
    }

    fn bind_public_route(&self, method: &Method, path: &str) -> Option<BoundApplicationRoute> {
        is_plugin_http_path(path)
            .then(|| self.context.lookup_local::<PluginHttpIngressContract>())
            .flatten()
            .and_then(|ingress| ingress.bind_public_route(method, path))
    }

    fn bind_authenticated_route(
        &self,
        caller: &VerifiedCaller,
        method: &Method,
        path: &str,
        upgrade: bool,
    ) -> Result<Option<BoundApplicationRoute>> {
        let Some(ingress) = self.context.lookup_local::<PluginHttpIngressContract>() else {
            return Ok(None);
        };
        if is_plugin_http_path(path) {
            return ingress.bind_authenticated_route(caller, method, path, upgrade);
        }
        let effective_path = path.strip_prefix("/document").unwrap_or(path);
        if ingress.owns_authenticated_prefix(effective_path) {
            return ingress.bind_authenticated_route(caller, method, effective_path, upgrade);
        }
        Ok(None)
    }

    async fn handle_http(
        &self,
        context: ApplicationRequestContext,
        parts: http::request::Parts,
        body: ApplicationRequestBody,
    ) -> Result<Response<ApplicationBody>> {
        let path = parts.uri.path();
        if context.bound_route.is_some() || is_plugin_http_path(path) {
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

        let origin = context
            .public_origin
            .as_deref()
            .ok_or(ApiError::Unavailable)?;
        let index = path == "/document/" || path == "/document/index.html";
        let asset = if index {
            Some(self.graph.document_html()?)
        } else {
            self.graph.get_asset(path).await?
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
        let mut resp = http_asset_response(asset, &parts.headers, origin)?;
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
        if (context.bound_route.is_some() || is_plugin_http_path(path))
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
        if (context.bound_route.is_some() || is_plugin_http_path(path))
            && let Some(ingress) = self.context.lookup_local::<PluginHttpIngressContract>()
        {
            ingress.handle_websocket(context, parts, socket).await;
        }
    }
}
