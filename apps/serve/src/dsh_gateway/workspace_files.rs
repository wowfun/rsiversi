//! Native Rust `workspaceFiles/*`, `fileReferences/list`, `directoryPicker/*`, `/api/file`,
//! `/api/session/uploadFileBinary`, and `/open-in-app/*` handlers.

mod ignore_rules;

use self::ignore_rules::{IgnoreChain, VCS_METADATA_DIRS};
use super::mux::{BoxJsonStream, RemoteError, random_uuid_v4};
use async_stream::stream;
use base64::Engine as _;
use bytes::Bytes;
use http::{HeaderMap, Method, Response, StatusCode, header};
use rsi_agent_session_protocol::SessionId;
use rsi_api_http::{ApplicationBody, application_body_bytes, application_body_empty};
use rsi_execution::{ExecutionCoordinates, ExecutionLease, ExecutionLocation, ExecutionResolver};
use rsi_files_native_fs as native_fs;
use rsi_files_protocol::{
    FileKind, Files, FilesBinding, FilesCaller, FilesError, MAXIMUM_DIRECTORY_PAGE_ENTRIES,
    MAXIMUM_FILE_PAGE_BYTES, PathRead, ReadPage, ReadPath, RelativePath,
};
use rsi_media_protocol::{
    FileReadContract, FileRef, ImageDimensions, ImageImportOptions, ImagePresentation,
    MAXIMUM_IMAGE_DESCRIPTOR_BYTES, MediaContract, MediaError, MediaId, MediaRef,
};
use rsi_meta::Context;
use rsi_session_protocol::SessionIngress;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    cmp::{Ordering, Reverse},
    collections::{BTreeSet, BinaryHeap, HashMap, HashSet},
    io::{Read as _, Seek as _, SeekFrom, Write as _},
    num::NonZeroU32,
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering as AtomicOrdering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio_util::sync::CancellationToken;

const MAX_PAGE_BYTES: usize = 512 * 1024;
const MAX_SCAN_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PAGE_LINES: usize = 2000;
const MAX_DIR_ENTRIES: usize = 2000;
const MAX_DIR_SCAN_ENTRIES: usize = 50_000;
const MAX_SEARCH_MATCHES: usize = 200;
const MAX_SEARCH_FILES: usize = 20_000;
const MAX_SEARCH_ENTRIES: usize = 50_000;
const MAX_CHILDREN_PER_DIR: usize = 4_096;
const MAX_REF_ENTRIES: usize = 50_000;
const MAX_REF_RESULTS: usize = 20;
const MAX_IMAGE_BYTES: usize = 25 * 1024 * 1024;
const MAX_FILE_UPLOAD_BYTES: usize = 32 * 1024 * 1024;
const MAX_CACHED_WORKSPACES: usize = 16;
const MAX_STAMPED_DIRS: usize = 64;
const LARGE_CACHE_TTL: Duration = Duration::from_secs(2);
const MAX_STAGED_SESSIONS: usize = 256;
const MAX_STAGED_PER_SESSION: usize = 64;
const STAGED_UPLOAD_TTL: Duration = Duration::from_secs(30 * 60);
const TEXT_CHUNK_BYTES: usize = 16 * 1024;

static FILE_UPLOAD_TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

const DEFAULT_EXCLUDED_DIRS: &[&str] = &[
    ".git",
    ".svn",
    ".hg",
    ".bzr",
    ".jj",
    ".sl",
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
pub(crate) enum StagedUploadPayload {
    Image {
        media: MediaRef,
        presentation: Option<Box<ImagePresentation>>,
    },
    File {
        file: FileRef,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct StagedUpload {
    pub payload: StagedUploadPayload,
    pub attachment: Value,
    pub staged_at: Instant,
}

#[derive(Clone, Debug)]
struct FileRefCandidate {
    path: String,
    kind: &'static str,
    has_hidden_segment: bool,
}

impl FileRefCandidate {
    fn new(path: String, kind: &'static str) -> Self {
        let has_hidden_segment = path.split('/').any(|seg| seg.starts_with('.'));
        Self {
            path,
            kind,
            has_hidden_segment,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct DirStamp {
    path: PathBuf,
    mtime: Option<SystemTime>,
    entry_count: usize,
}

#[derive(Debug)]
struct CachedFileIndex {
    built_at: Instant,
    dir_stamps: Option<Vec<DirStamp>>,
    entries: Arc<Vec<FileRefCandidate>>,
}

#[derive(Debug)]
enum ResolvedWorkspaceScope {
    Local {
        workspace: PathBuf,
    },
    Remote {
        coordinates: ExecutionCoordinates,
        lease: ExecutionLease,
        files: Arc<dyn Files>,
        caller: FilesCaller,
    },
}

#[derive(Debug)]
pub(crate) struct WorkspaceFileRuntime {
    context: Context,
    attachments_root: PathBuf,
    host_home: String,
    ingress: Arc<dyn SessionIngress>,
    execution_resolver: Option<Arc<dyn ExecutionResolver>>,
    ref_caches: Mutex<HashMap<ExecutionCoordinates, CachedFileIndex>>,
    staged_uploads: Mutex<HashMap<String, HashMap<String, StagedUpload>>>,
}

impl WorkspaceFileRuntime {
    pub fn new(
        context: Context,
        attachments_root: PathBuf,
        host_home: String,
        ingress: Arc<dyn SessionIngress>,
        execution_resolver: Option<Arc<dyn ExecutionResolver>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            context,
            attachments_root,
            host_home,
            ingress,
            execution_resolver,
            ref_caches: Mutex::new(HashMap::new()),
            staged_uploads: Mutex::new(HashMap::new()),
        })
    }

    pub fn invalidate_cwd(&self, cwd: &Path) {
        let canonical = std::fs::canonicalize(cwd).ok();
        let raw_clean = clean_windows_verbatim(cwd);
        let canon_clean = canonical.as_deref().map(clean_windows_verbatim);
        let mut guard = self
            .ref_caches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|coords, _| {
            if *coords.location() != ExecutionLocation::Local {
                return true;
            }
            let p = coords.path();
            p != raw_clean && canon_clean.as_deref() != Some(p) && Path::new(p) != cwd
        });
    }

    pub fn invalidate_coordinates(&self, coordinates: &ExecutionCoordinates) {
        self.ref_caches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(coordinates);
    }

    pub async fn resolve_session_coordinates(
        &self,
        caller: &rsi_api_protocol::CallOrigin,
        session_id: &str,
    ) -> Result<ExecutionCoordinates, RemoteError> {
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
                    return Ok(wd.coordinates);
                }
                Ok(summary.header.coordinates().clone())
            }
            Err(rsi_session_protocol::SessionError::NotFound(_)) => {
                let handle = service.attach(&sid).await.map_err(|_| {
                    RemoteError::new(
                        "session/not-found",
                        format!("session \"{session_id}\" not found"),
                        json!({ "sessionId": session_id }),
                    )
                })?;
                let header = handle
                    .header()
                    .await
                    .map_err(|e| RemoteError::internal(e.to_string()))?;
                Ok(header.coordinates().clone())
            }
            Err(_) => Err(RemoteError::new(
                "session/not-found",
                format!("session \"{session_id}\" not found"),
                json!({ "sessionId": session_id }),
            )),
        }
    }

    pub async fn resolve_session_cwd(
        &self,
        caller: &rsi_api_protocol::CallOrigin,
        session_id: &str,
    ) -> Result<PathBuf, RemoteError> {
        let coords = self.resolve_session_coordinates(caller, session_id).await?;
        if *coords.location() != ExecutionLocation::Local {
            return Err(RemoteError::new(
                "workspace-file/remote-open-unsupported",
                "operation requires a local Host workspace",
                json!({ "sessionId": session_id }),
            ));
        }
        Ok(PathBuf::from(coords.path()))
    }

    async fn resolve_session_scope(
        &self,
        caller: &rsi_api_protocol::CallOrigin,
        scope_id: &str,
    ) -> Result<(ExecutionCoordinates, ResolvedWorkspaceScope), RemoteError> {
        let coordinates = self.resolve_session_coordinates(caller, scope_id).await?;
        match coordinates.location() {
            ExecutionLocation::Local => {
                let workspace = PathBuf::from(coordinates.path());
                Ok((coordinates, ResolvedWorkspaceScope::Local { workspace }))
            }
            location @ ExecutionLocation::Ssh { .. } => {
                let resolver = self.execution_resolver.as_ref().ok_or_else(|| {
                    RemoteError::new(
                        "workspace-file/remote-unavailable",
                        "remote execution resolver is unavailable",
                        json!({ "sessionId": scope_id }),
                    )
                })?;
                let lease = resolver.lease(caller.clone(), location).map_err(|e| {
                    RemoteError::new(
                        "workspace-file/remote-unavailable",
                        format!("remote target unavailable: {e}"),
                        json!({ "sessionId": scope_id }),
                    )
                })?;
                let canonical = lease.canonicalize(coordinates.path()).await.map_err(|e| {
                    RemoteError::new(
                        "workspace-file/not-found",
                        format!("remote workspace unavailable: {e}"),
                        json!({ "path": coordinates.path() }),
                    )
                })?;
                let files = lease.files().map_err(|e| {
                    RemoteError::new(
                        "workspace-file/remote-unavailable",
                        format!("remote files unavailable: {e}"),
                        json!({ "sessionId": scope_id }),
                    )
                })?;
                Ok((
                    canonical.clone(),
                    ResolvedWorkspaceScope::Remote {
                        coordinates: canonical,
                        lease,
                        files,
                        caller: FilesCaller::default(),
                    },
                ))
            }
        }
    }

    pub async fn stat(
        &self,
        caller: &rsi_api_protocol::CallOrigin,
        scope_id: &str,
        raw_path: &str,
    ) -> Result<Value, RemoteError> {
        let (_, scope) = self.resolve_session_scope(caller, scope_id).await?;
        match scope {
            ResolvedWorkspaceScope::Local { workspace } => {
                let target = resolve_target_path(&workspace, raw_path, None)?;
                let raw_owned = raw_path.to_owned();
                tokio::task::spawn_blocking(move || stat_regular_or_resolved(&target, &raw_owned))
                    .await
                    .map_err(|e| RemoteError::internal(e.to_string()))?
            }
            ResolvedWorkspaceScope::Remote {
                coordinates,
                files,
                caller: files_caller,
                ..
            } => {
                remote_stat_file(
                    files.as_ref(),
                    files_caller,
                    scope_id,
                    coordinates.path(),
                    raw_path,
                    None,
                )
                .await
            }
        }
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
        let (_, scope) = self.resolve_session_scope(caller, scope_id).await?;
        match scope {
            ResolvedWorkspaceScope::Local { workspace } => {
                let target = resolve_target_path(&workspace, raw_path, None)?;
                let raw_owned = raw_path.to_owned();
                tokio::task::spawn_blocking(move || {
                    read_text_window(&target, &raw_owned, offset as usize, limit as usize)
                })
                .await
                .map_err(|e| RemoteError::internal(e.to_string()))?
            }
            ResolvedWorkspaceScope::Remote {
                coordinates,
                files,
                caller: files_caller,
                ..
            } => {
                remote_read_text_window(
                    files.as_ref(),
                    files_caller,
                    scope_id,
                    coordinates.path(),
                    raw_path,
                    offset as usize,
                    limit as usize,
                )
                .await
            }
        }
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
        let (_, scope) = self.resolve_session_scope(caller, scope_id).await?;
        match scope {
            ResolvedWorkspaceScope::Local { workspace } => {
                let target = resolve_target_path(&workspace, raw_path, base_file)?;
                let raw_owned = raw_path.to_owned();
                tokio::task::spawn_blocking(move || {
                    read_binary_window(&target, &raw_owned, range_spec)
                })
                .await
                .map_err(|e| RemoteError::internal(e.to_string()))?
            }
            ResolvedWorkspaceScope::Remote {
                coordinates,
                files,
                caller: files_caller,
                ..
            } => {
                remote_read_binary_window(
                    files.as_ref(),
                    files_caller,
                    scope_id,
                    coordinates.path(),
                    raw_path,
                    base_file,
                    range_spec,
                )
                .await
            }
        }
    }

    pub async fn list_dir(
        &self,
        caller: &rsi_api_protocol::CallOrigin,
        scope_id: &str,
        raw_path: Option<&str>,
    ) -> Result<Value, RemoteError> {
        let requested = raw_path.unwrap_or("");
        let (_, scope) = self.resolve_session_scope(caller, scope_id).await?;
        match scope {
            ResolvedWorkspaceScope::Local { workspace } => {
                let requested_owned = requested.to_owned();
                tokio::task::spawn_blocking(move || {
                    list_workspace_directory(&workspace, &requested_owned)
                })
                .await
                .map_err(|e| RemoteError::internal(e.to_string()))?
            }
            ResolvedWorkspaceScope::Remote {
                coordinates,
                lease,
                files,
                caller: files_caller,
            } => {
                remote_list_workspace_directory(
                    &lease,
                    files.as_ref(),
                    files_caller,
                    scope_id,
                    coordinates.path(),
                    requested,
                )
                .await
            }
        }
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
        let (_, scope) = self.resolve_session_scope(caller, scope_id).await?;
        match scope {
            ResolvedWorkspaceScope::Local { workspace } => tokio::task::spawn_blocking(move || {
                search_workspace_files(
                    &workspace,
                    &needle,
                    &parsed.excluded_paths,
                    parsed.include_hidden,
                    parsed.respect_gitignore,
                )
            })
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?,
            ResolvedWorkspaceScope::Remote {
                coordinates,
                files,
                caller: files_caller,
                ..
            } => {
                remote_search_workspace_files(
                    files.as_ref(),
                    files_caller,
                    scope_id,
                    coordinates.path(),
                    &needle,
                    &parsed.excluded_paths,
                    parsed.include_hidden,
                    parsed.respect_gitignore,
                )
                .await
            }
        }
    }

    pub fn watch_changes(
        self: &Arc<Self>,
        caller: rsi_api_protocol::CallOrigin,
        scope_id: String,
        raw_path: String,
    ) -> BoxJsonStream {
        let this = Arc::clone(self);
        Box::pin(stream! {
            let (_, scope) = this.resolve_session_scope(&caller, &scope_id).await?;
            let ResolvedWorkspaceScope::Local { workspace } = scope else {
                yield Err(RemoteError::new(
                    "workspace-file/watch-unsupported",
                    "remote SSH workspace does not support live file watch",
                    json!({ "path": raw_path }),
                ));
                return;
            };
            let target = resolve_target_path(&workspace, &raw_path, None)?;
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
        let (coordinates, scope) = self.resolve_session_scope(caller, agent_id).await?;
        let query = raw_query.replace('\\', "/");
        match scope {
            ResolvedWorkspaceScope::Local { workspace } => {
                if query.is_empty() || query.contains('/') {
                    let root_clone = workspace.clone();
                    let query_clone = query.clone();
                    let items = tokio::task::spawn_blocking(move || {
                        list_directory_references(&root_clone, &query_clone)
                    })
                    .await
                    .map_err(|e| RemoteError::internal(e.to_string()))?;
                    return Ok(owned_candidates_to_json(&items));
                }

                let cached_snapshot = {
                    let guard = self
                        .ref_caches
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.get(&coordinates).map(|c| {
                        (
                            c.built_at,
                            c.dir_stamps.clone(),
                            Arc::clone(&c.entries),
                        )
                    })
                };

                let indexed = if let Some((built_at, stamps, entries)) = cached_snapshot {
                    let fresh = if let Some(dir_stamps) = stamps {
                        tokio::task::spawn_blocking(move || stamps_are_fresh(&dir_stamps))
                            .await
                            .unwrap_or(false)
                    } else {
                        built_at.elapsed() < LARGE_CACHE_TTL
                    };
                    if fresh {
                        entries
                    } else {
                        self.rebuild_local_index(coordinates, workspace).await?
                    }
                } else {
                    self.rebuild_local_index(coordinates, workspace).await?
                };

                let ranked = rank_global_candidates_borrowed(&indexed, &query, MAX_REF_RESULTS);
                Ok(borrowed_candidates_to_json(&ranked))
            }
            ResolvedWorkspaceScope::Remote {
                coordinates: remote_coords,
                files,
                caller: files_caller,
                ..
            } => {
                if query.is_empty() || query.contains('/') {
                    let items = remote_list_directory_references(
                        files.as_ref(),
                        files_caller,
                        agent_id,
                        remote_coords.path(),
                        &query,
                    )
                    .await;
                    return Ok(owned_candidates_to_json(&items));
                }
                let cached = self
                    .ref_caches
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&remote_coords)
                    .filter(|c| c.built_at.elapsed() < LARGE_CACHE_TTL)
                    .map(|c| Arc::clone(&c.entries));
                let indexed = if let Some(entries) = cached {
                    entries
                } else {
                    let scanned = Arc::new(
                        remote_scan_workspace_index(
                            files.as_ref(),
                            files_caller,
                            agent_id,
                            remote_coords.path(),
                        )
                        .await,
                    );
                    self.insert_ref_cache(
                        remote_coords,
                        CachedFileIndex {
                            built_at: Instant::now(),
                            dir_stamps: None,
                            entries: Arc::clone(&scanned),
                        },
                    );
                    scanned
                };
                let ranked = rank_global_candidates_borrowed(&indexed, &query, MAX_REF_RESULTS);
                Ok(borrowed_candidates_to_json(&ranked))
            }
        }
    }

    async fn rebuild_local_index(
        &self,
        coordinates: ExecutionCoordinates,
        workspace: PathBuf,
    ) -> Result<Arc<Vec<FileRefCandidate>>, RemoteError> {
        let (entries, dir_stamps) =
            tokio::task::spawn_blocking(move || scan_workspace_index_with_stamps(&workspace))
                .await
                .map_err(|e| RemoteError::internal(e.to_string()))?;
        let shared = Arc::new(entries);
        self.insert_ref_cache(
            coordinates,
            CachedFileIndex {
                built_at: Instant::now(),
                dir_stamps,
                entries: Arc::clone(&shared),
            },
        );
        Ok(shared)
    }

    fn insert_ref_cache(&self, coordinates: ExecutionCoordinates, entry: CachedFileIndex) {
        let mut guard = self
            .ref_caches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.contains_key(&coordinates)
            && guard.len() >= MAX_CACHED_WORKSPACES
            && let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, v)| v.built_at)
                .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest_key);
        }
        guard.insert(coordinates, entry);
    }

    pub async fn directory_picker_list(
        &self,
        raw_path: Option<&str>,
    ) -> Result<Value, RemoteError> {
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
        let created =
            tokio::task::spawn_blocking(move || create_browse_directory(&parent_str, &name_str))
                .await
                .map_err(|e| RemoteError::internal(e.to_string()))??;
        self.invalidate_cwd(Path::new(raw_parent));
        if let Some(par) = Path::new(raw_parent).parent() {
            self.invalidate_cwd(par);
        }
        Ok(created)
    }

    pub async fn import_inline_image(
        &self,
        media_type: &str,
        name: Option<&str>,
        data: Bytes,
    ) -> Result<(MediaRef, Option<Box<ImagePresentation>>, Value), RemoteError> {
        if data.is_empty() || data.len() > MAX_IMAGE_BYTES {
            return Err(RemoteError::new(
                "session/attachment-invalid",
                "image upload exceeds byte limit",
                json!({ "reason": "TOO_LARGE" }),
            ));
        }
        let media = self.context.lookup_local::<MediaContract>().ok_or_else(|| {
            RemoteError::new(
                "session/attachment-invalid",
                "durable Media service is unavailable",
                json!({ "reason": "UNAVAILABLE" }),
            )
        })?;
        let orig_dims = probe_original_image_dimensions(&data);
        let clean_mime = media_type.trim().to_ascii_lowercase();
        let options = ImageImportOptions {
            maximum_output_bytes: MAXIMUM_IMAGE_DESCRIPTOR_BYTES,
            source_mime: (!clean_mime.is_empty()).then_some(clean_mime),
        };
        let media_ref = media
            .import_image_with_options(data, options)
            .await
            .map_err(map_media_upload_error)?;

        let clean_name = sanitize_display_name(name);
        let orig_changed = orig_dims
            .is_some_and(|(ow, oh)| ow != media_ref.width || oh != media_ref.height);
        let presentation = build_image_presentation(
            clean_name.as_deref(),
            orig_dims.filter(|_| orig_changed),
        );

        let mut att = json!({
            "attachmentId": format!("sha256:{}", media_ref.id.as_str()),
            "mediaType": media_ref.mime,
            "bytes": media_ref.bytes,
            "width": media_ref.width,
            "height": media_ref.height,
        });
        if let Some(pres) = presentation.as_deref() {
            if let Some(n) = pres.name() {
                att["name"] = json!(n);
            }
            if let Some(orig) = &pres.original_dimensions {
                att["originalDimensions"] = json!({
                    "width": orig.width.get(),
                    "height": orig.height.get(),
                });
            }
        }
        Ok((media_ref, presentation, att))
    }

    pub async fn stage_upload_bytes(
        &self,
        session_id: &str,
        name: Option<&str>,
        media_type: Option<&str>,
        data: Bytes,
    ) -> Result<Value, RemoteError> {
        let is_image = media_type
            .map(str::trim)
            .is_some_and(|m| m.to_ascii_lowercase().starts_with("image/"));
        let receipt_id = random_uuid_v4();
        let (payload, attachment, reply) = if is_image {
            let mime = media_type.unwrap_or("image/png");
            let (media_ref, presentation, att) =
                self.import_inline_image(mime, name, data).await?;
            let out = json!({
                "receiptId": receipt_id,
                "image": att,
            });
            (
                StagedUploadPayload::Image {
                    media: media_ref,
                    presentation,
                },
                att,
                out,
            )
        } else {
            if data.len() > MAX_FILE_UPLOAD_BYTES {
                return Err(RemoteError::new(
                    "session/attachment-invalid",
                    "file upload exceeds byte limit",
                    json!({ "reason": "TOO_LARGE" }),
                ));
            }
            let safe_name = sanitize_file_ref_name(name);
            let digest = hex::encode(Sha256::digest(&data));
            let media_id = MediaId::new(digest).map_err(map_media_upload_error)?;
            let file_ref = FileRef::new(media_id, safe_name, data.len() as u64)
                .map_err(map_media_upload_error)?;

            let root = self.attachments_root.clone();
            let file_ref_for_write = file_ref.clone();
            tokio::task::spawn_blocking(move || {
                publish_immutable_file_attachment(&root, &file_ref_for_write, &data)
            })
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))??;

            if let Some(reader) = self.context.lookup_local::<FileReadContract>() {
                reader
                    .verify(&file_ref)
                    .await
                    .map_err(map_media_upload_error)?;
            }

            let att = json!({
                "attachmentId": format!("sha256:{}", file_ref.id().as_str()),
                "name": file_ref.name(),
                "bytes": file_ref.bytes(),
            });
            let out = json!({
                "receiptId": receipt_id,
                "file": att,
            });
            (StagedUploadPayload::File { file: file_ref }, att, out)
        };

        let now = Instant::now();
        let mut guard = self
            .staged_uploads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune_expired_staged(&mut guard, now);
        if !guard.contains_key(session_id) && guard.len() >= MAX_STAGED_SESSIONS {
            if let Some(oldest_sid) = guard
                .iter()
                .filter_map(|(sid, map)| {
                    map.values()
                        .map(|u| u.staged_at)
                        .min()
                        .map(|ts| (sid.clone(), ts))
                })
                .min_by_key(|(_, ts)| *ts)
                .map(|(sid, _)| sid)
            {
                guard.remove(&oldest_sid);
            }
        }
        let session_map = guard.entry(session_id.to_owned()).or_default();
        if session_map.len() >= MAX_STAGED_PER_SESSION
            && let Some(oldest_rid) = session_map
                .iter()
                .min_by_key(|(_, u)| u.staged_at)
                .map(|(rid, _)| rid.clone())
        {
            session_map.remove(&oldest_rid);
        }
        session_map.insert(
            receipt_id,
            StagedUpload {
                payload,
                attachment,
                staged_at: now,
            },
        );
        Ok(reply)
    }

    pub fn resolve_staged_upload(&self, session_id: &str, receipt_id: &str) -> Option<StagedUpload> {
        let now = Instant::now();
        let mut guard = self
            .staged_uploads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session_map = guard.get_mut(session_id)?;
        session_map.retain(|_, u| now.duration_since(u.staged_at) <= STAGED_UPLOAD_TTL);
        let found = session_map.get(receipt_id).cloned();
        if session_map.is_empty() {
            guard.remove(session_id);
        }
        found
    }

    pub fn retire_staged_uploads(&self, session_id: &str, receipt_ids: &[String]) {
        if receipt_ids.is_empty() {
            return;
        }
        let mut guard = self
            .staged_uploads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(session_map) = guard.get_mut(session_id) {
            for rid in receipt_ids {
                session_map.remove(rid);
            }
            if session_map.is_empty() {
                guard.remove(session_id);
            }
        }
    }

    pub async fn read_attachment_base64(&self, attachment_req: &Value) -> Result<Value, RemoteError> {
        let att_obj = attachment_req.get("attachment").unwrap_or(attachment_req);
        let raw_id = att_obj
            .get("attachmentId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                RemoteError::new(
                    "session/attachment-invalid",
                    "missing attachmentId",
                    json!({ "reason": "INVALID_REFERENCE" }),
                )
            })?;
        let hex_id = raw_id.strip_prefix("sha256:").unwrap_or(raw_id);
        let media_id = MediaId::new(hex_id).map_err(|_| {
            RemoteError::new(
                "session/attachment-invalid",
                "invalid attachmentId digest",
                json!({ "reason": "INVALID_REFERENCE" }),
            )
        })?;
        let mime = att_obj
            .get("mediaType")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                RemoteError::new(
                    "session/attachment-invalid",
                    "missing image mediaType",
                    json!({ "reason": "INVALID_REFERENCE" }),
                )
            })?;
        let byte_len = att_obj
            .get("bytes")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                RemoteError::new(
                    "session/attachment-invalid",
                    "missing image bytes",
                    json!({ "reason": "INVALID_REFERENCE" }),
                )
            })?;
        let width = att_obj
            .get("width")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| {
                RemoteError::new(
                    "session/attachment-invalid",
                    "missing image width",
                    json!({ "reason": "INVALID_REFERENCE" }),
                )
            })?;
        let height = att_obj
            .get("height")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| {
                RemoteError::new(
                    "session/attachment-invalid",
                    "missing image height",
                    json!({ "reason": "INVALID_REFERENCE" }),
                )
            })?;

        let media_ref = MediaRef {
            id: media_id,
            mime: mime.to_owned(),
            bytes: byte_len,
            width,
            height,
        };
        media_ref.validate().map_err(|_| {
            RemoteError::new(
                "session/attachment-invalid",
                "invalid image attachment metadata",
                json!({ "reason": "INVALID_REFERENCE" }),
            )
        })?;

        let media = self.context.lookup_local::<MediaContract>().ok_or_else(|| {
            RemoteError::new(
                "session/attachment-invalid",
                "durable Media service is unavailable",
                json!({ "reason": "UNAVAILABLE" }),
            )
        })?;
        let stored = media.read(&media_ref).await.map_err(|err| match err {
            MediaError::NotFound(_) => RemoteError::new(
                "session/attachment-invalid",
                "attachment not found",
                json!({ "reason": "NOT_FOUND" }),
            ),
            MediaError::InvalidInput(_) | MediaError::Corrupt(_) => RemoteError::new(
                "session/attachment-invalid",
                err.to_string(),
                json!({ "reason": "INVALID_REFERENCE" }),
            ),
            other => RemoteError::internal(other.to_string()),
        })?;

        let raw_bytes = stored.bytes;
        let encoded = if raw_bytes.len() > 32 * 1024 {
            tokio::task::spawn_blocking(move || {
                base64::engine::general_purpose::STANDARD.encode(&raw_bytes)
            })
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?
        } else {
            base64::engine::general_purpose::STANDARD.encode(&raw_bytes)
        };

        let mut normalized_att = att_obj.clone();
        if let Some(map) = normalized_att.as_object_mut() {
            map.insert(
                "attachmentId".into(),
                json!(format!("sha256:{}", stored.reference.id.as_str())),
            );
        }
        Ok(json!({
            "attachment": normalized_att,
            "data": encoded,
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

    pub async fn handle_upload_http(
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
        let envelope = match self
            .stage_upload_bytes(&sid, name.as_deref(), media_type.as_deref(), body)
            .await
        {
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

fn prune_expired_staged(
    map: &mut HashMap<String, HashMap<String, StagedUpload>>,
    now: Instant,
) {
    map.retain(|_, session_map| {
        session_map.retain(|_, u| now.duration_since(u.staged_at) <= STAGED_UPLOAD_TTL);
        !session_map.is_empty()
    });
}

fn map_media_upload_error(err: MediaError) -> RemoteError {
    match err {
        MediaError::InvalidInput(msg) | MediaError::Codec(msg) => RemoteError::new(
            "session/attachment-invalid",
            msg,
            json!({ "reason": "INVALID_CONTENT" }),
        ),
        MediaError::AdmissionFull(msg) => RemoteError::new(
            "gateway/capacity",
            msg,
            json!({ "reason": "ADMISSION_FULL" }),
        ),
        other => RemoteError::internal(other.to_string()),
    }
}

fn sanitize_display_name(raw: Option<&str>) -> Option<String> {
    let leaf = raw
        .and_then(|s| s.rsplit(['/', '\\']).next())
        .map(|s| {
            s.chars()
                .filter(|c| !c.is_ascii_control() && *c != '/' && *c != '\\')
                .collect::<String>()
        })?;
    let trimmed = leaf.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut bounded = String::new();
    let mut utf16_units = 0usize;
    for ch in trimmed.chars() {
        let ch_utf16 = ch.len_utf16();
        if bounded.len() + ch.len_utf8() > 765 || utf16_units + ch_utf16 > 255 {
            break;
        }
        bounded.push(ch);
        utf16_units += ch_utf16;
    }
    (!bounded.is_empty()).then_some(bounded)
}

fn sanitize_file_ref_name(raw: Option<&str>) -> String {
    let base = raw
        .and_then(|s| s.rsplit(['/', '\\']).next())
        .unwrap_or("attachment");
    let mut cleaned = String::new();
    for ch in base.chars() {
        let replacement = if ch <= '\u{1f}' || ch == '\u{7f}' || "<>:\"/\\|?*".contains(ch) {
            '_'
        } else {
            ch
        };
        if cleaned.len() + replacement.len_utf8() > 240 {
            break;
        }
        cleaned.push(replacement);
    }
    let trimmed = cleaned.trim_end_matches(['.', ' ']).trim();
    let mut candidate = if trimmed.is_empty() {
        "attachment".to_owned()
    } else {
        trimmed.to_owned()
    };
    if is_windows_reserved_stem(&candidate) {
        candidate.insert(0, '_');
    }
    candidate
}

fn is_windows_reserved_stem(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    ["CON", "PRN", "AUX", "NUL"]
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved))
        || (stem.get(..3).is_some_and(|prefix| {
            prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT")
        }) && matches!(
            stem.get(3..),
            Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
        ))
}

fn build_image_presentation(
    name: Option<&str>,
    orig_dims: Option<(u32, u32)>,
) -> Option<Box<ImagePresentation>> {
    let mut obj = serde_json::Map::new();
    if let Some(n) = name {
        obj.insert("name".into(), json!(n));
    }
    if let Some((w, h)) = orig_dims
        && let (Some(nw), Some(nh)) = (NonZeroU32::new(w), NonZeroU32::new(h))
    {
        let dims = ImageDimensions {
            width: nw,
            height: nh,
        };
        obj.insert("original_dimensions".into(), serde_json::to_value(dims).ok()?);
    }
    if obj.is_empty() {
        return None;
    }
    serde_json::from_value::<ImagePresentation>(Value::Object(obj))
        .ok()
        .map(Box::new)
}

fn publish_immutable_file_attachment(
    attachments_root: &Path,
    file_ref: &FileRef,
    data: &[u8],
) -> Result<(), RemoteError> {
    std::fs::create_dir_all(attachments_root).map_err(|e| RemoteError::internal(e.to_string()))?;
    let resolved_root = native_fs::resolve_absolute_root_alias(attachments_root, false)
        .map_err(|e| RemoteError::internal(e.to_string()))?;
    let root_dir = native_fs::open_absolute_directory_no_follow(&resolved_root)
        .map_err(|e| RemoteError::internal(e.to_string()))?;

    let files_dir = ensure_subdir_no_follow(&root_dir, "files")?;
    let shard_dir = ensure_subdir_no_follow(&files_dir, &file_ref.id().as_str()[..2])?;
    let obj_dir = ensure_subdir_no_follow(&shard_dir, file_ref.id().as_str())?;

    let target_name = PathBuf::from(file_ref.name());
    if let Ok(mut existing) = native_fs::open_relative_file_no_follow(&obj_dir, &target_name) {
        let mut hasher = Sha256::new();
        let mut len = 0u64;
        let mut buf = [0u8; 16 * 1024];
        loop {
            let n = existing
                .read(&mut buf)
                .map_err(|e| RemoteError::internal(e.to_string()))?;
            if n == 0 {
                break;
            }
            len += n as u64;
            hasher.update(&buf[..n]);
        }
        if len == file_ref.bytes() && hex::encode(hasher.finalize()) == file_ref.id().as_str() {
            return Ok(());
        }
        return Err(RemoteError::internal(
            "existing immutable file attachment has mismatched content",
        ));
    }

    #[cfg(windows)]
    let pinned = obj_dir
        .pin_namespace()
        .map_err(|e| RemoteError::internal(e.to_string()))?;
    #[cfg(windows)]
    let namespace = &pinned;
    #[cfg(unix)]
    let namespace = &obj_dir;

    let seq = FILE_UPLOAD_TEMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let tmp_name = PathBuf::from(format!(".upload.{}.{seq}.tmp", std::process::id()));
    let mut tmp_file = native_fs::create_relative_private_file_no_follow(&obj_dir, &tmp_name)
        .map_err(|e| RemoteError::internal(e.to_string()))?;

    let write_res = (|| -> Result<(), RemoteError> {
        tmp_file
            .write_all(data)
            .and_then(|()| tmp_file.sync_all())
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        drop(tmp_file);
        match namespace.link_child(&obj_dir, &tmp_name, &target_name) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(RemoteError::internal(e.to_string())),
        }
        let _ = namespace.remove_child(&tmp_name);
        namespace
            .sync_all()
            .map_err(|e| RemoteError::internal(e.to_string()))
    })();
    if write_res.is_err() {
        let _ = namespace.remove_child(&tmp_name);
    }
    write_res
}

fn ensure_subdir_no_follow(
    parent: &native_fs::Directory,
    name: &str,
) -> Result<native_fs::Directory, RemoteError> {
    match native_fs::create_directory_no_follow(parent, name.as_ref()) {
        Ok(dir) => Ok(dir),
        Err(native_fs::DirectoryCreationError::NotCreated(e))
            if e.kind() == std::io::ErrorKind::AlreadyExists =>
        {
            native_fs::open_relative_directory_no_follow(parent, Path::new(name))
                .map_err(|err| RemoteError::internal(err.to_string()))
        }
        Err(e) => Err(RemoteError::internal(e.to_string())),
    }
}

// ============================================================================
// Remote SSH (`ExecutionLease` + `Files`) workspace handlers (R29)
// ============================================================================

fn resolve_remote_target_path(
    workspace_root: &str,
    raw_path: &str,
    base_file: Option<&str>,
) -> Result<String, RemoteError> {
    if raw_path.is_empty() || raw_path.contains('\0') {
        return Err(RemoteError::bad_request("non-empty file path is required"));
    }
    if raw_path.starts_with('/') {
        return Ok(raw_path.to_owned());
    }
    if let Some(base) = base_file.filter(|s| !s.is_empty()) {
        let resolved_base = if base.starts_with('/') {
            base.to_owned()
        } else {
            format!("{}/{}", workspace_root.trim_end_matches('/'), base)
        };
        if let Some((parent, _)) = resolved_base.rsplit_once('/') {
            let prefix = if parent.is_empty() { "/" } else { parent };
            return Ok(format!("{}/{raw_path}", prefix.trim_end_matches('/')));
        }
    }
    Ok(format!(
        "{}/{}",
        workspace_root.trim_end_matches('/'),
        raw_path
    ))
}

async fn remote_stat_file(
    files: &dyn Files,
    caller: FilesCaller,
    session_id: &str,
    workspace_root: &str,
    raw_path: &str,
    base_file: Option<&str>,
) -> Result<Value, RemoteError> {
    let target = resolve_remote_target_path(workspace_root, raw_path, base_file)?;
    let read_path = ReadPath::new(target.as_bytes()).map_err(|_| {
        RemoteError::bad_request("invalid file path")
    })?;
    let cancel = CancellationToken::new();
    match files
        .read_path(
            PathRead::new(
                PathBuf::from(workspace_root),
                read_path.clone(),
                FileKind::File,
                0,
                1,
            )
            .map_err(|_| RemoteError::bad_request("invalid remote file path"))?,
            cancel.clone(),
        )
        .await
    {
        Ok(page) => {
            let ReadPage::File(file_page) = page.page else {
                return Err(RemoteError::internal("unexpected remote directory page"));
            };
            let abs = String::from_utf8_lossy(page.path.as_bytes()).into_owned();
            let _ = (caller, session_id);
            Ok(json!({
                "absolutePath": abs,
                "version": format!("remote:{}", file_page.total),
                "bytes": file_page.total,
            }))
        }
        Err(FilesError::Missing) => Err(RemoteError::new(
            "workspace-file/not-found",
            format!("file not found: {raw_path}"),
            json!({ "path": raw_path }),
        )),
        Err(_) => {
            // Check whether path is a directory vs symlink/other.
            if let Ok(dir_req) = PathRead::new(
                PathBuf::from(workspace_root),
                read_path,
                FileKind::Directory,
                0,
                1,
            ) && files.read_path(dir_req, cancel).await.is_ok()
            {
                return Err(RemoteError::new(
                    "workspace-file/not-regular-file",
                    "path is a directory",
                    json!({ "path": raw_path, "kind": "directory" }),
                ));
            }
            Err(RemoteError::new(
                "workspace-file/not-regular-file",
                "path is not a regular file",
                json!({ "path": raw_path, "kind": "other" }),
            ))
        }
    }
}

async fn remote_open_file_token(
    files: &dyn Files,
    caller: FilesCaller,
    session_id: &str,
    workspace_root: &str,
    raw_path: &str,
    base_file: Option<&str>,
) -> Result<(String, u64, FilesBinding, rsi_files_protocol::FileToken), RemoteError> {
    let stat = remote_stat_file(
        files,
        caller.clone(),
        session_id,
        workspace_root,
        raw_path,
        base_file,
    )
    .await?;
    let abs = stat["absolutePath"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let total = stat["bytes"].as_u64().unwrap_or(0);
    let (parent_raw, file_name) = abs.rsplit_once('/').ok_or_else(|| {
        RemoteError::bad_request("invalid resolved remote file path")
    })?;
    let parent_dir = if parent_raw.is_empty() { "/" } else { parent_raw };
    let binding = FilesBinding::new(caller, session_id, "gateway", PathBuf::from(parent_dir))
        .map_err(|_| RemoteError::bad_request("invalid remote files binding"))?;
    let rel = RelativePath::new(file_name.as_bytes())
        .map_err(|_| RemoteError::bad_request("invalid remote filename"))?;
    let opened = files
        .open(binding.clone(), rel, FileKind::File, CancellationToken::new())
        .await
        .map_err(|e| match e {
            FilesError::Missing => RemoteError::new(
                "workspace-file/not-found",
                format!("file not found: {raw_path}"),
                json!({ "path": raw_path }),
            ),
            other => RemoteError::internal(other.to_string()),
        })?;
    Ok((abs, total.min(opened.length), binding, opened.token))
}

async fn remote_read_text_window(
    files: &dyn Files,
    caller: FilesCaller,
    session_id: &str,
    workspace_root: &str,
    raw_path: &str,
    offset: usize,
    limit: usize,
) -> Result<Value, RemoteError> {
    let (abs, total_bytes, binding, token) =
        remote_open_file_token(files, caller, session_id, workspace_root, raw_path, None).await?;
    struct ReleaseGuard<'a>(&'a dyn Files, FilesBinding, rsi_files_protocol::FileToken);
    impl Drop for ReleaseGuard<'_> {
        fn drop(&mut self) {
            let _ = self.0.release(&self.1, &self.2);
        }
    }
    let guard = ReleaseGuard(files, binding, token);
    let cancel = CancellationToken::new();

    let mut scanner = StreamingTextWindow::new(raw_path, offset, limit);
    let mut file_offset = 0u64;
    while file_offset < total_bytes {
        let chunk_len = ((total_bytes - file_offset) as usize).min(MAXIMUM_FILE_PAGE_BYTES);
        let page = files
            .read(
                guard.1.clone(),
                guard.2.clone(),
                file_offset,
                chunk_len,
                cancel.clone(),
            )
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        let chunk = hex::decode(page.bytes_hex)
            .map_err(|_| RemoteError::internal("invalid remote hex page"))?;
        if chunk.is_empty() {
            break;
        }
        let next_off = file_offset + chunk.len() as u64;
        if let Some(has_more_in_chunk) = scanner.feed_chunk(&chunk)? {
            let eof = if has_more_in_chunk {
                false
            } else {
                next_off >= total_bytes
            };
            return scanner.into_json(&abs, format!("remote:{total_bytes}"), total_bytes, eof);
        }
        file_offset = next_off;
    }
    let eof = scanner.finish_eof()?;
    scanner.into_json(&abs, format!("remote:{total_bytes}"), total_bytes, eof)
}

async fn remote_read_binary_window(
    files: &dyn Files,
    caller: FilesCaller,
    session_id: &str,
    workspace_root: &str,
    raw_path: &str,
    base_file: Option<&str>,
    range: Option<(u64, usize)>,
) -> Result<(Value, Vec<u8>), RemoteError> {
    let (abs, total_bytes, binding, token) =
        remote_open_file_token(files, caller, session_id, workspace_root, raw_path, base_file)
            .await?;
    struct ReleaseGuard<'a>(&'a dyn Files, FilesBinding, rsi_files_protocol::FileToken);
    impl Drop for ReleaseGuard<'_> {
        fn drop(&mut self) {
            let _ = self.0.release(&self.1, &self.2);
        }
    }
    let guard = ReleaseGuard(files, binding, token);
    if range.is_none() && total_bytes > MAX_FILE_BYTES {
        return Err(RemoteError::new(
            "workspace-file/too-large",
            "complete file exceeds byte cap",
            json!({ "path": raw_path, "limit": MAX_FILE_BYTES }),
        ));
    }
    let (offset, max_to_read) = match range {
        Some((off, len)) => (off, len),
        None => (0, total_bytes as usize),
    };
    let mut data = Vec::new();
    let cancel = CancellationToken::new();
    let eof = if offset >= total_bytes {
        true
    } else {
        let to_read = ((total_bytes - offset) as usize).min(max_to_read);
        data.reserve(to_read);
        let mut pos = offset;
        let end = offset + to_read as u64;
        while pos < end {
            let step = ((end - pos) as usize).min(MAXIMUM_FILE_PAGE_BYTES);
            let page = files
                .read(guard.1.clone(), guard.2.clone(), pos, step, cancel.clone())
                .await
                .map_err(|e| RemoteError::internal(e.to_string()))?;
            let decoded = hex::decode(page.bytes_hex)
                .map_err(|_| RemoteError::internal("invalid remote hex page"))?;
            if decoded.is_empty() {
                break;
            }
            pos += decoded.len() as u64;
            data.extend_from_slice(&decoded);
        }
        offset + (data.len() as u64) >= total_bytes
    };
    let out = json!({
        "absolutePath": abs,
        "version": format!("remote:{total_bytes}"),
        "bytes": total_bytes,
        "offset": offset,
        "data": Value::Null,
        "eof": eof,
    });
    Ok((out, data))
}

async fn remote_list_dir_entries(
    files: &dyn Files,
    binding: &FilesBinding,
    rel_dir: &RelativePath,
) -> Result<(Vec<(String, Option<FileKind>)>, bool), RemoteError> {
    let cancel = CancellationToken::new();
    let opened = files
        .open(
            binding.clone(),
            rel_dir.clone(),
            FileKind::Directory,
            cancel.clone(),
        )
        .await
        .map_err(|e| match e {
            FilesError::Missing => RemoteError::new(
                "workspace-file/not-found",
                "directory not found",
                json!({}),
            ),
            other => RemoteError::internal(other.to_string()),
        })?;
    struct ReleaseGuard<'a>(&'a dyn Files, FilesBinding, rsi_files_protocol::FileToken);
    impl Drop for ReleaseGuard<'_> {
        fn drop(&mut self) {
            let _ = self.0.release(&self.1, &self.2);
        }
    }
    let guard = ReleaseGuard(files, binding.clone(), opened.token);
    let mut offset = 0usize;
    let mut entries = Vec::new();
    let mut truncated = false;
    loop {
        let page = files
            .list(
                guard.1.clone(),
                guard.2.clone(),
                offset,
                MAXIMUM_DIRECTORY_PAGE_ENTRIES,
                cancel.clone(),
            )
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        let count = page.entries.len();
        if count == 0 {
            break;
        }
        for e in page.entries {
            if entries.len() >= MAX_DIR_SCAN_ENTRIES {
                truncated = true;
                break;
            }
            entries.push((e.name, e.kind));
        }
        offset += count;
        if offset >= page.total || truncated {
            break;
        }
    }
    Ok((entries, truncated))
}

async fn remote_list_workspace_directory(
    lease: &ExecutionLease,
    files: &dyn Files,
    caller: FilesCaller,
    session_id: &str,
    workspace_root: &str,
    requested: &str,
) -> Result<Value, RemoteError> {
    if requested.contains('\0') {
        return Err(RemoteError::bad_request("invalid directory path"));
    }
    let target_raw = if requested.is_empty() {
        workspace_root.to_owned()
    } else if requested.starts_with('/') {
        requested.to_owned()
    } else {
        format!("{}/{}", workspace_root.trim_end_matches('/'), requested)
    };
    let resolved = lease
        .canonicalize(&target_raw)
        .await
        .map_err(|_| {
            RemoteError::new(
                "workspace-file/not-found",
                format!("directory not found: {requested}"),
                json!({ "path": requested }),
            )
        })?;
    let resolved_path = resolved.path();
    let rel_display = if resolved_path == workspace_root {
        String::new()
    } else if let Some(rest) = resolved_path
        .strip_prefix(workspace_root.trim_end_matches('/'))
        .and_then(|s| s.strip_prefix('/'))
    {
        rest.to_owned()
    } else {
        return Err(RemoteError::new(
            "workspace-file/outside-workspace",
            "directory resolves outside workspace root",
            json!({ "path": requested }),
        ));
    };

    let binding = FilesBinding::new(caller, session_id, "gateway", PathBuf::from(resolved_path))
        .map_err(|_| RemoteError::bad_request("invalid remote directory binding"))?;
    let (mut rows, scan_truncated) =
        match remote_list_dir_entries(files, &binding, &RelativePath::default()).await {
            Ok(v) => v,
            Err(_) => {
                return Err(RemoteError::new(
                    "workspace-file/not-directory",
                    "path is not a directory",
                    json!({ "path": requested, "kind": "file" }),
                ));
            }
        };
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    let truncated = scan_truncated || rows.len() > MAX_DIR_ENTRIES;
    let cancel = CancellationToken::new();
    let mut entries = Vec::with_capacity(rows.len().min(MAX_DIR_ENTRIES));
    for (name, kind) in rows.into_iter().take(MAX_DIR_ENTRIES) {
        match kind {
            Some(FileKind::File) => {
                let mut obj = json!({ "name": name, "type": "file" });
                if let Ok(rel) = RelativePath::new(name.as_bytes())
                    && let Ok(opened) =
                        files.open(binding.clone(), rel, FileKind::File, cancel.clone()).await
                {
                    let _ = files.release(&binding, &opened.token);
                    obj["size"] = json!(opened.length);
                }
                entries.push(obj);
            }
            Some(FileKind::Directory) => {
                entries.push(json!({ "name": name, "type": "directory" }));
            }
            None => {
                entries.push(json!({ "name": name, "type": "other" }));
            }
        }
    }
    Ok(json!({
        "path": rel_display,
        "entries": entries,
        "truncated": truncated,
    }))
}

async fn remote_read_small_utf8(
    files: &dyn Files,
    binding: &FilesBinding,
    rel: RelativePath,
) -> Option<String> {
    let cancel = CancellationToken::new();
    let opened = files.open(binding.clone(), rel, FileKind::File, cancel.clone()).await.ok()?;
    let len = opened.length;
    if len == 0 {
        let _ = files.release(binding, &opened.token);
        return Some(String::new());
    }
    if len > MAXIMUM_FILE_PAGE_BYTES as u64 {
        let _ = files.release(binding, &opened.token);
        return None;
    }
    let page = files
        .read(binding.clone(), opened.token.clone(), 0, len as usize, cancel)
        .await
        .ok();
    let _ = files.release(binding, &opened.token);
    let bytes = hex::decode(page?.bytes_hex).ok()?;
    String::from_utf8(bytes).ok()
}

#[allow(clippy::too_many_arguments)]
async fn remote_search_workspace_files(
    files: &dyn Files,
    caller: FilesCaller,
    session_id: &str,
    workspace_root: &str,
    query: &str,
    excluded_paths: &[String],
    include_hidden: bool,
    respect_gitignore: bool,
) -> Result<Value, RemoteError> {
    let needle = query.to_lowercase();
    let match_full_path = needle.contains('/');
    let (excluded_names, excluded_rel_paths) = normalize_exclusions(excluded_paths);
    let binding = FilesBinding::new(caller, session_id, "gateway", PathBuf::from(workspace_root))
        .map_err(|_| RemoteError::bad_request("invalid remote search binding"))?;

    let root_chain = if respect_gitignore {
        let gi = remote_read_small_utf8(
            files,
            &binding,
            RelativePath::new(b".gitignore").unwrap(),
        )
        .await;
        let ig = remote_read_small_utf8(
            files,
            &binding,
            RelativePath::new(b".ignore").unwrap(),
        )
        .await;
        IgnoreChain::extend_with_texts(None, "", gi.as_deref(), ig.as_deref())
    } else {
        None
    };

    let mut queue = vec![(RelativePath::default(), String::new(), root_chain)];
    let mut cursor = 0usize;
    let mut visited_entries = 0usize;
    let mut scanned_files = 0usize;
    let mut incomplete = false;
    let mut total_matches = 0usize;
    let mut heap: BinaryHeap<SearchMatchEntry> = BinaryHeap::new();
    let mut seen_matches: HashSet<String> = HashSet::new();
    let mut visited_ancestors: HashSet<String> = HashSet::new();

    while cursor < queue.len() {
        let (rel_dir_bytes, rel_dir, dir_chain) = queue[cursor].clone();
        cursor += 1;
        let Ok((mut children, dir_trunc)) =
            remote_list_dir_entries(files, &binding, &rel_dir_bytes).await
        else {
            continue;
        };
        if dir_trunc || children.len() > MAX_CHILDREN_PER_DIR {
            incomplete = true;
            children.truncate(MAX_CHILDREN_PER_DIR);
        }
        children.sort_by(|a, b| a.0.cmp(&b.0));

        let has_gitignore = respect_gitignore
            && !rel_dir.is_empty()
            && children
                .iter()
                .any(|(n, k)| n == ".gitignore" && *k == Some(FileKind::File));
        let has_ignore = respect_gitignore
            && !rel_dir.is_empty()
            && children
                .iter()
                .any(|(n, k)| n == ".ignore" && *k == Some(FileKind::File));
        let active_chain = if has_gitignore || has_ignore {
            let gi = if has_gitignore {
                if let Ok(p) = rel_dir_bytes.join(b".gitignore") {
                    remote_read_small_utf8(files, &binding, p).await
                } else {
                    None
                }
            } else {
                None
            };
            let ig = if has_ignore {
                if let Ok(p) = rel_dir_bytes.join(b".ignore") {
                    remote_read_small_utf8(files, &binding, p).await
                } else {
                    None
                }
            } else {
                None
            };
            IgnoreChain::extend_with_texts(dir_chain, &rel_dir, gi.as_deref(), ig.as_deref())
        } else {
            dir_chain
        };

        for (name, kind) in children {
            let Some(kind) = kind else {
                continue;
            };
            visited_entries += 1;
            if visited_entries > MAX_SEARCH_ENTRIES {
                incomplete = true;
                break;
            }
            if VCS_METADATA_DIRS.contains(&name.as_str()) {
                continue;
            }
            if !include_hidden && name.starts_with('.') {
                continue;
            }
            if excluded_names.contains(&name) {
                continue;
            }
            let rel_path = if rel_dir.is_empty() {
                name.clone()
            } else {
                format!("{rel_dir}/{name}")
            };
            if is_excluded_rel_path(&rel_path, &excluded_rel_paths) {
                continue;
            }
            let is_dir = kind == FileKind::Directory;
            if IgnoreChain::is_ignored(active_chain.as_ref(), &rel_path, is_dir) {
                continue;
            }
            if is_dir {
                if let Ok(child_rel) = rel_dir_bytes.join(name.as_bytes()) {
                    queue.push((child_rel, rel_path, active_chain.clone()));
                }
            } else {
                scanned_files += 1;
                if matches_search_needle(&rel_path, &name, &needle, match_full_path)
                    && seen_matches.insert(rel_path.clone())
                {
                    total_matches += 1;
                    push_search_match(&mut heap, rel_path.clone(), "file");
                }
                record_matching_ancestors(
                    &rel_path,
                    &needle,
                    match_full_path,
                    &mut visited_ancestors,
                    &mut seen_matches,
                    &mut total_matches,
                    &mut heap,
                );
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

    Ok(finish_search_response(heap, total_matches, incomplete))
}

async fn remote_scan_workspace_index(
    files: &dyn Files,
    caller: FilesCaller,
    session_id: &str,
    workspace_root: &str,
) -> Vec<FileRefCandidate> {
    let excluded: BTreeSet<&str> = DEFAULT_EXCLUDED_DIRS.iter().copied().collect();
    let Ok(binding) =
        FilesBinding::new(caller, session_id, "gateway", PathBuf::from(workspace_root))
    else {
        return Vec::new();
    };
    let mut indexed = Vec::new();
    let mut dirs = vec![(RelativePath::default(), String::new())];
    let mut cursor = 0usize;
    while cursor < dirs.len() && indexed.len() < MAX_REF_ENTRIES {
        let (rel_bytes, rel_dir) = dirs[cursor].clone();
        cursor += 1;
        let Ok((mut entries, _)) = remote_list_dir_entries(files, &binding, &rel_bytes).await
        else {
            continue;
        };
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, kind) in entries {
            let Some(kind) = kind else {
                continue;
            };
            let rel = if rel_dir.is_empty() {
                name.clone()
            } else {
                format!("{rel_dir}/{name}")
            };
            match kind {
                FileKind::Directory => {
                    if excluded.contains(name.as_str()) {
                        continue;
                    }
                    indexed.push(FileRefCandidate::new(rel.clone(), "directory"));
                    if let Ok(next_rel) = rel_bytes.join(name.as_bytes()) {
                        dirs.push((next_rel, rel));
                    }
                }
                FileKind::File => {
                    indexed.push(FileRefCandidate::new(rel, "file"));
                }
            }
            if indexed.len() >= MAX_REF_ENTRIES {
                break;
            }
        }
    }
    indexed
}

async fn remote_list_directory_references(
    files: &dyn Files,
    caller: FilesCaller,
    session_id: &str,
    workspace_root: &str,
    query: &str,
) -> Vec<FileRefCandidate> {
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
    let trimmed_dir = display_dir.trim_matches('/');
    let Ok(rel_dir) = (if trimmed_dir.is_empty() {
        Ok(RelativePath::default())
    } else {
        RelativePath::new(trimmed_dir.as_bytes())
    }) else {
        return Vec::new();
    };
    let Ok(binding) =
        FilesBinding::new(caller, session_id, "gateway", PathBuf::from(workspace_root))
    else {
        return Vec::new();
    };
    let Ok((mut entries, _)) = remote_list_dir_entries(files, &binding, &rel_dir).await else {
        return Vec::new();
    };
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut candidates = Vec::new();
    for (name, kind) in entries {
        let Some(kind) = kind else {
            continue;
        };
        if name.starts_with('.') && !fragment.starts_with('.') {
            continue;
        }
        match kind {
            FileKind::Directory => {
                if excluded.contains(name.as_str()) {
                    continue;
                }
                candidates.push(FileRefCandidate::new(
                    format!("{display_dir}{name}"),
                    "directory",
                ));
            }
            FileKind::File => {
                candidates.push(FileRefCandidate::new(format!("{display_dir}{name}"), "file"));
            }
        }
    }
    rank_candidates_borrowed(&candidates, fragment, MAX_REF_RESULTS)
        .into_iter()
        .cloned()
        .collect()
}

// ============================================================================
// Local workspace handlers with strict bounds (R30, R31, S7)
// ============================================================================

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

struct StreamingTextWindow<'a> {
    display_path: &'a str,
    offset: usize,
    limit: usize,
    scanned_bytes: u64,
    current_line: usize,
    utf8_carry: [u8; 4],
    utf8_carry_len: usize,
    collecting_line: String,
    trailing_cr: bool,
    collected: Vec<String>,
    page_bytes: usize,
}

impl<'a> StreamingTextWindow<'a> {
    fn new(display_path: &'a str, offset: usize, limit: usize) -> Self {
        Self {
            display_path,
            offset,
            limit,
            scanned_bytes: 0,
            current_line: 1,
            utf8_carry: [0u8; 4],
            utf8_carry_len: 0,
            collecting_line: String::new(),
            trailing_cr: false,
            collected: Vec::new(),
            page_bytes: 0,
        }
    }

    /// Feeds one byte chunk. Returns `Ok(Some(has_more_in_chunk))` as soon as `limit` lines have
    /// been collected at a `\n` boundary so the caller can perform a 1-byte EOF lookahead without
    /// scanning the rest of the file!
    fn feed_chunk(&mut self, chunk: &[u8]) -> Result<Option<bool>, RemoteError> {
        let mut pos = 0usize;
        while pos < chunk.len() {
            let nl_rel = chunk[pos..].iter().position(|&b| b == b'\n');
            let seg_end = match nl_rel {
                Some(idx) => pos + idx,
                None => chunk.len(),
            };
            let has_nl = nl_rel.is_some();
            let segment = &chunk[pos..seg_end];

            if segment.contains(&0) {
                return Err(RemoteError::new(
                    "workspace-file/not-text",
                    "file contains NUL bytes",
                    json!({ "path": self.display_path }),
                ));
            }

            let step_bytes = segment.len() + usize::from(has_nl);
            self.scanned_bytes += step_bytes as u64;
            if self.scanned_bytes > MAX_SCAN_BYTES {
                return Err(RemoteError::new(
                    "workspace-file/too-large",
                    "file scan exceeds byte cap before requested window",
                    json!({ "path": self.display_path, "limit": MAX_SCAN_BYTES }),
                ));
            }

            let in_window = self.current_line >= self.offset
                && self.collected.len() < self.limit;
            self.consume_utf8_segment(segment, has_nl, in_window)?;

            if has_nl {
                if in_window {
                    self.trailing_cr = false;
                    let line = std::mem::take(&mut self.collecting_line);
                    self.collected.push(line);
                    if self.collected.len() >= self.limit {
                        let more_in_chunk = seg_end + 1 < chunk.len();
                        return Ok(Some(more_in_chunk));
                    }
                }
                self.current_line += 1;
                pos = seg_end + 1;
            } else {
                pos = seg_end;
            }
        }
        Ok(None)
    }

    fn consume_utf8_segment(
        &mut self,
        segment: &[u8],
        ends_line: bool,
        collect: bool,
    ) -> Result<(), RemoteError> {
        let mut combined_storage: Vec<u8>;
        let bytes: &[u8] = if self.utf8_carry_len > 0 {
            combined_storage = Vec::with_capacity(self.utf8_carry_len + segment.len());
            combined_storage.extend_from_slice(&self.utf8_carry[..self.utf8_carry_len]);
            combined_storage.extend_from_slice(segment);
            self.utf8_carry_len = 0;
            &combined_storage
        } else {
            segment
        };

        let valid_prefix = match std::str::from_utf8(bytes) {
            Ok(s) => {
                if collect {
                    self.append_window_str(s, ends_line)?;
                }
                return Ok(());
            }
            Err(err) => {
                if err.error_len().is_some() || ends_line {
                    return Err(RemoteError::new(
                        "workspace-file/not-text",
                        "file is not valid UTF-8",
                        json!({ "path": self.display_path }),
                    ));
                }
                let valid_up_to = err.valid_up_to();
                let rem = &bytes[valid_up_to..];
                if rem.len() > 4 {
                    return Err(RemoteError::new(
                        "workspace-file/not-text",
                        "file is not valid UTF-8",
                        json!({ "path": self.display_path }),
                    ));
                }
                self.utf8_carry[..rem.len()].copy_from_slice(rem);
                self.utf8_carry_len = rem.len();
                // SAFETY: `valid_up_to` is guaranteed valid UTF-8 by `Utf8Error`.
                std::str::from_utf8(&bytes[..valid_up_to]).expect("valid utf8 prefix")
            }
        };

        if collect && !valid_prefix.is_empty() {
            self.append_window_str(valid_prefix, false)?;
        }
        Ok(())
    }

    fn append_window_str(&mut self, mut text: &str, ends_line: bool) -> Result<(), RemoteError> {
        if self.trailing_cr {
            self.trailing_cr = false;
            if !ends_line || !text.is_empty() {
                self.charge_and_push("\r")?;
            }
        }
        if ends_line {
            if let Some(stripped) = text.strip_suffix('\r') {
                text = stripped;
            }
        } else if let Some(stripped) = text.strip_suffix('\r') {
            text = stripped;
            self.trailing_cr = true;
        }
        if !text.is_empty() {
            self.charge_and_push(text)?;
        } else if ends_line && self.collecting_line.is_empty() && !self.collected.is_empty() {
            // Empty line after previous lines still contributes 1 newline separator byte.
            self.charge_separator_if_needed()?;
        }
        Ok(())
    }

    fn charge_separator_if_needed(&mut self) -> Result<(), RemoteError> {
        if self.collecting_line.is_empty() && !self.collected.is_empty() {
            if self.page_bytes + 1 > MAX_PAGE_BYTES {
                return Err(RemoteError::new(
                    "workspace-file/too-large",
                    "requested page exceeds byte cap",
                    json!({ "path": self.display_path, "limit": MAX_PAGE_BYTES }),
                ));
            }
            self.page_bytes += 1;
        }
        Ok(())
    }

    fn charge_and_push(&mut self, text: &str) -> Result<(), RemoteError> {
        let sep = usize::from(self.collecting_line.is_empty() && !self.collected.is_empty());
        let added = sep + text.len();
        if self.page_bytes + added > MAX_PAGE_BYTES {
            return Err(RemoteError::new(
                "workspace-file/too-large",
                "requested page exceeds byte cap",
                json!({ "path": self.display_path, "limit": MAX_PAGE_BYTES }),
            ));
        }
        self.page_bytes += added;
        self.collecting_line.push_str(text);
        Ok(())
    }

    fn finish_eof(&mut self) -> Result<bool, RemoteError> {
        if self.utf8_carry_len > 0 {
            return Err(RemoteError::new(
                "workspace-file/not-text",
                "file ends with incomplete UTF-8 sequence",
                json!({ "path": self.display_path }),
            ));
        }
        if self.trailing_cr {
            self.trailing_cr = false;
            self.charge_and_push("\r")?;
        }
        if self.current_line >= self.offset
            && self.collected.len() < self.limit
            && (!self.collecting_line.is_empty() || self.scanned_bytes > 0 && self.current_line > 1 && false)
        {
            // Handled below cleanly:
        }
        if self.current_line >= self.offset
            && self.collected.len() < self.limit
            && !self.collecting_line.is_empty()
        {
            let line = std::mem::take(&mut self.collecting_line);
            self.collected.push(line);
        }
        Ok(true)
    }

    fn into_json(
        self,
        absolute_path: &str,
        version: String,
        bytes: u64,
        eof: bool,
    ) -> Result<Value, RemoteError> {
        Ok(json!({
            "absolutePath": absolute_path,
            "version": version,
            "bytes": bytes,
            "offset": self.offset,
            "lines": self.collected.len(),
            "text": self.collected.join("\n"),
            "eof": eof,
        }))
    }
}

fn read_text_window(
    target: &Path,
    display_path: &str,
    offset: usize,
    limit: usize,
) -> Result<Value, RemoteError> {
    let stat_val = stat_regular_or_resolved(target, display_path)?;
    let abs_path = stat_val["absolutePath"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let version = stat_val["version"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let total_bytes = stat_val["bytes"].as_u64().unwrap_or(0);

    let mut file = std::fs::File::open(target).map_err(|_| {
        RemoteError::new(
            "workspace-file/not-found",
            format!("file not found: {display_path}"),
            json!({ "path": display_path }),
        )
    })?;
    let mut chunk = [0u8; TEXT_CHUNK_BYTES];
    let mut scanner = StreamingTextWindow::new(display_path, offset, limit);
    loop {
        let n = file
            .read(&mut chunk)
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        if n == 0 {
            break;
        }
        if let Some(has_more_in_chunk) = scanner.feed_chunk(&chunk[..n])? {
            let eof = if has_more_in_chunk {
                false
            } else {
                let mut probe = [0u8; 1];
                file.read(&mut probe)
                    .map_err(|e| RemoteError::internal(e.to_string()))?
                    == 0
            };
            return scanner.into_json(&abs_path, version, total_bytes, eof);
        }
    }
    let eof = scanner.finish_eof()?;
    scanner.into_json(&abs_path, version, total_bytes, eof)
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

#[derive(Debug)]
struct NamedPathEntry {
    name: String,
    path: PathBuf,
    file_type: Option<std::fs::FileType>,
}

impl PartialEq for NamedPathEntry {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}
impl Eq for NamedPathEntry {}
impl PartialOrd for NamedPathEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for NamedPathEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.name.cmp(&other.name)
    }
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

    let read_dir =
        std::fs::read_dir(&resolved).map_err(|e| RemoteError::internal(e.to_string()))?;
    let mut heap: BinaryHeap<NamedPathEntry> = BinaryHeap::with_capacity(MAX_DIR_ENTRIES + 1);
    let mut total_seen = 0usize;
    let mut scan_capped = false;
    for item in read_dir.flatten() {
        total_seen += 1;
        if total_seen > MAX_DIR_SCAN_ENTRIES {
            scan_capped = true;
            break;
        }
        let Some(name) = item.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        let entry = NamedPathEntry {
            name,
            path: item.path(),
            file_type: item.file_type().ok(),
        };
        if heap.len() < MAX_DIR_ENTRIES {
            heap.push(entry);
        } else if heap.peek().is_some_and(|worst| entry < *worst) {
            heap.pop();
            heap.push(entry);
        }
    }

    let truncated = scan_capped || total_seen > MAX_DIR_ENTRIES;
    let sorted = heap.into_sorted_vec();
    let entries: Vec<Value> = sorted
        .into_iter()
        .map(|entry| {
            let (kind, size) = match std::fs::metadata(&entry.path) {
                Ok(m) if m.is_file() => ("file", Some(m.len())),
                Ok(m) if m.is_dir() => ("directory", None),
                _ => ("other", None),
            };
            let mut obj = json!({ "name": entry.name, "type": kind });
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

#[derive(Clone, Debug, Eq, PartialEq)]
struct SearchMatchEntry {
    depth: usize,
    path: String,
    kind: &'static str,
}

impl Ord for SearchMatchEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.depth
            .cmp(&other.depth)
            .then_with(|| self.path.cmp(&other.path))
    }
}
impl PartialOrd for SearchMatchEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn push_search_match(
    heap: &mut BinaryHeap<SearchMatchEntry>,
    path: String,
    kind: &'static str,
) {
    let depth = path.bytes().filter(|&b| b == b'/').count();
    let candidate = SearchMatchEntry { depth, path, kind };
    if heap.len() < MAX_SEARCH_MATCHES {
        heap.push(candidate);
    } else if heap.peek().is_some_and(|worst| candidate < *worst) {
        heap.pop();
        heap.push(candidate);
    }
}

fn finish_search_response(
    heap: BinaryHeap<SearchMatchEntry>,
    total_matches: usize,
    incomplete: bool,
) -> Value {
    let truncated = total_matches > MAX_SEARCH_MATCHES;
    let items: Vec<Value> = heap
        .into_sorted_vec()
        .into_iter()
        .map(|m| json!({ "path": m.path, "type": m.kind }))
        .collect();
    json!({
        "matches": items,
        "truncated": truncated,
        "incomplete": incomplete,
    })
}

fn normalize_exclusions(excluded_paths: &[String]) -> (BTreeSet<String>, Vec<String>) {
    let mut excluded_names = BTreeSet::new();
    let mut excluded_rel_paths = Vec::new();
    for ex in excluded_paths {
        let norm = ex
            .replace('\\', "/")
            .trim_start_matches("./")
            .trim_matches('/')
            .to_owned();
        if norm.is_empty() {
            continue;
        }
        if norm.contains('/') {
            excluded_rel_paths.push(norm);
        } else {
            excluded_names.insert(norm);
        }
    }
    (excluded_names, excluded_rel_paths)
}

fn is_excluded_rel_path(rel_path: &str, excluded_rel_paths: &[String]) -> bool {
    excluded_rel_paths.iter().any(|ex| {
        rel_path == ex
            || rel_path
                .strip_prefix(ex.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

fn matches_search_needle(
    rel_path: &str,
    name: &str,
    needle_lower: &str,
    match_full_path: bool,
) -> bool {
    let target = if match_full_path { rel_path } else { name };
    contains_case_insensitive(target, needle_lower)
}

fn record_matching_ancestors(
    rel_path: &str,
    needle_lower: &str,
    match_full_path: bool,
    visited_ancestors: &mut HashSet<String>,
    seen_matches: &mut HashSet<String>,
    total_matches: &mut usize,
    heap: &mut BinaryHeap<SearchMatchEntry>,
) {
    let Some((mut anc, _)) = rel_path.rsplit_once('/') else {
        return;
    };
    loop {
        if !visited_ancestors.insert(anc.to_owned()) {
            break;
        }
        let anc_name = anc.rsplit('/').next().unwrap_or(anc);
        if matches_search_needle(anc, anc_name, needle_lower, match_full_path)
            && seen_matches.insert(anc.to_owned())
        {
            *total_matches += 1;
            push_search_match(heap, anc.to_owned(), "directory");
        }
        match anc.rsplit_once('/') {
            Some((next_anc, _)) => anc = next_anc,
            None => break,
        }
    }
}

fn search_workspace_files(
    root: &Path,
    query: &str,
    excluded_paths: &[String],
    include_hidden: bool,
    respect_gitignore: bool,
) -> Result<Value, RemoteError> {
    let needle = query.to_lowercase();
    let match_full_path = needle.contains('/');
    let (excluded_names, excluded_rel_paths) = normalize_exclusions(excluded_paths);

    let canonical_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let root_chain = IgnoreChain::from_local_root(&canonical_root, respect_gitignore);

    let mut queue = vec![(canonical_root, String::new(), root_chain)];
    let mut visited_entries = 0usize;
    let mut scanned_files = 0usize;
    let mut incomplete = false;
    let mut total_matches = 0usize;
    let mut heap: BinaryHeap<SearchMatchEntry> = BinaryHeap::new();
    let mut seen_matches: HashSet<String> = HashSet::new();
    let mut visited_ancestors: HashSet<String> = HashSet::new();

    let mut cursor = 0usize;
    while cursor < queue.len() {
        let (abs_dir, rel_dir, dir_chain) = queue[cursor].clone();
        cursor += 1;
        let active_chain = if rel_dir.is_empty() {
            dir_chain
        } else {
            IgnoreChain::extend_local_dir(dir_chain, &abs_dir, &rel_dir, respect_gitignore)
        };

        let Ok(rd) = std::fs::read_dir(&abs_dir) else {
            continue;
        };
        let mut child_heap: BinaryHeap<NamedPathEntry> =
            BinaryHeap::with_capacity(MAX_CHILDREN_PER_DIR.min(256));
        let mut dir_seen = 0usize;
        for item in rd.flatten() {
            dir_seen += 1;
            visited_entries += 1;
            if visited_entries > MAX_SEARCH_ENTRIES {
                incomplete = true;
                break;
            }
            if dir_seen > MAX_CHILDREN_PER_DIR {
                incomplete = true;
                break;
            }
            let Some(name) = item.file_name().to_str().map(ToOwned::to_owned) else {
                continue;
            };
            child_heap.push(NamedPathEntry {
                name,
                path: item.path(),
                file_type: item.file_type().ok(),
            });
        }
        if incomplete {
            break;
        }

        for child in child_heap.into_sorted_vec() {
            let name = child.name.as_str();
            if VCS_METADATA_DIRS.contains(&name) {
                continue;
            }
            if !include_hidden && name.starts_with('.') {
                continue;
            }
            if excluded_names.contains(name) {
                continue;
            }
            let rel_path = if rel_dir.is_empty() {
                child.name.clone()
            } else {
                format!("{rel_dir}/{name}")
            };
            if is_excluded_rel_path(&rel_path, &excluded_rel_paths) {
                continue;
            }
            let Some(ft) = child.file_type else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let is_dir = ft.is_dir();
            if IgnoreChain::is_ignored(active_chain.as_ref(), &rel_path, is_dir) {
                continue;
            }
            if is_dir {
                queue.push((child.path, rel_path, active_chain.clone()));
            } else if ft.is_file() {
                scanned_files += 1;
                if matches_search_needle(&rel_path, name, &needle, match_full_path)
                    && seen_matches.insert(rel_path.clone())
                {
                    total_matches += 1;
                    push_search_match(&mut heap, rel_path.clone(), "file");
                }
                record_matching_ancestors(
                    &rel_path,
                    &needle,
                    match_full_path,
                    &mut visited_ancestors,
                    &mut seen_matches,
                    &mut total_matches,
                    &mut heap,
                );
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

    Ok(finish_search_response(heap, total_matches, incomplete))
}

fn stamps_are_fresh(stamps: &[DirStamp]) -> bool {
    for stamp in stamps {
        let mtime = std::fs::metadata(&stamp.path)
            .ok()
            .and_then(|m| m.modified().ok());
        if mtime != stamp.mtime {
            return false;
        }
        let Ok(rd) = std::fs::read_dir(&stamp.path) else {
            return false;
        };
        let count = rd.take(MAX_DIR_SCAN_ENTRIES + 1).count();
        if count != stamp.entry_count {
            return false;
        }
    }
    true
}

fn scan_workspace_index_with_stamps(
    root: &Path,
) -> (Vec<FileRefCandidate>, Option<Vec<DirStamp>>) {
    let excluded: BTreeSet<&str> = DEFAULT_EXCLUDED_DIRS.iter().copied().collect();
    let canonical_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let root_chain = IgnoreChain::from_local_root(&canonical_root, true);
    let mut indexed = Vec::new();
    let mut stamps: Option<Vec<DirStamp>> = Some(Vec::new());
    let mut dirs = vec![(canonical_root, String::new(), root_chain)];
    let mut cursor = 0usize;

    while cursor < dirs.len() && indexed.len() < MAX_REF_ENTRIES {
        let (abs_dir, rel_dir, dir_chain) = dirs[cursor].clone();
        cursor += 1;
        let active_chain = if rel_dir.is_empty() {
            dir_chain
        } else {
            IgnoreChain::extend_local_dir(dir_chain, &abs_dir, &rel_dir, true)
        };
        let mtime = std::fs::metadata(&abs_dir)
            .ok()
            .and_then(|m| m.modified().ok());
        let Ok(rd) = std::fs::read_dir(&abs_dir) else {
            continue;
        };
        let mut raw_count = 0usize;
        let mut entries = Vec::new();
        for item in rd {
            raw_count += 1;
            if raw_count > MAX_DIR_SCAN_ENTRIES {
                break;
            }
            let Ok(e) = item else {
                continue;
            };
            let Some(name) = e.file_name().to_str().map(ToOwned::to_owned) else {
                continue;
            };
            let Ok(ft) = e.file_type() else {
                continue;
            };
            entries.push((name, e.path(), ft));
        }
        if let Some(ref mut list) = stamps {
            if list.len() < MAX_STAMPED_DIRS {
                list.push(DirStamp {
                    path: abs_dir.clone(),
                    mtime,
                    entry_count: raw_count,
                });
            } else {
                stamps = None;
            }
        }

        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, path, ft) in entries {
            if ft.is_symlink() || VCS_METADATA_DIRS.contains(&name.as_str()) {
                continue;
            }
            let rel = if rel_dir.is_empty() {
                name.clone()
            } else {
                format!("{rel_dir}/{name}")
            };
            let is_dir = ft.is_dir();
            if IgnoreChain::is_ignored(active_chain.as_ref(), &rel, is_dir) {
                continue;
            }
            if is_dir {
                if excluded.contains(name.as_str()) {
                    continue;
                }
                indexed.push(FileRefCandidate::new(rel.clone(), "directory"));
                dirs.push((path, rel, active_chain.clone()));
            } else if ft.is_file() {
                indexed.push(FileRefCandidate::new(rel, "file"));
            }
            if indexed.len() >= MAX_REF_ENTRIES {
                break;
            }
        }
    }
    (indexed, stamps)
}

#[cfg(test)]
fn scan_workspace_index(root: &Path) -> Vec<FileRefCandidate> {
    scan_workspace_index_with_stamps(root).0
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
        .take(MAX_DIR_SCAN_ENTRIES)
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
            candidates.push(FileRefCandidate::new(
                format!("{display_dir}{name}"),
                "directory",
            ));
        } else if ft.is_file() {
            candidates.push(FileRefCandidate::new(format!("{display_dir}{name}"), "file"));
        }
    }
    rank_candidates_borrowed(&candidates, fragment, MAX_REF_RESULTS)
        .into_iter()
        .cloned()
        .collect()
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

// ============================================================================
// Zero-clone borrowed candidate ranking (S7)
// ============================================================================

#[derive(Clone, Copy, Debug)]
struct RankedCandidateRef<'a> {
    score: i32,
    non_empty_query: bool,
    candidate: &'a FileRefCandidate,
}

impl PartialEq for RankedCandidateRef<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for RankedCandidateRef<'_> {}
impl PartialOrd for RankedCandidateRef<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for RankedCandidateRef<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        // Better candidates compare LESS (`Ordering::Less`), so a max-heap (`BinaryHeap`) keeps
        // the worst of the top-K at `peek()` for O(1) eviction!
        other
            .score
            .cmp(&self.score)
            .then_with(|| kind_rank(self.candidate.kind).cmp(&kind_rank(other.candidate.kind)))
            .then_with(|| {
                if self.non_empty_query {
                    self.candidate.path.len().cmp(&other.candidate.path.len())
                } else {
                    Ordering::Equal
                }
            })
            .then_with(|| self.candidate.path.cmp(&other.candidate.path))
    }
}

fn rank_global_candidates_borrowed<'a>(
    indexed: &'a [FileRefCandidate],
    query: &str,
    limit: usize,
) -> Vec<&'a FileRefCandidate> {
    let show_hidden = query.starts_with('.') || query.contains("/.");
    rank_filtered_borrowed(
        indexed.iter().filter(|c| show_hidden || !c.has_hidden_segment),
        query,
        limit,
    )
}

fn rank_candidates_borrowed<'a>(
    candidates: &'a [FileRefCandidate],
    query: &str,
    limit: usize,
) -> Vec<&'a FileRefCandidate> {
    rank_filtered_borrowed(candidates.iter(), query, limit)
}

fn rank_filtered_borrowed<'a>(
    iter: impl Iterator<Item = &'a FileRefCandidate>,
    query: &str,
    limit: usize,
) -> Vec<&'a FileRefCandidate> {
    if limit == 0 {
        return Vec::new();
    }
    let needle_lower = query.to_lowercase();
    let needle_is_ascii = needle_lower.is_ascii();
    let non_empty_query = !needle_lower.is_empty();
    let mut heap: BinaryHeap<RankedCandidateRef<'a>> = BinaryHeap::with_capacity(limit + 1);

    for candidate in iter {
        let Some(score) = score_candidate_normalized(candidate, &needle_lower, needle_is_ascii)
        else {
            continue;
        };
        let item = RankedCandidateRef {
            score,
            non_empty_query,
            candidate,
        };
        if heap.len() < limit {
            heap.push(item);
        } else if heap.peek().is_some_and(|worst| item < *worst) {
            heap.pop();
            heap.push(item);
        }
    }

    heap.into_sorted_vec()
        .into_iter()
        .map(|r| r.candidate)
        .collect()
}

#[cfg(test)]
fn rank_global_candidates(
    indexed: &[FileRefCandidate],
    query: &str,
    limit: usize,
) -> Vec<FileRefCandidate> {
    rank_global_candidates_borrowed(indexed, query, limit)
        .into_iter()
        .cloned()
        .collect()
}

fn score_candidate_normalized(
    candidate: &FileRefCandidate,
    needle_lower: &str,
    needle_is_ascii: bool,
) -> Option<i32> {
    if needle_lower.is_empty() {
        return Some(0);
    }
    let dir_bonus = if candidate.kind == "directory" { 25 } else { 0 };
    if needle_is_ascii && candidate.path.is_ascii() {
        let path = candidate.path.as_str();
        let name = path.rsplit('/').next().unwrap_or(path);
        if name.eq_ignore_ascii_case(needle_lower) {
            return Some(1000 + dir_bonus);
        }
        if starts_with_ascii_nocase(name.as_bytes(), needle_lower.as_bytes()) {
            return Some(900 + dir_bonus);
        }
        if contains_ascii_nocase(name.as_bytes(), needle_lower.as_bytes()) {
            return Some(700 + dir_bonus);
        }
        if contains_ascii_nocase(path.as_bytes(), needle_lower.as_bytes()) {
            return Some(500 + dir_bonus);
        }
        return subsequence_score_ascii_nocase(path.as_bytes(), needle_lower.as_bytes())
            .map(|sub| 300 + sub + dir_bonus);
    }

    let path_lower = candidate.path.to_lowercase();
    let name_lower = path_lower
        .rsplit('/')
        .next()
        .unwrap_or(path_lower.as_str());
    if name_lower == needle_lower {
        return Some(1000 + dir_bonus);
    }
    if name_lower.starts_with(needle_lower) {
        return Some(900 + dir_bonus);
    }
    if name_lower.contains(needle_lower) {
        return Some(700 + dir_bonus);
    }
    if path_lower.contains(needle_lower) {
        return Some(500 + dir_bonus);
    }
    subsequence_score(&path_lower, needle_lower).map(|sub| 300 + sub + dir_bonus)
}

fn starts_with_ascii_nocase(haystack: &[u8], needle_lower: &[u8]) -> bool {
    haystack.len() >= needle_lower.len()
        && haystack[..needle_lower.len()]
            .iter()
            .zip(needle_lower.iter())
            .all(|(h, n)| h.to_ascii_lowercase() == *n)
}

fn contains_ascii_nocase(haystack: &[u8], needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    haystack
        .windows(needle_lower.len())
        .any(|w| w.iter().zip(needle_lower).all(|(h, n)| h.to_ascii_lowercase() == *n))
}

fn contains_case_insensitive(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_ascii() && haystack.is_ascii() {
        contains_ascii_nocase(haystack.as_bytes(), needle_lower.as_bytes())
    } else {
        haystack.to_lowercase().contains(needle_lower)
    }
}

fn subsequence_score_ascii_nocase(target: &[u8], needle_lower: &[u8]) -> Option<i32> {
    let mut pos = 0usize;
    let mut gap = 0i32;
    for &nb in needle_lower {
        let rel = target[pos..]
            .iter()
            .position(|b| b.to_ascii_lowercase() == nb)?;
        gap += rel as i32;
        pos += rel + 1;
    }
    Some((100 - gap).max(0))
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

fn borrowed_candidates_to_json(items: &[&FileRefCandidate]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|c| json!({ "path": c.path, "kind": c.kind }))
            .collect(),
    )
}

fn owned_candidates_to_json(items: &[FileRefCandidate]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|c| json!({ "path": c.path, "kind": c.kind }))
            .collect(),
    )
}

fn browse_directory_level(raw_path: Option<&str>, home: &str) -> Result<Value, RemoteError> {
    const MAX_PICKER_DIRS: usize = 1000;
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
    let mut heap: BinaryHeap<NamedPathEntry> = BinaryHeap::with_capacity(MAX_PICKER_DIRS + 1);
    let mut dir_count = 0usize;
    let mut scan_seen = 0usize;
    let mut scan_capped = false;
    for entry in rd.flatten() {
        scan_seen += 1;
        if scan_seen > MAX_DIR_SCAN_ENTRIES {
            scan_capped = true;
            break;
        }
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        let child_path = entry.path();
        let is_dir = match entry.file_type() {
            Ok(ft) if ft.is_dir() => true,
            Ok(ft) if ft.is_symlink() => std::fs::metadata(&child_path).is_ok_and(|m| m.is_dir()),
            _ => false,
        };
        if !is_dir {
            continue;
        }
        dir_count += 1;
        let item = NamedPathEntry {
            name,
            path: child_path,
            file_type: None,
        };
        if heap.len() < MAX_PICKER_DIRS {
            heap.push(item);
        } else if heap.peek().is_some_and(|worst| item < *worst) {
            heap.pop();
            heap.push(item);
        }
    }
    let truncated = scan_capped || dir_count > MAX_PICKER_DIRS;
    let entries: Vec<Value> = heap
        .into_sorted_vec()
        .into_iter()
        .map(|item| {
            let hidden = item.name.starts_with('.');
            json!({
                "name": item.name,
                "path": item.path.to_string_lossy(),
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

pub(crate) fn clean_windows_verbatim(path: &Path) -> String {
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

fn probe_original_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // PNG IHDR: 8-byte signature + 4-byte length + b"IHDR" + u32 width + u32 height
    if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }
    // GIF87a / GIF89a: 6-byte magic + u16 LE width + u16 LE height
    if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }
    let _ = Reverse(0u8);
    None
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

    #[test]
    fn search_respects_nested_gitignore_negation_and_ignore_override() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".gitignore"), "*.log\n!keep.log\nsecret/\n").unwrap();
        std::fs::write(dir.path().join(".ignore"), "!rg-included.log\n").unwrap();
        std::fs::write(dir.path().join("drop.log"), b"x").unwrap();
        std::fs::write(dir.path().join("keep.log"), b"x").unwrap();
        std::fs::write(dir.path().join("rg-included.log"), b"x").unwrap();
        std::fs::create_dir_all(dir.path().join("secret")).unwrap();
        std::fs::write(dir.path().join("secret/inside.log"), b"x").unwrap();

        let res = search_workspace_files(dir.path(), "log", &[], false, true).unwrap();
        let paths: Vec<&str> = res["matches"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["path"].as_str())
            .collect();
        assert!(paths.contains(&"keep.log"), "{paths:?}");
        assert!(paths.contains(&"rg-included.log"), "{paths:?}");
        assert!(!paths.contains(&"drop.log"), "{paths:?}");
        assert!(!paths.contains(&"secret/inside.log"), "{paths:?}");
    }

    #[test]
    fn streaming_text_window_rejects_oversized_single_line_and_lookaheads_eof() {
        let dir = tempfile::tempdir().unwrap();
        let huge = dir.path().join("huge.js");
        std::fs::write(&huge, vec![b'a'; MAX_PAGE_BYTES + 64 * 1024]).unwrap();
        let err = read_text_window(&huge, "huge.js", 1, 100).unwrap_err();
        assert_eq!(err.code, "workspace-file/too-large");

        let exact = dir.path().join("two-lines.txt");
        std::fs::write(&exact, b"first\nsecond\n").unwrap();
        let page1 = read_text_window(&exact, "two-lines.txt", 1, 1).unwrap();
        assert_eq!(page1["text"], "first");
        assert_eq!(page1["eof"], false);

        let page2 = read_text_window(&exact, "two-lines.txt", 1, 2).unwrap();
        assert_eq!(page2["text"], "first\nsecond");
        assert_eq!(page2["eof"], true);
    }

    #[test]
    fn dir_stamps_detect_same_second_file_creation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"1").unwrap();
        let (_, stamps) = scan_workspace_index_with_stamps(dir.path());
        let stamps = stamps.expect("small workspace stamps");
        assert!(stamps_are_fresh(&stamps));

        // Create a second file immediately in the same millisecond/second.
        std::fs::write(dir.path().join("b.txt"), b"2").unwrap();
        assert!(!stamps_are_fresh(&stamps));
    }

    #[test]
    fn immutable_file_publication_persists_exact_binary_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let raw = vec![0x00, 0xff, 0xfe, 0x80, 0x13, 0x37];
        let digest = hex::encode(Sha256::digest(&raw));
        let id = MediaId::new(digest.clone()).unwrap();
        let fref = FileRef::new(id, "archive.bin", raw.len() as u64).unwrap();
        publish_immutable_file_attachment(dir.path(), &fref, &raw).unwrap();

        let disk_path = dir
            .path()
            .join("files")
            .join(&digest[..2])
            .join(&digest)
            .join("archive.bin");
        assert_eq!(std::fs::read(disk_path).unwrap(), raw);
    }
}
