//! Native Rust `workspaceFiles/*`, `fileReferences/list`, `directoryPicker/*`, `/api/file`,
//! `/api/session/uploadFileBinary`, and `/open-in-app/*` handlers.

use super::mux::{BoxJsonStream, RemoteError, random_uuid_v4};
use async_stream::stream;
use base64::Engine as _;
use bytes::Bytes;
use http::{HeaderMap, Method, Response, StatusCode, header};
use rsi_agent_session_protocol::SessionId;
use rsi_api_http::{ApplicationBody, application_body_bytes, application_body_empty};
use rsi_session_protocol::SessionIngress;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::{BufRead as _, BufReader, Read as _, Seek as _, SeekFrom},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, UNIX_EPOCH},
};

const MAX_PAGE_BYTES: usize = 512 * 1024;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PAGE_LINES: usize = 2000;
const MAX_DIR_ENTRIES: usize = 2000;
const MAX_SEARCH_MATCHES: usize = 200;
const MAX_SEARCH_FILES: usize = 20_000;
const MAX_REF_ENTRIES: usize = 50_000;
const MAX_REF_RESULTS: usize = 20;
const MAX_IMAGE_BYTES: usize = 25 * 1024 * 1024;

const DEFAULT_EXCLUDED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "dist",
    "build",
    "out",
    "coverage",
    "target",
    ".next",
    ".nuxt",
    ".turbo",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".gradle",
];

#[derive(Clone, Debug)]
pub(crate) struct StagedUpload {
    pub kind: StagedUploadKind,
    pub attachment: Value,
    pub bytes: Bytes,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StagedUploadKind {
    File,
    Image,
}

#[derive(Clone, Debug)]
struct FileRefCandidate {
    path: String,
    kind: &'static str,
}

#[derive(Debug)]
struct CachedFileIndex {
    entries: Arc<Vec<FileRefCandidate>>,
}

#[derive(Debug)]
pub(crate) struct WorkspaceFileRuntime {
    host_home: String,
    ingress: Arc<dyn SessionIngress>,
    ref_caches: Mutex<HashMap<PathBuf, CachedFileIndex>>,
    staged_uploads: Mutex<HashMap<String, HashMap<String, StagedUpload>>>,
    attachments_by_id: Mutex<HashMap<String, (Value, Bytes)>>,
}

impl WorkspaceFileRuntime {
    pub fn new(host_home: String, ingress: Arc<dyn SessionIngress>) -> Arc<Self> {
        Arc::new(Self {
            host_home,
            ingress,
            ref_caches: Mutex::new(HashMap::new()),
            staged_uploads: Mutex::new(HashMap::new()),
            attachments_by_id: Mutex::new(HashMap::new()),
        })
    }

    pub fn invalidate_cwd(&self, cwd: &Path) {
        self.ref_caches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(cwd);
    }

    pub async fn resolve_session_cwd(
        &self,
        caller: &rsi_api_protocol::CallOrigin,
        session_id: &str,
    ) -> Result<PathBuf, RemoteError> {
        let sid = SessionId::new(session_id).map_err(|_| {
            RemoteError::new(
                "session/not-found",
                format!("session \"{session_id}\" not found"),
                json!({ "sessionId": session_id }),
            )
        })?;
        let service = self.ingress.scoped(caller.clone());
        match service.read_summary(&sid).await {
            Ok(summary) => {
                if let Some(wd) = summary.working_directory {
                    return Ok(PathBuf::from(wd.coordinates.path()));
                }
                Ok(PathBuf::from(summary.header.canonical_cwd()))
            }
            Err(rsi_session_protocol::SessionError::NotFound(_)) => {
                let handle = service.attach(&sid).await.map_err(|_| {
                    RemoteError::new(
                        "session/not-found",
                        format!("session \"{session_id}\" not found"),
                        json!({ "sessionId": session_id }),
                    )
                })?;
                let header = handle.header().await.map_err(|e| RemoteError::internal(e.to_string()))?;
                Ok(PathBuf::from(header.canonical_cwd()))
            }
            Err(_) => Err(RemoteError::new(
                "session/not-found",
                format!("session \"{session_id}\" not found"),
                json!({ "sessionId": session_id }),
            )),
        }
    }

    pub async fn stat(
        &self,
        caller: &rsi_api_protocol::CallOrigin,
        scope_id: &str,
        raw_path: &str,
    ) -> Result<Value, RemoteError> {
        let root = self.resolve_session_cwd(caller, scope_id).await?;
        let target = resolve_target_path(&root, raw_path, None)?;
        let raw_owned = raw_path.to_owned();
        tokio::task::spawn_blocking(move || stat_regular_or_resolved(&target, &raw_owned))
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?
    }

    pub async fn read_text(
        &self,
        caller: &rsi_api_protocol::CallOrigin,
        scope_id: &str,
        raw_path: &str,
        range: Option<&Value>,
    ) -> Result<Value, RemoteError> {
        let offset = range
            .and_then(|r| r.get("offset"))
            .and_then(Value::as_u64)
            .unwrap_or(1);
        let limit = range
            .and_then(|r| r.get("limit"))
            .and_then(Value::as_u64)
            .unwrap_or(MAX_PAGE_LINES as u64);
        if offset == 0 || limit == 0 || limit > MAX_PAGE_LINES as u64 {
            return Err(RemoteError::bad_request("invalid workspaceFiles/read range"));
        }
        let root = self.resolve_session_cwd(caller, scope_id).await?;
        let target = resolve_target_path(&root, raw_path, None)?;
        let raw_owned = raw_path.to_owned();
        tokio::task::spawn_blocking(move || {
            read_text_window(&target, &raw_owned, offset as usize, limit as usize)
        })
        .await
        .map_err(|e| RemoteError::internal(e.to_string()))?
    }

    pub async fn read_bytes(
        &self,
        caller: &rsi_api_protocol::CallOrigin,
        scope_id: &str,
        raw_path: &str,
        options: Option<&Value>,
    ) -> Result<(Value, Vec<u8>), RemoteError> {
        let base_file = options
            .and_then(|o| o.get("baseFile"))
            .and_then(Value::as_str);
        let range = options.and_then(|o| o.get("range"));
        let root = self.resolve_session_cwd(caller, scope_id).await?;
        let target = resolve_target_path(&root, raw_path, base_file)?;
        let raw_owned = raw_path.to_owned();
        let range_spec = match range {
            None | Some(Value::Null) => None,
            Some(r) => {
                let off = r.get("offset").and_then(Value::as_u64).unwrap_or(0);
                let len = r
                    .get("length")
                    .and_then(Value::as_u64)
                    .unwrap_or(MAX_PAGE_BYTES as u64);
                if len > MAX_PAGE_BYTES as u64 {
                    return Err(RemoteError::new(
                        "workspace-file/too-large",
                        "requested byte window exceeds limit",
                        json!({ "path": raw_path, "limit": MAX_PAGE_BYTES }),
                    ));
                }
                Some((off, len as usize))
            }
        };
        tokio::task::spawn_blocking(move || read_binary_window(&target, &raw_owned, range_spec))
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?
    }

    pub async fn list_dir(
        &self,
        caller: &rsi_api_protocol::CallOrigin,
        scope_id: &str,
        raw_path: Option<&str>,
    ) -> Result<Value, RemoteError> {
        let root = self.resolve_session_cwd(caller, scope_id).await?;
        let requested = raw_path.unwrap_or("");
        let requested_owned = requested.to_owned();
        tokio::task::spawn_blocking(move || list_workspace_directory(&root, &requested_owned))
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?
    }

    pub async fn search(
        &self,
        caller: &rsi_api_protocol::CallOrigin,
        scope_id: &str,
        request: &Value,
    ) -> Result<Value, RemoteError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct SearchReq {
            query: String,
            #[serde(default)]
            excluded_paths: Vec<String>,
            #[serde(default)]
            include_hidden: bool,
            #[serde(default = "default_true")]
            respect_gitignore: bool,
        }
        let parsed: SearchReq = serde_json::from_value(request.clone())
            .map_err(|_| RemoteError::bad_request("invalid workspaceFiles/search request"))?;
        let needle = parsed.query.trim().to_owned();
        if needle.is_empty() {
            return Err(RemoteError::bad_request("search query must not be empty"));
        }
        let root = self.resolve_session_cwd(caller, scope_id).await?;
        tokio::task::spawn_blocking(move || {
            search_workspace_files(
                &root,
                &needle,
                &parsed.excluded_paths,
                parsed.include_hidden,
                parsed.respect_gitignore,
            )
        })
        .await
        .map_err(|e| RemoteError::internal(e.to_string()))?
    }

    pub fn watch_changes(
        self: &Arc<Self>,
        caller: rsi_api_protocol::CallOrigin,
        scope_id: String,
        raw_path: String,
    ) -> BoxJsonStream {
        let this = Arc::clone(self);
        Box::pin(stream! {
            let root = this.resolve_session_cwd(&caller, &scope_id).await?;
            let target = resolve_target_path(&root, &raw_path, None)?;
            let canonical_str = std::fs::canonicalize(&target)
                .unwrap_or_else(|_| target.clone())
                .to_string_lossy()
                .into_owned();
            let mut last_ver = file_or_dir_version(&target);
            yield Ok(json!({ "kind": "ready" }));
            let mut interval = tokio::time::interval(Duration::from_millis(1500));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            interval.tick().await;
            loop {
                interval.tick().await;
                let current_ver = file_or_dir_version(&target);
                if current_ver != last_ver {
                    last_ver.clone_from(&current_ver);
                    let change = match current_ver {
                        Some(ver) => json!({
                            "absolutePath": canonical_str,
                            "version": ver,
                        }),
                        None => json!({
                            "absolutePath": canonical_str,
                            "absent": true,
                        }),
                    };
                    yield Ok(json!({
                        "kind": "change",
                        "change": change,
                    }));
                }
            }
        })
    }

    pub async fn list_file_references(
        &self,
        caller: &rsi_api_protocol::CallOrigin,
        agent_id: &str,
        raw_query: &str,
    ) -> Result<Value, RemoteError> {
        let root = self.resolve_session_cwd(caller, agent_id).await?;
        let query = raw_query.replace('\\', "/");
        if query.is_empty() || query.contains('/') {
            let root_clone = root.clone();
            let items = tokio::task::spawn_blocking(move || {
                list_directory_references(&root_clone, &query)
            })
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?;
            return Ok(candidates_to_json(&items));
        }
        let indexed = if let Some(cached) = self
            .ref_caches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&root)
            .map(|c| Arc::clone(&c.entries))
        {
            cached
        } else {
            let root_scan = root.clone();
            let scanned =
                tokio::task::spawn_blocking(move || Arc::new(scan_workspace_index(&root_scan)))
                    .await
                    .map_err(|e| RemoteError::internal(e.to_string()))?;
            self.ref_caches
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    root,
                    CachedFileIndex {
                        entries: Arc::clone(&scanned),
                    },
                );
            scanned
        };
        let ranked = rank_global_candidates(&indexed, &query, MAX_REF_RESULTS);
        Ok(candidates_to_json(&ranked))
    }

    pub async fn directory_picker_list(&self, raw_path: Option<&str>) -> Result<Value, RemoteError> {
        let home = self.host_home.clone();
        let path_arg = raw_path.filter(|s| !s.is_empty()).map(ToOwned::to_owned);
        tokio::task::spawn_blocking(move || browse_directory_level(path_arg.as_deref(), &home))
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?
    }

    pub async fn directory_picker_create(
        &self,
        raw_parent: &str,
        name: &str,
    ) -> Result<Value, RemoteError> {
        let parent_str = raw_parent.to_owned();
        let name_str = name.to_owned();
        tokio::task::spawn_blocking(move || create_browse_directory(&parent_str, &name_str))
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?
    }

    pub fn stage_upload_bytes(
        &self,
        session_id: &str,
        name: Option<&str>,
        media_type: Option<&str>,
        data: Bytes,
    ) -> Result<Value, RemoteError> {
        if data.len() > MAX_IMAGE_BYTES {
            return Err(RemoteError::new(
                "session/attachment-invalid",
                "upload exceeds byte limit",
                json!({ "reason": "TOO_LARGE" }),
            ));
        }
        let digest = hex::encode(Sha256::digest(&data));
        let receipt_id = random_uuid_v4();
        let attachment_id = digest;
        let clean_name = name
            .and_then(|s| s.rsplit(['/', '\\']).next())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (kind, attachment, reply) = if let Some(mime) = media_type {
            let (width, height) = probe_image_dimensions(&data);
            let mut att = json!({
                "attachmentId": attachment_id,
                "mediaType": mime,
                "bytes": data.len(),
                "width": width,
                "height": height,
            });
            if let Some(n) = clean_name {
                att["name"] = json!(n);
            }
            let out = json!({
                "receiptId": receipt_id,
                "image": att,
            });
            (StagedUploadKind::Image, att, out)
        } else {
            let att = json!({
                "attachmentId": attachment_id,
                "name": clean_name.unwrap_or("attachment"),
                "bytes": data.len(),
            });
            let out = json!({
                "receiptId": receipt_id,
                "file": att,
            });
            (StagedUploadKind::File, att, out)
        };
        self.attachments_by_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(attachment_id, (attachment.clone(), data.clone()));
        self.staged_uploads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(session_id.to_owned())
            .or_default()
            .insert(
                receipt_id,
                StagedUpload {
                    kind,
                    attachment,
                    bytes: data,
                },
            );
        Ok(reply)
    }

    pub fn resolve_staged_upload(&self, session_id: &str, receipt_id: &str) -> Option<StagedUpload> {
        self.staged_uploads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .and_then(|m| m.get(receipt_id).cloned())
    }

    pub fn read_attachment_base64(&self, attachment_req: &Value) -> Result<Value, RemoteError> {
        let id = attachment_req
            .get("attachment")
            .and_then(|a| a.get("attachmentId"))
            .or_else(|| attachment_req.get("attachmentId"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                RemoteError::new(
                    "session/attachment-invalid",
                    "missing attachmentId",
                    json!({ "reason": "INVALID_REFERENCE" }),
                )
            })?;
        let guard = self
            .attachments_by_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((att, bytes)) = guard.get(id) else {
            return Err(RemoteError::new(
                "session/attachment-invalid",
                "attachment not found",
                json!({ "reason": "NOT_FOUND" }),
            ));
        };
        Ok(json!({
            "attachment": att,
            "data": base64::engine::general_purpose::STANDARD.encode(bytes),
        }))
    }

    pub fn serve_api_file(
        &self,
        method: &Method,
        raw_query: Option<&str>,
    ) -> Response<ApplicationBody> {
        let fail = |status: StatusCode, msg: &str| {
            let body = if method == Method::HEAD {
                application_body_empty()
            } else {
                application_body_bytes(Bytes::copy_from_slice(msg.as_bytes()))
            };
            Response::builder()
                .status(status)
                .header("x-content-type-options", "nosniff")
                .header(header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'")
                .header(header::CACHE_CONTROL, "private, no-store")
                .body(body)
                .expect("api/file error response")
        };
        if method != Method::GET && method != Method::HEAD {
            return fail(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        }
        let parsed_url =
            url::Url::parse(&format!("http://localhost/api/file?{}", raw_query.unwrap_or("")));
        let Ok(url) = parsed_url else {
            return fail(StatusCode::BAD_REQUEST, "invalid query");
        };
        let mut path_param = None;
        let mut ver_param = None;
        for (k, v) in url.query_pairs() {
            if k == "path" {
                path_param = Some(v.into_owned());
            } else if k == "v" {
                ver_param = Some(v.into_owned());
            }
        }
        let Some(raw_path) = path_param.filter(|p| !p.is_empty()) else {
            return fail(StatusCode::BAD_REQUEST, "missing path");
        };
        if raw_path.contains('\0') || !is_fully_qualified(Path::new(&raw_path)) {
            return fail(StatusCode::BAD_REQUEST, "absolute path required");
        }
        let target = PathBuf::from(&raw_path);
        let Ok(meta) = std::fs::metadata(&target) else {
            return fail(StatusCode::NOT_FOUND, "not found");
        };
        if !meta.is_file() {
            return fail(StatusCode::FORBIDDEN, "not a regular file");
        }
        if meta.len() > MAX_IMAGE_BYTES as u64 {
            return fail(StatusCode::PAYLOAD_TOO_LARGE, "file exceeds byte limit");
        }
        let version = metadata_version(&meta);
        if ver_param.as_deref() != Some(version.as_str()) {
            let mut redirect_q = url::form_urlencoded::Serializer::new(String::new());
            redirect_q.append_pair("path", &raw_path);
            redirect_q.append_pair("v", &version);
            let location = format!("?{}", redirect_q.finish());
            return Response::builder()
                .status(StatusCode::FOUND)
                .header("x-content-type-options", "nosniff")
                .header(header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'")
                .header(header::CACHE_CONTROL, "private, no-store")
                .header(header::LOCATION, location)
                .body(application_body_empty())
                .expect("302 /api/file redirect");
        }
        let mime = guess_mime(&target);
        if method == Method::HEAD {
            return Response::builder()
                .status(StatusCode::OK)
                .header("x-content-type-options", "nosniff")
                .header(header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'")
                .header(header::CACHE_CONTROL, "private, max-age=31536000, immutable")
                .header(header::CONTENT_TYPE, mime)
                .header(header::CONTENT_LENGTH, meta.len().to_string())
                .body(application_body_empty())
                .expect("HEAD /api/file");
        }
        let Ok(bytes) = std::fs::read(&target) else {
            return fail(StatusCode::NOT_FOUND, "not found");
        };
        Response::builder()
            .status(StatusCode::OK)
            .header("x-content-type-options", "nosniff")
            .header(header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'")
            .header(header::CACHE_CONTROL, "private, max-age=31536000, immutable")
            .header(header::CONTENT_TYPE, mime)
            .header(header::CONTENT_LENGTH, bytes.len().to_string())
            .body(application_body_bytes(Bytes::from(bytes)))
            .expect("GET /api/file")
    }

    pub fn handle_upload_http(
        &self,
        method: &Method,
        raw_query: Option<&str>,
        headers: &HeaderMap,
        body: Bytes,
    ) -> Response<ApplicationBody> {
        if method != Method::POST {
            return Response::builder()
                .status(StatusCode::METHOD_NOT_ALLOWED)
                .header(header::ALLOW, "POST")
                .body(application_body_empty())
                .expect("405 upload");
        }
        let ct = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(';').next())
            .unwrap_or("")
            .trim();
        if !ct.eq_ignore_ascii_case("application/octet-stream") {
            return Response::builder()
                .status(StatusCode::UNSUPPORTED_MEDIA_TYPE)
                .body(application_body_bytes(Bytes::from_static(
                    b"content type must be application/octet-stream",
                )))
                .expect("415 upload");
        }
        let Ok(url) = url::Url::parse(&format!(
            "http://localhost/api/session/uploadFileBinary?{}",
            raw_query.unwrap_or("")
        )) else {
            return Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .body(application_body_bytes(Bytes::from_static(b"invalid query")))
                .expect("400 upload");
        };
        let mut session_id = None;
        let mut name = None;
        let mut media_type = None;
        for (k, v) in url.query_pairs() {
            match k.as_ref() {
                "sessionId" => session_id = Some(v.into_owned()),
                "name" => name = Some(v.into_owned()),
                "mediaType" => media_type = Some(v.into_owned()),
                _ => {}
            }
        }
        let Some(sid) = session_id.filter(|s| !s.is_empty()) else {
            return Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .body(application_body_bytes(Bytes::from_static(
                    b"sessionId is required",
                )))
                .expect("400 missing sessionId");
        };
        let envelope = match self.stage_upload_bytes(
            &sid,
            name.as_deref(),
            media_type.as_deref(),
            body,
        ) {
            Ok(val) => json!({ "ok": true, "value": val }),
            Err(err) => json!({ "ok": false, "error": err }),
        };
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
            .header(header::CACHE_CONTROL, "no-store")
            .body(application_body_bytes(Bytes::from(envelope.to_string())))
            .expect("200 upload response")
    }
}

const fn default_true() -> bool {
    true
}

fn resolve_target_path(
    workspace_root: &Path,
    raw_path: &str,
    base_file: Option<&str>,
) -> Result<PathBuf, RemoteError> {
    if raw_path.is_empty() || raw_path.contains('\0') {
        return Err(RemoteError::bad_request("non-empty file path is required"));
    }
    let candidate = Path::new(raw_path);
    if candidate.is_absolute() {
        return Ok(candidate.to_path_buf());
    }
    if let Some(base) = base_file.filter(|s| !s.is_empty()) {
        let base_resolved = if Path::new(base).is_absolute() {
            PathBuf::from(base)
        } else {
            workspace_root.join(base)
        };
        if let Some(parent) = base_resolved.parent() {
            return Ok(parent.join(candidate));
        }
    }
    Ok(workspace_root.join(candidate))
}

fn stat_regular_or_resolved(target: &Path, display_path: &str) -> Result<Value, RemoteError> {
    let sym = std::fs::symlink_metadata(target).map_err(|_| {
        RemoteError::new(
            "workspace-file/not-found",
            format!("file not found: {display_path}"),
            json!({ "path": display_path }),
        )
    })?;
    if sym.file_type().is_symlink() {
        return Err(RemoteError::new(
            "workspace-file/not-regular-file",
            "symlinks are not regular files",
            json!({ "path": display_path, "kind": "symlink" }),
        ));
    }
    if sym.is_dir() {
        return Err(RemoteError::new(
            "workspace-file/not-regular-file",
            "path is a directory",
            json!({ "path": display_path, "kind": "directory" }),
        ));
    }
    if !sym.is_file() {
        return Err(RemoteError::new(
            "workspace-file/not-regular-file",
            "path is not a regular file",
            json!({ "path": display_path, "kind": "other" }),
        ));
    }
    let canonical = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    Ok(json!({
        "absolutePath": clean_windows_verbatim(&canonical),
        "version": metadata_version(&sym),
        "bytes": sym.len(),
    }))
}

fn read_text_window(
    target: &Path,
    display_path: &str,
    offset: usize,
    limit: usize,
) -> Result<Value, RemoteError> {
    let stat_val = stat_regular_or_resolved(target, display_path)?;
    let file = std::fs::File::open(target).map_err(|_| {
        RemoteError::new(
            "workspace-file/not-found",
            format!("file not found: {display_path}"),
            json!({ "path": display_path }),
        )
    })?;
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    let mut current_line = 0usize;
    let mut collected: Vec<String> = Vec::new();
    let mut page_bytes = 0usize;
    let eof: bool;

    loop {
        buf.clear();
        let n = reader
            .read_until(b'\n', &mut buf)
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        if n == 0 {
            eof = true;
            break;
        }
        current_line += 1;
        if buf.contains(&0) {
            return Err(RemoteError::new(
                "workspace-file/not-text",
                "file contains NUL bytes",
                json!({ "path": display_path }),
            ));
        }
        let line_str = std::str::from_utf8(&buf).map_err(|_| {
            RemoteError::new(
                "workspace-file/not-text",
                "file is not valid UTF-8",
                json!({ "path": display_path }),
            )
        })?;
        if current_line < offset {
            continue;
        }
        if collected.len() >= limit {
            // There is at least one more line after the page!
            eof = false;
            break;
        }
        let trimmed = line_str
            .strip_suffix("\r\n")
            .or_else(|| line_str.strip_suffix('\n'))
            .unwrap_or(line_str);
        let added_bytes = trimmed.len() + usize::from(!collected.is_empty());
        if page_bytes + added_bytes > MAX_PAGE_BYTES {
            return Err(RemoteError::new(
                "workspace-file/too-large",
                "requested page exceeds byte cap",
                json!({ "path": display_path, "limit": MAX_PAGE_BYTES }),
            ));
        }
        page_bytes += added_bytes;
        collected.push(trimmed.to_owned());
    }

    let mut out = stat_val;
    out["offset"] = json!(offset);
    out["lines"] = json!(collected.len());
    out["text"] = json!(collected.join("\n"));
    out["eof"] = json!(eof);
    Ok(out)
}

fn read_binary_window(
    target: &Path,
    display_path: &str,
    range: Option<(u64, usize)>,
) -> Result<(Value, Vec<u8>), RemoteError> {
    let stat_val = stat_regular_or_resolved(target, display_path)?;
    let total_bytes = stat_val["bytes"].as_u64().unwrap_or(0);
    if range.is_none() && total_bytes > MAX_FILE_BYTES {
        return Err(RemoteError::new(
            "workspace-file/too-large",
            "complete file exceeds byte cap",
            json!({ "path": display_path, "limit": MAX_FILE_BYTES }),
        ));
    }
    let mut file = std::fs::File::open(target).map_err(|_| {
        RemoteError::new(
            "workspace-file/not-found",
            format!("file not found: {display_path}"),
            json!({ "path": display_path }),
        )
    })?;
    let (offset, max_to_read) = match range {
        Some((off, len)) => (off, len),
        None => (0, total_bytes as usize),
    };
    let mut data = Vec::new();
    let eof = if offset >= total_bytes {
        true
    } else {
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        let to_read = ((total_bytes - offset) as usize).min(max_to_read);
        data.reserve(to_read);
        file.take(to_read as u64)
            .read_to_end(&mut data)
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        offset + (data.len() as u64) >= total_bytes
    };
    let mut out = stat_val;
    out["offset"] = json!(offset);
    out["data"] = Value::Null;
    out["eof"] = json!(eof);
    Ok((out, data))
}

fn list_workspace_directory(root: &Path, requested: &str) -> Result<Value, RemoteError> {
    if requested.contains('\0') {
        return Err(RemoteError::bad_request("invalid directory path"));
    }
    let canonical_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let candidate = if requested.is_empty() {
        canonical_root.clone()
    } else if Path::new(requested).is_absolute() {
        PathBuf::from(requested)
    } else {
        canonical_root.join(requested)
    };
    let sym = std::fs::symlink_metadata(&candidate).map_err(|_| {
        RemoteError::new(
            "workspace-file/not-found",
            format!("directory not found: {requested}"),
            json!({ "path": requested }),
        )
    })?;
    let resolved = std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
    if !resolved.is_dir() {
        let kind = if sym.file_type().is_symlink() {
            "symlink"
        } else if resolved.is_file() {
            "file"
        } else {
            "other"
        };
        return Err(RemoteError::new(
            "workspace-file/not-directory",
            "path is not a directory",
            json!({ "path": requested, "kind": kind }),
        ));
    }
    let rel_display = if let Ok(rel) = resolved.strip_prefix(&canonical_root) {
        to_slash_path(rel)
    } else {
        return Err(RemoteError::new(
            "workspace-file/outside-workspace",
            "directory resolves outside workspace root",
            json!({ "path": requested }),
        ));
    };

    let read_dir = std::fs::read_dir(&resolved).map_err(|e| RemoteError::internal(e.to_string()))?;
    let mut rows = Vec::new();
    for item in read_dir.flatten() {
        let Some(name) = item.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        let entry_path = item.path();
        let (kind, size) = match std::fs::metadata(&entry_path) {
            Ok(m) if m.is_file() => ("file", Some(m.len())),
            Ok(m) if m.is_dir() => ("directory", None),
            _ => ("other", None),
        };
        rows.push((name, kind, size));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    let truncated = rows.len() > MAX_DIR_ENTRIES;
    let entries: Vec<Value> = rows
        .into_iter()
        .take(MAX_DIR_ENTRIES)
        .map(|(name, kind, size)| {
            let mut obj = json!({ "name": name, "type": kind });
            if let Some(sz) = size {
                obj["size"] = json!(sz);
            }
            obj
        })
        .collect();
    Ok(json!({
        "path": rel_display,
        "entries": entries,
        "truncated": truncated,
    }))
}

fn search_workspace_files(
    root: &Path,
    query: &str,
    excluded_paths: &[String],
    include_hidden: bool,
    respect_gitignore: bool,
) -> Result<Value, RemoteError> {
    let needle = query.to_ascii_lowercase();
    let match_full_path = needle.contains('/');
    let mut excluded_names = BTreeSet::from([".git".to_owned()]);
    if respect_gitignore {
        excluded_names.extend(["node_modules".to_owned(), "target".to_owned()]);
    }
    let mut excluded_rel_paths = BTreeSet::new();
    for ex in excluded_paths {
        let norm = ex.trim_matches('/').replace('\\', "/");
        if norm.is_empty() {
            continue;
        }
        if norm.contains('/') {
            excluded_rel_paths.insert(norm);
        } else {
            excluded_names.insert(norm);
        }
    }

    let mut queue = vec![(root.to_path_buf(), String::new())];
    let mut scanned_files = 0usize;
    let mut incomplete = false;
    let mut matched: BTreeMap<String, &'static str> = BTreeMap::new();

    let mut cursor = 0usize;
    while cursor < queue.len() {
        let (abs_dir, rel_dir) = queue[cursor].clone();
        cursor += 1;
        let Ok(rd) = std::fs::read_dir(&abs_dir) else {
            continue;
        };
        let mut children: Vec<_> = rd.flatten().collect();
        children.sort_by_key(std::fs::DirEntry::file_name);
        for child in children {
            let fname = child.file_name();
            let Some(name) = fname.to_str() else {
                continue;
            };
            if !include_hidden && name.starts_with('.') {
                continue;
            }
            if excluded_names.contains(name) {
                continue;
            }
            let rel_path = if rel_dir.is_empty() {
                name.to_owned()
            } else {
                format!("{rel_dir}/{name}")
            };
            if excluded_rel_paths.contains(&rel_path) {
                continue;
            }
            let Ok(ft) = child.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                let hay = if match_full_path {
                    rel_path.to_ascii_lowercase()
                } else {
                    name.to_ascii_lowercase()
                };
                if hay.contains(&needle) {
                    matched.insert(rel_path.clone(), "directory");
                }
                queue.push((child.path(), rel_path));
            } else if ft.is_file() {
                scanned_files += 1;
                let hay = if match_full_path {
                    rel_path.to_ascii_lowercase()
                } else {
                    name.to_ascii_lowercase()
                };
                if hay.contains(&needle) {
                    matched.insert(rel_path.clone(), "file");
                }
                // Also infer matching ancestor directories.
                if let Some((parent, _)) = rel_path.rsplit_once('/') {
                    let mut anc = parent;
                    loop {
                        let anc_hay = if match_full_path {
                            anc.to_ascii_lowercase()
                        } else {
                            anc.rsplit('/').next().unwrap_or(anc).to_ascii_lowercase()
                        };
                        if anc_hay.contains(&needle) {
                            matched.entry(anc.to_owned()).or_insert("directory");
                        }
                        match anc.rsplit_once('/') {
                            Some((next_anc, _)) => anc = next_anc,
                            None => break,
                        }
                    }
                }
                if scanned_files >= MAX_SEARCH_FILES {
                    incomplete = true;
                    break;
                }
            }
        }
        if incomplete {
            break;
        }
    }

    let mut sorted: Vec<(String, &'static str)> = matched.into_iter().collect();
    sorted.sort_by(|a, b| {
        let depth_a = a.0.bytes().filter(|&c| c == b'/').count();
        let depth_b = b.0.bytes().filter(|&c| c == b'/').count();
        depth_a.cmp(&depth_b).then_with(|| a.0.cmp(&b.0))
    });
    let truncated = sorted.len() > MAX_SEARCH_MATCHES;
    let items: Vec<Value> = sorted
        .into_iter()
        .take(MAX_SEARCH_MATCHES)
        .map(|(path, kind)| json!({ "path": path, "type": kind }))
        .collect();
    Ok(json!({
        "matches": items,
        "truncated": truncated,
        "incomplete": incomplete,
    }))
}

fn scan_workspace_index(root: &Path) -> Vec<FileRefCandidate> {
    let excluded: BTreeSet<&str> = DEFAULT_EXCLUDED_DIRS.iter().copied().collect();
    let mut indexed = Vec::new();
    let mut dirs = vec![(root.to_path_buf(), String::new())];
    let mut cursor = 0usize;
    while cursor < dirs.len() && indexed.len() < MAX_REF_ENTRIES {
        let (abs_dir, rel_dir) = dirs[cursor].clone();
        cursor += 1;
        let Ok(rd) = std::fs::read_dir(&abs_dir) else {
            continue;
        };
        let mut entries: Vec<_> = rd
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_owned();
                let ft = e.file_type().ok()?;
                Some((name, e.path(), ft))
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, path, ft) in entries {
            if ft.is_symlink() {
                continue;
            }
            let rel = if rel_dir.is_empty() {
                name.clone()
            } else {
                format!("{rel_dir}/{name}")
            };
            if ft.is_dir() {
                if excluded.contains(name.as_str()) {
                    continue;
                }
                indexed.push(FileRefCandidate {
                    path: rel.clone(),
                    kind: "directory",
                });
                dirs.push((path, rel));
            } else if ft.is_file() {
                indexed.push(FileRefCandidate {
                    path: rel,
                    kind: "file",
                });
            }
            if indexed.len() >= MAX_REF_ENTRIES {
                break;
            }
        }
    }
    indexed
}

fn list_directory_references(root: &Path, query: &str) -> Vec<FileRefCandidate> {
    let excluded: BTreeSet<&str> = DEFAULT_EXCLUDED_DIRS.iter().copied().collect();
    let (display_dir, fragment) = match query.rfind('/') {
        Some(slash) => (&query[..=slash], &query[slash + 1..]),
        None => ("", ""),
    };
    if display_dir
        .split('/')
        .any(|seg| !seg.is_empty() && excluded.contains(seg))
    {
        return Vec::new();
    }
    let Some(abs_dir) = resolve_safe_subdir(root, display_dir) else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir(&abs_dir) else {
        return Vec::new();
    };
    let mut entries: Vec<_> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_owned();
            let ft = e.file_type().ok()?;
            Some((name, ft))
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut candidates = Vec::new();
    for (name, ft) in entries {
        if ft.is_symlink() {
            continue;
        }
        if name.starts_with('.') && !fragment.starts_with('.') {
            continue;
        }
        if ft.is_dir() {
            if excluded.contains(name.as_str()) {
                continue;
            }
            candidates.push(FileRefCandidate {
                path: format!("{display_dir}{name}"),
                kind: "directory",
            });
        } else if ft.is_file() {
            candidates.push(FileRefCandidate {
                path: format!("{display_dir}{name}"),
                kind: "file",
            });
        }
    }
    rank_candidates(&candidates, fragment, MAX_REF_RESULTS)
}

fn resolve_safe_subdir(root: &Path, display_dir: &str) -> Option<PathBuf> {
    let mut current = root.to_path_buf();
    for seg in display_dir.split('/').filter(|s| !s.is_empty()) {
        if seg == "." || seg == ".." || seg.contains('\\') {
            return None;
        }
        current.push(seg);
        let sym = std::fs::symlink_metadata(&current).ok()?;
        if sym.file_type().is_symlink() || !sym.is_dir() {
            return None;
        }
    }
    Some(current)
}

fn rank_global_candidates(
    indexed: &[FileRefCandidate],
    query: &str,
    limit: usize,
) -> Vec<FileRefCandidate> {
    let show_hidden = query.starts_with('.') || query.contains("/.");
    let visible: Vec<FileRefCandidate> = indexed
        .iter()
        .filter(|c| show_hidden || !c.path.split('/').any(|s| s.starts_with('.')))
        .cloned()
        .collect();
    rank_candidates(&visible, query, limit)
}

fn rank_candidates(
    candidates: &[FileRefCandidate],
    query: &str,
    limit: usize,
) -> Vec<FileRefCandidate> {
    let mut scored: Vec<(i32, &FileRefCandidate)> = candidates
        .iter()
        .filter_map(|c| score_candidate(c, query).map(|s| (s, c)))
        .collect();
    scored.sort_by(|(sa, ca), (sb, cb)| {
        sb.cmp(sa)
            .then_with(|| kind_rank(ca.kind).cmp(&kind_rank(cb.kind)))
            .then_with(|| {
                if query.is_empty() {
                    std::cmp::Ordering::Equal
                } else {
                    ca.path.len().cmp(&cb.path.len())
                }
            })
            .then_with(|| ca.path.cmp(&cb.path))
    });
    scored
        .into_iter()
        .take(limit)
        .map(|(_, c)| c.clone())
        .collect()
}

fn score_candidate(candidate: &FileRefCandidate, query: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    let path_lower = candidate.path.to_lowercase();
    let name_lower = path_lower
        .rsplit('/')
        .next()
        .unwrap_or(path_lower.as_str());
    let needle = query.to_lowercase();
    let dir_bonus = if candidate.kind == "directory" { 25 } else { 0 };
    if name_lower == needle {
        return Some(1000 + dir_bonus);
    }
    if name_lower.starts_with(&needle) {
        return Some(900 + dir_bonus);
    }
    if name_lower.contains(&needle) {
        return Some(700 + dir_bonus);
    }
    if path_lower.contains(&needle) {
        return Some(500 + dir_bonus);
    }
    subsequence_score(&path_lower, &needle).map(|sub| 300 + sub + dir_bonus)
}

fn subsequence_score(target: &str, query: &str) -> Option<i32> {
    let mut remainder = target;
    let mut gap = 0i32;
    for ch in query.chars() {
        let byte_idx = remainder.find(ch)?;
        gap += remainder[..byte_idx].chars().count() as i32;
        remainder = &remainder[byte_idx + ch.len_utf8()..];
    }
    Some((100 - gap).max(0))
}

fn kind_rank(kind: &str) -> u8 {
    if kind == "directory" { 0 } else { 1 }
}

fn candidates_to_json(items: &[FileRefCandidate]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|c| json!({ "path": c.path, "kind": c.kind }))
            .collect(),
    )
}

fn browse_directory_level(raw_path: Option<&str>, home: &str) -> Result<Value, RemoteError> {
    let target_str = raw_path.unwrap_or(home);
    let target_path = Path::new(target_str);
    if !is_fully_qualified(target_path) {
        return Err(RemoteError::new(
            "directory-picker/unreadable",
            format!("cannot list \"{target_str}\": not a fully qualified path"),
            json!({ "path": target_str }),
        ));
    }
    let rd = std::fs::read_dir(target_path).map_err(|e| {
        RemoteError::new(
            "directory-picker/unreadable",
            format!("cannot list {}: {e}", target_path.display()),
            json!({ "path": target_str }),
        )
    })?;
    let mut dirs = Vec::new();
    for entry in rd.flatten() {
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        let child_path = entry.path();
        if std::fs::metadata(&child_path).is_ok_and(|m| m.is_dir()) {
            dirs.push((name, child_path));
        }
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    let truncated = dirs.len() > 1000;
    let entries: Vec<Value> = dirs
        .into_iter()
        .take(1000)
        .map(|(name, p)| {
            let hidden = name.starts_with('.');
            json!({
                "name": name,
                "path": p.to_string_lossy(),
                "hidden": hidden,
            })
        })
        .collect();
    let normalized_target = target_path.to_string_lossy().into_owned();
    Ok(json!({
        "path": normalized_target,
        "home": home,
        "crumbs": ancestry_crumbs(target_path),
        "entries": entries,
        "truncated": truncated,
    }))
}

fn create_browse_directory(raw_parent: &str, name: &str) -> Result<Value, RemoteError> {
    let parent = Path::new(raw_parent);
    if !is_fully_qualified(parent) {
        return Err(RemoteError::new(
            "directory-picker/create-failed",
            "parent path must be fully qualified",
            json!({ "path": raw_parent }),
        ));
    }
    if name.trim().is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) {
        return Err(RemoteError::bad_request(
            "host.createDirectory requires a single non-blank path segment name",
        ));
    }
    let target = parent.join(name);
    let target_str = target.to_string_lossy().into_owned();
    match std::fs::create_dir(&target) {
        Ok(()) => Ok(Value::String(target_str)),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(RemoteError::new(
            "directory-picker/exists",
            format!("{target_str} already exists"),
            json!({ "path": target_str }),
        )),
        Err(e) => Err(RemoteError::new(
            "directory-picker/create-failed",
            format!("cannot create {target_str}: {e}"),
            json!({ "path": target_str }),
        )),
    }
}

fn ancestry_crumbs(target: &Path) -> Vec<Value> {
    let mut chain = Vec::new();
    let mut cur = Some(target);
    while let Some(p) = cur {
        let p_str = p.to_string_lossy().into_owned();
        let parent = p.parent().filter(|par| *par != p);
        let name = parent
            .and_then(|_| p.file_name())
            .and_then(|n| n.to_str())
            .map_or_else(|| p_str.clone(), ToOwned::to_owned);
        chain.push(json!({
            "name": name,
            "path": p_str,
            "hidden": false,
        }));
        cur = parent;
    }
    chain.reverse();
    chain
}

fn is_fully_qualified(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    #[cfg(windows)]
    {
        matches!(path.components().next(), Some(Component::Prefix(_)))
    }
    #[cfg(not(windows))]
    {
        true
    }
}

fn metadata_version(meta: &std::fs::Metadata) -> String {
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    format!("{mtime_ns}:{}", meta.len())
}

fn file_or_dir_version(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    Some(metadata_version(&meta))
}

fn clean_windows_verbatim(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if let Some(stripped) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{stripped}")
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        stripped.to_owned()
    } else {
        raw.into_owned()
    }
}

fn to_slash_path(rel: &Path) -> String {
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn guess_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "txt" | "md" | "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "toml" | "yaml" | "yml" => {
            "text/plain; charset=utf-8"
        }
        "json" => "application/json; charset=utf-8",
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => "application/octet-stream",
    }
}

pub async fn open_host_path(target: &Path, reveal: bool) -> Result<(), RemoteError> {
    let target_buf = target.to_path_buf();
    tokio::task::spawn_blocking(move || {
        #[cfg(windows)]
        {
            let mut cmd = std::process::Command::new("explorer.exe");
            if reveal {
                cmd.arg(format!("/select,{}", target_buf.display()));
            } else {
                cmd.arg(&target_buf);
            }
            let _ = cmd.spawn();
        }
        #[cfg(target_os = "macos")]
        {
            let mut cmd = std::process::Command::new("open");
            if reveal {
                cmd.arg("-R");
            }
            cmd.arg(&target_buf);
            let _ = cmd.spawn();
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let open_arg = if reveal {
                target_buf.parent().unwrap_or(&target_buf).to_path_buf()
            } else {
                target_buf
            };
            let _ = std::process::Command::new("xdg-open").arg(&open_arg).spawn();
        }
    })
    .await
    .map_err(|e| RemoteError::internal(e.to_string()))
}

pub async fn serve_open_in_app(
    method: &Method,
    normalized_path: &str,
    _query: Option<&str>,
    body: &Bytes,
) -> Response<ApplicationBody> {
    if normalized_path == "/open-in-app/apps" && method == Method::GET {
        let default_app = if cfg!(windows) {
            json!([{ "id": "explorer", "name": "File Explorer" }])
        } else if cfg!(target_os = "macos") {
            json!([{ "id": "finder", "name": "Finder" }])
        } else {
            json!([{ "id": "files", "name": "Files" }])
        };
        let payload = serde_json::to_vec(&json!({ "apps": default_app })).unwrap_or_default();
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
            .header(header::CACHE_CONTROL, "no-store")
            .body(application_body_bytes(Bytes::from(payload)))
            .expect("open-in-app/apps");
    }
    if normalized_path == "/open-in-app/open" && method == Method::POST {
        if let Ok(val) = serde_json::from_slice::<Value>(body)
            && let Some(p) = val.get("path").and_then(Value::as_str)
        {
            let reveal = val.get("reveal").and_then(Value::as_bool).unwrap_or(false);
            let _ = open_host_path(Path::new(p), reveal).await;
        }
        return Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header(header::CACHE_CONTROL, "no-store")
            .body(application_body_empty())
            .expect("open-in-app/open");
    }
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header(header::CACHE_CONTROL, "no-store")
        .body(application_body_empty())
        .expect("open-in-app 404")
}

fn probe_image_dimensions(bytes: &[u8]) -> (u32, u32) {
    // PNG IHDR: 8-byte signature + 4-byte length + b"IHDR" + u32 width + u32 height
    if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]).max(1);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]).max(1);
        return (w, h);
    }
    // GIF87a / GIF89a: 6-byte magic + u16 LE width + u16 LE height
    if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]).max(1) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]).max(1) as u32;
        return (w, h);
    }
    (64, 64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_references_rank_atlas_notes_first_for_at_atlas_query() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("atlas-notes.md"), b"# Atlas\n").unwrap();
        std::fs::write(dir.path().join("README.md"), b"# Readme\n").unwrap();
        std::fs::create_dir_all(dir.path().join("docs")).unwrap();
        std::fs::write(dir.path().join("docs/sub-atlas.txt"), b"x").unwrap();
        std::fs::create_dir_all(dir.path().join("node_modules/atlas")).unwrap();
        std::fs::write(dir.path().join("node_modules/atlas/index.js"), b"").unwrap();

        let indexed = scan_workspace_index(dir.path());
        let ranked = rank_global_candidates(&indexed, "atlas", 20);
        assert!(!ranked.is_empty());
        assert_eq!(ranked[0].path, "atlas-notes.md");
        assert_eq!(ranked[0].kind, "file");
        assert!(ranked.iter().all(|c| !c.path.contains("node_modules")));
    }
}
