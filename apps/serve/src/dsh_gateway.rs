//! Native in-process DeepSeek Harness `0.2.3-alpha.3` HTTP + WebSocket application gateway (`0` `node.exe` hops).

pub(crate) mod boot_graph;
pub(crate) mod controllers;
pub(crate) mod history;
pub(crate) mod mux;
pub(crate) mod workspace_files;

use async_trait::async_trait;
use boot_graph::BootAssets;
use bytes::Bytes;
use controllers::{GatewayControllers, GatewayStreamOpener, SidecarPluginBridge};
use history::SessionHistoryRuntime;
use http::{HeaderMap, Method, Response, StatusCode, header};
use mux::{EventHub, RemoteError, random_uuid_v4, serve_remote_mux};
use rsi_agent_store_protocol::SessionStoreContract;
use rsi_agent_turn_protocol::SessionProjectionsContract;
use rsi_ai_protocol::LanguageModelsContract;
use rsi_api_http::{
    ApplicationBody, ApplicationHandler, ApplicationRequestBody, ApplicationRequestContext,
    ApplicationWebSocket, application_body_bytes, application_body_empty,
};
use rsi_api_protocol::ApiDispatchContract;
use rsi_execution::ExecutionResolverContract;
use rsi_host::HostPaths;
use rsi_meta::Context;
use rsi_navigation::NavigationContract;
use rsi_session_protocol::{AgentSettingsContract, SessionIngressContract};
use rsi_workspace_protocol::WorkspaceIngressContract;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};
use tokio_util::sync::CancellationToken;
use workspace_files::WorkspaceFileRuntime;

const MAX_JSON_RPC_BYTES: usize = 8 * 1024 * 1024;
const MAX_UPLOAD_BODY_BYTES: usize = 32 * 1024 * 1024;

/// Preserves the authenticated device, revocation lifetime, shared browser principal, and owner flag.
#[derive(Clone, Debug)]
pub(crate) struct GatewayCaller {
    pub actual_device: rsi_api_protocol::AuthenticatedDevice,
    pub domain_principal: rsi_api_protocol::DeviceId,
    pub is_owner: bool,
    pub retired: CancellationToken,
}

impl GatewayCaller {
    pub fn from_context(context: &ApplicationRequestContext) -> Self {
        Self {
            actual_device: context.device.clone(),
            domain_principal: context.domain_principal.clone(),
            is_owner: context.is_owner,
            retired: context.retired.clone(),
        }
    }

    pub fn actual_origin(&self) -> rsi_api_protocol::CallOrigin {
        rsi_api_protocol::CallOrigin::Device(self.actual_device.clone())
    }

    pub fn domain_origin(&self) -> rsi_api_protocol::CallOrigin {
        let mut device = self.actual_device.clone();
        device.id = self.domain_principal.clone();
        rsi_api_protocol::CallOrigin::Device(device)
    }
}

/// Zero-hop native Rust DSH `0.2.3-alpha.3` workbench & Typert RPC gateway.
#[derive(Debug)]
pub(crate) struct DshGateway {
    boot_assets: Option<Arc<BootAssets>>,
    event_hub: Arc<EventHub>,
    workspace_files: Arc<WorkspaceFileRuntime>,
    history: Arc<SessionHistoryRuntime>,
    controllers: Arc<GatewayControllers>,
    opener: Arc<GatewayStreamOpener>,
}

impl DshGateway {
    /// Builds an in-process `DshGateway` from the resident Host context and explicit workbench sources.
    pub fn try_new(
        context: &Context,
        paths: &HostPaths,
        web_assets_dir: Option<&Path>,
        explicit_dsh_roots: &[PathBuf],
        retained_leases: Vec<Arc<rsi_packages::PackageLease>>,
        lifetime: CancellationToken,
    ) -> Result<Arc<Self>, String> {
        let ingress = context
            .lookup_local::<SessionIngressContract>()
            .ok_or_else(|| "missing SessionIngressContract".to_owned())?;
        let store = context
            .lookup_local::<SessionStoreContract>()
            .ok_or_else(|| "missing SessionStoreContract".to_owned())?;
        let projections = context
            .lookup_local::<SessionProjectionsContract>()
            .ok_or_else(|| "missing SessionProjectionsContract".to_owned())?;
        let workspaces = context
            .lookup_local::<WorkspaceIngressContract>()
            .ok_or_else(|| "missing WorkspaceIngressContract".to_owned())?;
        let navigation = context
            .lookup_local::<NavigationContract>()
            .ok_or_else(|| "missing NavigationContract".to_owned())?;
        let dispatch = context
            .lookup_local::<ApiDispatchContract>()
            .ok_or_else(|| "missing ApiDispatchContract".to_owned())?;
        let execution_resolver = context.lookup_local::<ExecutionResolverContract>();
        let models = context.lookup_local::<LanguageModelsContract>();
        let defaults = context.lookup_local::<AgentSettingsContract>();

        let boot_assets =
            BootAssets::load_from_sources(explicit_dsh_roots, web_assets_dir, retained_leases)?;

        let host_home = dirs::home_dir()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| paths.state().to_path_buf())
            .to_string_lossy()
            .into_owned();
        let default_cwd = std::env::current_dir()
            .or_else(|_| dirs::home_dir().ok_or(()))
            .unwrap_or_else(|()| paths.state().to_path_buf());

        let event_hub = EventHub::new(host_home.clone());
        let workspace_files = WorkspaceFileRuntime::new(
            context.clone(),
            paths.data().join("attachments"),
            host_home,
            ingress.clone(),
            execution_resolver,
        );
        let history = SessionHistoryRuntime::new(
            ingress.clone(),
            store,
            projections,
            workspaces.clone(),
            navigation.clone(),
            defaults.clone(),
            dispatch,
            event_hub.clone(),
            workspace_files.clone(),
            lifetime,
        );
        let controllers = GatewayControllers::new(
            context.clone(),
            paths.config().join("settings.json"),
            boot_assets.clone(),
            event_hub.clone(),
            workspace_files.clone(),
            history.clone(),
            ingress,
            workspaces,
            navigation,
            models,
            defaults,
            default_cwd,
        );
        let opener = Arc::new(GatewayStreamOpener(controllers.clone()));

        Ok(Arc::new(Self {
            boot_assets,
            event_hub,
            workspace_files,
            history,
            controllers,
            opener,
        }))
    }

    pub fn has_boot_assets(&self) -> bool {
        self.boot_assets.is_some()
    }

    pub fn set_sidecar(&self, bridge: Option<Weak<dyn SidecarPluginBridge>>) {
        self.controllers.set_sidecar(bridge);
    }

    pub fn set_profile_dir(&self, dir: std::path::PathBuf) {
        self.controllers.set_profile_dir(dir);
    }

    pub fn route_prefixes() -> Vec<String> {
        vec![
            "/document".into(),
            "/api".into(),
            "/plugins".into(),
            "/assets".into(),
            "/rsi-brand".into(),
            "/open-in-app".into(),
        ]
    }
}

#[async_trait]
impl ApplicationHandler for DshGateway {
    #[allow(clippy::too_many_lines)]
    async fn handle_http(
        &self,
        context: ApplicationRequestContext,
        parts: http::request::Parts,
        body: ApplicationRequestBody,
    ) -> rsi_api_protocol::Result<Response<ApplicationBody>> {
        let method = parts.method;
        let uri = parts.uri;
        let headers = parts.headers;
        let raw_path = uri.path();
        let query = uri.query();
        let normalized_path = normalize_gateway_path(raw_path);
        let caller = GatewayCaller::from_context(&context);
        let domain_caller = caller.domain_origin();

        // 1. Named HTTP routes under `/api/*` and `/open-in-app/*`
        if normalized_path == "/api/file" {
            return Ok(self.workspace_files.serve_api_file(&method, query));
        }
        if normalized_path == "/api/session/uploadFileBinary" {
            let Ok(bytes) = body.collect_bytes(MAX_UPLOAD_BODY_BYTES).await else {
                return Ok(plain_error(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "upload exceeds limit",
                ));
            };
            return Ok(self
                .workspace_files
                .handle_upload_http(&method, query, &headers, bytes)
                .await);
        }
        if normalized_path == "/api/changes.summary" && method == Method::GET {
            return Ok(self.history.serve_changes_summary(&domain_caller, query).await);
        }
        if normalized_path == "/api/changes.diff" && method == Method::GET {
            return Ok(self.history.serve_changes_diff(&domain_caller, query).await);
        }
        if (normalized_path == "/api/changes.open" || normalized_path == "/api/present.open")
            && (method == Method::GET || method == Method::POST)
        {
            return Ok(self
                .history
                .serve_present_or_changes_open(
                    &domain_caller,
                    caller.is_owner,
                    &method,
                    normalized_path,
                    query,
                )
                .await);
        }
        if normalized_path == "/api/present.host" && method == Method::GET {
            return Ok(SessionHistoryRuntime::serve_present_host());
        }
        if normalized_path == "/api/session.markdown"
            && (method == Method::GET || method == Method::HEAD)
        {
            return Ok(self
                .history
                .serve_session_markdown(&domain_caller, &method, query)
                .await);
        }
        if normalized_path == "/api/session.export"
            && (method == Method::GET || method == Method::HEAD)
        {
            return Ok(self
                .history
                .serve_session_export_zip(&domain_caller, &method, query)
                .await);
        }
        if normalized_path.starts_with("/open-in-app/") {
            if method == Method::POST && !caller.is_owner {
                return Ok(plain_error(
                    StatusCode::FORBIDDEN,
                    "Host desktop open requires owner device.",
                ));
            }
            let bytes = body
                .collect_bytes(64 * 1024)
                .await
                .unwrap_or_else(|_| Bytes::new());
            return Ok(workspace_files::serve_open_in_app(
                &method,
                normalized_path,
                query,
                &bytes,
            )
            .await);
        }

        // 2. Typert unary RPCs (`POST /api/<endpoint>`)
        if method == Method::POST
            && let Some(endpoint) = normalized_path.strip_prefix("/api/")
        {
            let Ok(raw_body) = body.collect_bytes(MAX_JSON_RPC_BYTES).await else {
                return Ok(rpc_error_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "",
                    &RemoteError::bad_request("request body exceeds limit"),
                ));
            };
            let Ok(envelope) = serde_json::from_slice::<Value>(&raw_body) else {
                return Ok(rpc_error_response(
                    StatusCode::BAD_REQUEST,
                    "",
                    &RemoteError::bad_request("invalid JSON RPC request"),
                ));
            };
            let rpc_id = envelope
                .get("rpcId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();

            if endpoint == "$events/result" {
                let payload = envelope.get("payload").cloned().unwrap_or_else(|| json!({}));
                return Ok(match self.event_hub.settle_event_result(&payload) {
                    Ok(val) => rpc_ok_json_response(&rpc_id, val),
                    Err(err) => rpc_error_response(StatusCode::OK, &rpc_id, &err),
                });
            }

            let args_val = extract_rpc_args(&envelope);
            return Ok(match self
                .controllers
                .dispatch_unary(endpoint, &args_val, &caller, context.retired)
                .await
            {
                Ok((val, None)) => rpc_ok_json_response(&rpc_id, val),
                Ok((mut val, Some(binary_part))) => {
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("data".into(), Value::Null);
                    }
                    rpc_ok_multipart_bytes_response(&rpc_id, val, &binary_part)
                }
                Err(err) => rpc_error_response(StatusCode::OK, &rpc_id, &err),
            });
        }

        // 3. Static HTML / JS combo / CSS / sourcemaps / brand assets (`GET` / `HEAD`)
        if let Some(boot) = &self.boot_assets {
            return Ok(boot
                .serve_http(&method, normalized_path, query, &headers)
                .unwrap_or_else(|| plain_error(StatusCode::NOT_FOUND, "not found")));
        }

        Ok(plain_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "DSH web runtime assets are not installed in this Host.",
        ))
    }

    fn prepare_websocket(
        &self,
        _context: &ApplicationRequestContext,
        parts: &http::request::Parts,
    ) -> rsi_api_protocol::Result<HeaderMap> {
        let normalized = normalize_gateway_path(parts.uri.path());
        if normalized == "/api/remote.mux" {
            Ok(HeaderMap::new())
        } else {
            Err(rsi_api_protocol::ApiError::Invalid(
                "unsupported application WebSocket route".into(),
            ))
        }
    }

    async fn handle_websocket(
        &self,
        context: ApplicationRequestContext,
        parts: http::request::Parts,
        socket: ApplicationWebSocket,
    ) {
        let normalized = normalize_gateway_path(parts.uri.path());
        if normalized == "/api/remote.mux" {
            let caller = GatewayCaller::from_context(&context);
            let opener: Arc<dyn mux::StreamOpener> = self.opener.clone();
            serve_remote_mux(socket, opener, caller, context.retired).await;
        }
    }
}

fn normalize_gateway_path(path: &str) -> &str {
    if path == "/document" || path == "/document/" {
        return "/";
    }
    if let Some(stripped) = path.strip_prefix("/document/") {
        // Keep leading slash without allocating!
        return &path[path.len() - stripped.len() - 1..];
    }
    path
}

fn extract_rpc_args(envelope: &Value) -> Value {
    if let Some(payload) = envelope.get("payload") {
        if let Some(args) = payload.get("args") {
            return args.clone();
        }
        return payload.clone();
    }
    if let Some(args) = envelope.get("args") {
        return args.clone();
    }
    json!({})
}

fn rpc_ok_json_response(rpc_id: &str, value: Value) -> Response<ApplicationBody> {
    let body = serde_json::to_vec(&json!({
        "type": "server-response",
        "rpcId": rpc_id,
        "result": {
            "ok": true,
            "value": value,
        }
    }))
    .unwrap_or_else(|_| b"{}".to_vec());
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::CONTENT_LENGTH, body.len().to_string())
        .body(application_body_bytes(Bytes::from(body)))
        .expect("valid RPC response")
}

fn rpc_ok_multipart_bytes_response(
    rpc_id: &str,
    value_with_null_data: Value,
    binary: &[u8],
) -> Response<ApplicationBody> {
    let boundary = format!("dsh-rpc-{}", random_uuid_v4());
    let metadata = serde_json::to_vec(&json!({
        "type": "server-response",
        "rpcId": rpc_id,
        "result": {
            "ok": true,
            "value": value_with_null_data,
        },
        "attachments": [{
            "path": ["data"],
            "codec": "bytes",
            "part": "bytes-0",
        }]
    }))
    .unwrap_or_else(|_| b"{}".to_vec());

    let mut out = Vec::with_capacity(metadata.len() + binary.len() + 512);
    out.extend_from_slice(b"--");
    out.extend_from_slice(boundary.as_bytes());
    out.extend_from_slice(
        b"\r\nContent-Disposition: form-data; name=\"metadata\"\r\nContent-Type: application/json; charset=utf-8\r\n\r\n",
    );
    out.extend_from_slice(&metadata);
    out.extend_from_slice(b"\r\n--");
    out.extend_from_slice(boundary.as_bytes());
    out.extend_from_slice(
        b"\r\nContent-Disposition: form-data; name=\"bytes-0\"\r\nContent-Type: application/octet-stream\r\n\r\n",
    );
    out.extend_from_slice(binary);
    out.extend_from_slice(b"\r\n--");
    out.extend_from_slice(boundary.as_bytes());
    out.extend_from_slice(b"--\r\n");

    Response::builder()
        .status(StatusCode::OK)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::CONTENT_LENGTH, out.len().to_string())
        .body(application_body_bytes(Bytes::from(out)))
        .expect("valid multipart RPC response")
}

fn rpc_error_response(
    status: StatusCode,
    rpc_id: &str,
    error: &RemoteError,
) -> Response<ApplicationBody> {
    let body = serde_json::to_vec(&json!({
        "type": "server-response",
        "rpcId": rpc_id,
        "result": {
            "ok": false,
            "error": error,
        }
    }))
    .unwrap_or_else(|_| b"{}".to_vec());
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::CONTENT_LENGTH, body.len().to_string())
        .body(application_body_bytes(Bytes::from(body)))
        .expect("valid RPC error response")
}

fn plain_error(status: StatusCode, text: &str) -> Response<ApplicationBody> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(if text.is_empty() {
            application_body_empty()
        } else {
            application_body_bytes(Bytes::from(text.to_owned()))
        })
        .expect("valid plain error response")
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt as _;
    use http_body_util::BodyExt as _;

    #[test]
    fn normalize_gateway_path_strips_document_mount_without_allocating() {
        assert_eq!(normalize_gateway_path("/document"), "/");
        assert_eq!(normalize_gateway_path("/document/"), "/");
        assert_eq!(
            normalize_gateway_path("/document/api/remote.mux"),
            "/api/remote.mux"
        );
        assert_eq!(
            normalize_gateway_path("/document/plugins/_combo/client.js"),
            "/plugins/_combo/client.js"
        );
        assert_eq!(
            normalize_gateway_path("/api/session/create"),
            "/api/session/create"
        );
        assert_eq!(
            normalize_gateway_path("/rsi-brand/logo.svg"),
            "/rsi-brand/logo.svg"
        );
    }

    #[tokio::test]
    async fn multipart_bytes_response_matches_typert_wire_framing() {
        let binary = b"\x89PNG\r\n\x1a\n\x00\x01\x02\x03";
        let resp = rpc_ok_multipart_bytes_response(
            "rpc-42",
            json!({
                "absolutePath": "/tmp/sample.png",
                "bytes": binary.len(),
                "version": "1:12",
                "data": Value::Null,
            }),
            binary,
        );
        assert_eq!(resp.status(), StatusCode::OK);
        let ct = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let boundary = ct
            .strip_prefix("multipart/form-data; boundary=")
            .expect("multipart boundary header");
        let raw = resp.into_body().collect().await.unwrap().to_bytes();
        let raw_slice = raw.as_ref();
        assert!(raw_slice.windows(binary.len()).any(|w| w == binary));
        let as_lossy = String::from_utf8_lossy(raw_slice);
        assert!(as_lossy.contains(&format!("--{boundary}\r\nContent-Disposition: form-data; name=\"metadata\"")));
        assert!(as_lossy.contains("\"rpcId\":\"rpc-42\""));
        assert!(as_lossy.contains("\"path\":[\"data\"]"));
        assert!(as_lossy.contains("\"codec\":\"bytes\""));
        assert!(as_lossy.contains("\"part\":\"bytes-0\""));
        assert!(as_lossy.ends_with(&format!("--{boundary}--\r\n")));
    }

    #[tokio::test]
    async fn event_hub_emits_ready_and_settles_waterfall_roundtrip() {
        let hub = EventHub::new("/tmp/home".into());
        let mut stream = hub
            .open_events_stream(&json!({ "args": {} }))
            .expect("open $events stream");

        let ready = stream.next().await.unwrap().unwrap();
        assert_eq!(ready["type"], "ready");
        let client_id = ready["clientId"]
            .as_str()
            .expect("nonempty clientId")
            .to_owned();
        assert!(!client_id.is_empty());

        let hub_ask = hub.clone();
        let ask_task = tokio::spawn(async move {
            hub_ask
                .ask_waterfall(
                    "session-1",
                    "approval/request",
                    json!({ "requestId": "req-1", "action": "bash" }),
                    CancellationToken::new(),
                )
                .await
        });

        let wf_frame = stream.next().await.unwrap().unwrap();
        assert_eq!(wf_frame["type"], "waterfall");
        assert_eq!(wf_frame["event"], "approval/request");
        assert_eq!(wf_frame["agentId"], "session-1");
        let event_id = wf_frame["eventId"].as_str().unwrap().to_owned();

        let ack = hub
            .settle_event_result(&json!({
                "args": {
                    "clientId": client_id,
                    "eventId": event_id,
                    "outcome": {
                        "kind": "result",
                        "value": "allowed-once",
                    }
                }
            }))
            .expect("settle waterfall");
        assert_eq!(ack, Value::Null);

        let resolved = ask_task.await.unwrap().expect("waterfall reply");
        assert_eq!(resolved, Value::String("allowed-once".into()));
    }

    #[tokio::test]
    async fn boot_assets_compose_synthetic_dsh_web_graph_and_brand_shell() {
        let dir = tempfile::tempdir().unwrap();
        let nm = dir.path().join("node_modules");
        let web_app = nm.join("@deepseek-ai/dsh-web-app");
        let web_frontend = nm.join("@deepseek-ai/dsh-web-frontend");
        let modules_pkg = nm.join("@deepseek-ai/dsh-client-modules");
        let brand_pkg = nm.join("@deepseek-ai/dsh-client-ui-brand-official");

        std::fs::create_dir_all(&web_app).unwrap();
        std::fs::write(
            web_app.join("package.json"),
            r#"{"name":"@deepseek-ai/dsh-web-app","version":"0.2.3-alpha.3"}"#,
        )
        .unwrap();
        std::fs::write(
            web_app.join("cordis.patch.yml"),
            "- id: client-modules\n  name: '@deepseek-ai/dsh-client-modules'\n- id: brand\n  name: '@deepseek-ai/dsh-client-ui-brand-official'\n",
        )
        .unwrap();

        std::fs::create_dir_all(web_frontend.join("dist/assets")).unwrap();
        std::fs::write(
            web_frontend.join("package.json"),
            r#"{"name":"@deepseek-ai/dsh-web-frontend","version":"0.2.3-alpha.3"}"#,
        )
        .unwrap();
        std::fs::write(
            web_frontend.join("dist/index.html"),
            "<!doctype html><html><head><title>DSH</title></head><body><div id=\"root\"></div><script type=\"module\" src=\"/assets/app.js\"></script></body></html>",
        )
        .unwrap();
        std::fs::write(web_frontend.join("dist/assets/app.js"), "console.log('boot');\n").unwrap();

        std::fs::create_dir_all(modules_pkg.join("dist")).unwrap();
        std::fs::write(
            modules_pkg.join("package.json"),
            r#"{"name":"@deepseek-ai/dsh-client-modules","version":"0.2.3-alpha.3","dsh":{"client":{"platform":"web"}},"exports":{"./client":"./dist/client.js"}}"#,
        )
        .unwrap();
        std::fs::write(
            modules_pkg.join("dist/client.js"),
            "window.__ModuleLoader__.load({id:'@deepseek-ai/dsh-client-modules',factory(){return {createClientModuleSystem(){return {}},apply(){}}}});\n",
        )
        .unwrap();

        std::fs::create_dir_all(brand_pkg.join("dist")).unwrap();
        std::fs::write(
            brand_pkg.join("package.json"),
            r#"{"name":"@deepseek-ai/dsh-client-ui-brand-official","version":"0.2.3-alpha.3","dsh":{"client":{"platform":"web"}},"exports":{"./client":"./dist/client.js"}}"#,
        )
        .unwrap();
        std::fs::write(
            brand_pkg.join("dist/client.js"),
            "window.__ModuleLoader__.load({id:'@deepseek-ai/dsh-client-ui-brand-official',factory(){return {name:'brand-official',apply(){}}}});\n",
        )
        .unwrap();

        let boot = BootAssets::load_from_sources(
            &[dir.path().to_path_buf()],
            None,
            Vec::new(),
        )
        .expect("load_from_sources ok")
        .expect("boot assets loaded");

        let graph = boot.current_graph();
        assert_eq!(graph.entries.len(), 2);
        assert!(graph.entries.iter().any(|e| e.id == "@deepseek-ai/dsh-client-modules"));
        assert!(graph.entries.iter().any(|e| e.id == "rsi-dsh-plugin-bridge"));
        assert!(!graph.entries.iter().any(|e| e.id == "@deepseek-ai/dsh-client-ui-brand-official"));
        for batch in &graph.batches {
            assert!(batch.url.len() <= 3072, "combo URL exceeds 3072B: {}", batch.url);
            let full_url = format!("/{}", batch.url);
            let (path, query) = full_url
                .split_once('?')
                .map_or((full_url.as_str(), None), |(p, q)| (p, Some(q)));
            let combo_resp = boot
                .serve_http(&Method::GET, path, query, &HeaderMap::new())
                .expect("combo batch served");
            assert_eq!(combo_resp.status(), StatusCode::OK);
        }

        let index_resp = boot
            .serve_http(&Method::GET, "/", None, &HeaderMap::new())
            .expect("index served");
        assert_eq!(index_resp.status(), StatusCode::OK);
        let html_bytes = index_resp.into_body().collect().await.unwrap().to_bytes();
        let html = std::str::from_utf8(&html_bytes).unwrap();
        assert!(html.contains("window.__ModuleLoader__"));
        assert!(html.contains("__DSH_BOOT__"));
        assert!(html.contains("__DSH_BOOT_READY__"));
        assert!(html.contains("rsi.desktop.bridge"));

        let logo_resp = boot
            .serve_http(&Method::GET, "/rsi-brand/logo.svg", None, &HeaderMap::new())
            .expect("logo served");
        assert_eq!(logo_resp.status(), StatusCode::OK);
        let etag = logo_resp.headers().get(header::ETAG).unwrap().clone();
        let mut inm = HeaderMap::new();
        inm.insert(header::IF_NONE_MATCH, etag);
        let not_mod = boot
            .serve_http(&Method::GET, "/rsi-brand/logo.svg", None, &inm)
            .expect("logo 304");
        assert_eq!(not_mod.status(), StatusCode::NOT_MODIFIED);

        let real_dsh = Path::new("/home/kevinhp/.cache/dsh023a3-release");
        if real_dsh.is_dir() {
            let real_boot = BootAssets::load_from_sources(
                &[real_dsh.to_path_buf()],
                None,
                Vec::new(),
            )
            .expect("real DSH 0.2.3-alpha.3 load ok")
            .expect("real DSH boot assets");
            let real_graph = real_boot.current_graph();
            assert!(real_graph.entries.len() >= 80);
            assert!(real_graph.batches.iter().all(|b| b.url.len() <= 3072));
        }
    }
}
