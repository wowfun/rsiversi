//! In-process `WebModuleGraph` (`/document/`) and `/plugins-http` ingress handler.

use async_trait::async_trait;
use http::{HeaderMap, Method, Response, StatusCode};
use rsi_api_http::{
    ApplicationBody, ApplicationHandler, ApplicationRequestBody, ApplicationRequestContext,
    ApplicationWebSocket, application_body_empty, http_asset_response,
};
use rsi_api_protocol::{ApiError, ProtocolDescriptor, Result};
use rsi_host::HostPaths;
use rsi_meta::Context;
use rsi_packages::{PackageLease, PackageStore};
use rsi_plugin_host::PluginHttpIngressContract;
use rsi_web_assets::{EnabledWebModuleSpec, WebModuleGraph};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Debug)]
pub(crate) struct WorkbenchDocumentHandler {
    context: Context,
    graph: Arc<WebModuleGraph>,
    desktop_bridge: ProtocolDescriptor,
    _retained_leases: Vec<Arc<PackageLease>>,
}

impl WorkbenchDocumentHandler {
    pub(crate) fn route_prefixes() -> Vec<String> {
        vec!["/document".into(), "/plugins-http".into()]
    }

    pub(crate) fn try_new(
        context: &Context,
        paths: &HostPaths,
        assets_dir: Option<&Path>,
        package_lease: Option<Arc<PackageLease>>,
        trusted_inline_styles: bool,
    ) -> std::result::Result<Option<Arc<Self>>, String> {
        let mut retained_leases = Vec::new();
        let tree_bytes = if let Some(dir) = assets_dir
            && dir.join("workbench.tree").is_file()
        {
            fs::read(dir.join("workbench.tree")).map_err(|e| format!("read workbench.tree: {e}"))?
        } else if let Some(parent_tree) = assets_dir
            .and_then(Path::parent)
            .map(|p| p.join("workbench.tree"))
            .filter(|p| p.is_file())
        {
            if let Some(lease) = package_lease {
                retained_leases.push(lease);
            }
            fs::read(&parent_tree).map_err(|e| format!("read package workbench.tree: {e}"))?
        } else if let Some(lease) = package_lease {
            match lease.payload("workbench") {
                Ok(payload) => {
                    let packed = pack_expanded_directory(payload.path())?;
                    retained_leases.push(lease);
                    packed
                }
                Err(_) => return Ok(None),
            }
        } else {
            return Ok(None);
        };

        let store_path = paths.data().join("packages");
        let store = store_path
            .is_dir()
            .then(|| PackageStore::open(&store_path).ok())
            .flatten();
        let enabled_specs: Vec<EnabledWebModuleSpec> = Vec::new();

        let graph = Arc::new(WebModuleGraph::new());
        let desktop_bridge = rsi_desktop_bridge::protocol_descriptor();
        graph
            .stage_candidate(
                &tree_bytes,
                store.as_ref(),
                &enabled_specs,
                trusted_inline_styles,
            )
            .map_err(|e| format!("stage workbench candidate: {e}"))?
            .publish(None)
            .map_err(|e| format!("publish workbench candidate: {e}"))?;

        // Pre-warm the cached `/document/` HTML asset so startup validates UTF-8 + manifest serialization.
        graph
            .render_document_html(&desktop_bridge)
            .map_err(|e| format!("render /document/ HTML: {e:?}"))?;

        Ok(Some(Arc::new(Self {
            context: context.clone(),
            graph,
            desktop_bridge,
            _retained_leases: retained_leases,
        })))
    }
}

fn pack_expanded_directory(root: &Path) -> std::result::Result<Vec<u8>, String> {
    fn collect(
        rel_prefix: &str,
        current: &Path,
        entries: &mut Vec<serde_json::Value>,
        payload: &mut Vec<u8>,
    ) -> std::result::Result<(), String> {
        let mut dir_entries: Vec<(String, PathBuf, fs::Metadata)> = Vec::new();
        for item in
            fs::read_dir(current).map_err(|e| format!("read_dir {}: {e}", current.display()))?
        {
            let item = item.map_err(|e| e.to_string())?;
            let path = item.path();
            let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() {
                return Err("workbench payload cannot contain symlinks".into());
            }
            let name = item
                .file_name()
                .into_string()
                .map_err(|_| "non-UTF-8 workbench path".to_owned())?;
            dir_entries.push((name, path, meta));
        }
        dir_entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, path, meta) in dir_entries {
            let rel = if rel_prefix.is_empty() {
                name
            } else {
                format!("{rel_prefix}/{name}")
            };
            if meta.is_dir() {
                collect(&rel, &path, entries, payload)?;
            } else if meta.is_file() {
                let bytes = fs::read(&path).map_err(|e| e.to_string())?;
                let digest = hex::encode(Sha256::digest(&bytes));
                entries.push(json!({
                    "path": rel,
                    "bytes": bytes.len(),
                    "digest": digest,
                    "executable": false,
                }));
                payload.extend_from_slice(&bytes);
            }
        }
        Ok(())
    }

    let mut entries = Vec::new();
    let mut payload = Vec::new();
    collect("", root, &mut entries, &mut payload)?;
    let header_bytes =
        serde_json::to_vec(&json!({ "format": 1, "files": entries })).map_err(|e| e.to_string())?;
    let header_len = u32::try_from(header_bytes.len()).map_err(|_| "workbench header overflow")?;
    let mut out = Vec::with_capacity(12 + header_bytes.len() + payload.len());
    out.extend_from_slice(b"RSITREE1");
    out.extend_from_slice(&header_len.to_le_bytes());
    out.extend_from_slice(&header_bytes);
    out.extend_from_slice(&payload);
    Ok(out)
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
