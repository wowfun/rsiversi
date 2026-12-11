//! Handle-relative, symlink-safe workspace file mutations under explicit Session write authority.
use base64::Engine as _;
use rsi_files_native_fs::{
    Directory, DirectoryCreationError, EntryKind, FileStamp, create_directory_no_follow,
    create_relative_workspace_file_no_follow, file_stamp, is_link_rejection,
    open_absolute_directory_no_follow, open_relative_directory_no_follow,
    open_relative_file_no_follow, remove_child_tree_no_follow,
};
use rsi_files_protocol::MAXIMUM_FILE_PATH_BYTES;
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    io::Write as _,
    path::Path,
};
use tokio_util::sync::CancellationToken;

/// Maximum raw file bytes accepted by `files/create/1` and `files/write/1`.
pub const MAXIMUM_WRITE_FILE_BYTES: usize = crate::MAXIMUM_PREVIEW_BYTES;

/// Maximum encoded base64 payload bytes for `MAXIMUM_WRITE_FILE_BYTES`.
pub(crate) const MAXIMUM_WRITE_BASE64_BYTES: usize = MAXIMUM_WRITE_FILE_BYTES.div_ceil(3) * 4;

/// Closed entry kind for workspace mutations.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CreateEntryKind {
    /// Regular workspace file.
    File,
    /// Workspace directory.
    Directory,
}

/// Closed domain failure for workspace file mutations and watch streams.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum FilesMutationError {
    /// Request failed wire or path validation.
    #[error("invalid workspace file request: {message}")]
    Invalid {
        /// Bounded validation explanation.
        message: String,
    },
    /// Session sandbox is read-only and refuses filesystem mutations.
    #[error("session is read-only; workspace mutations are forbidden")]
    ReadOnly,
    /// Path attempted to escape the Session workspace root.
    #[error("path escapes the session workspace")]
    OutsideWorkspace,
    /// Operation encountered a symbolic link or reparse point.
    #[error("symbolic link traversal or mutation is forbidden")]
    SymlinkRejected,
    /// Destination already exists and replacement was not requested.
    #[error("destination entry already exists")]
    AlreadyExists,
    /// Target path does not exist inside the workspace.
    #[error("workspace entry does not exist")]
    NotFound,
    /// Target exists but is not a regular file.
    #[error("target entry is not a regular file")]
    NotRegularFile,
    /// Target exists but is not a directory.
    #[error("target entry is not a directory")]
    NotDirectory,
    /// Directory removal requested without `recursive: true` on a non-empty directory.
    #[error("directory is not empty")]
    DirectoryNotEmpty,
    /// File changed since the caller's `expected_version`.
    #[error("file version changed; refresh before writing")]
    VersionMismatch {
        /// Current opaque version token when the regular file still exists.
        current_version: Option<String>,
    },
    /// Content exceeds the configured mutation byte limit.
    #[error("file content exceeds maximum of {maximum} bytes")]
    TooLarge {
        /// Allowed byte ceiling.
        maximum: usize,
    },
    /// Operation target is outside local workspace support (e.g. remote SSH isolation).
    #[error("workspace operation is not supported for this execution target")]
    UnsupportedTarget,
    /// Concurrency or watcher capacity exhausted.
    #[error("workspace file mutation capacity exhausted")]
    Capacity,
    /// Operation cancelled by caller, device revocation, or Session retirement.
    #[error("workspace file operation cancelled")]
    Cancelled,
    /// Outcome could not be verified after admission; do not blindly replay destructive operations.
    #[error("workspace file operation outcome is unknown")]
    OutcomeUnknown,
    /// Native filesystem I/O failure.
    #[error("workspace filesystem I/O failed: {message}")]
    Io {
        /// Bounded I/O category description.
        message: String,
    },
}

/// Combined domain and API transport error for workspace mutations and watches.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SessionFilesMutationError {
    /// Domain failure from authorization, confinement, or filesystem state.
    #[error(transparent)]
    Mutation(#[from] FilesMutationError),
    /// Transport, authentication, or API capacity failure.
    #[error(transparent)]
    Api(#[from] rsi_api_protocol::ApiError),
}

/// Request payload for `files/create/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateFileRequest {
    /// Workspace-relative `/`-separated path to create.
    pub path: String,
    /// Regular file or directory.
    pub kind: CreateEntryKind,
    /// Whether missing intermediate directories should be created safely.
    #[serde(default)]
    pub create_parents: bool,
    /// Optional base64-encoded initial bytes (valid only for `CreateEntryKind::File`).
    #[serde(default)]
    pub content_base64: Option<String>,
}

/// Request payload for `files/write/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteFileRequest {
    /// Workspace-relative `/`-separated regular file path.
    pub path: String,
    /// Base64-encoded complete file bytes (`<= 16 MiB` decoded).
    pub content_base64: String,
    /// Whether missing intermediate directories should be created safely.
    #[serde(default)]
    pub create_parents: bool,
    /// Optional optimistic-concurrency version returned by a prior mutation or watch event.
    #[serde(default)]
    pub expected_version: Option<String>,
}

/// Request payload for `files/rename/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameEntryRequest {
    /// Existing workspace-relative `/`-separated source path.
    pub from: String,
    /// New workspace-relative `/`-separated destination path.
    pub to: String,
    /// Whether an existing same-kind destination may be replaced atomically.
    #[serde(default)]
    pub replace: bool,
}

/// Request payload for `files/delete/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteEntryRequest {
    /// Existing workspace-relative `/`-separated path to remove.
    pub path: String,
    /// Whether non-empty directories may be removed recursively without following links.
    #[serde(default)]
    pub recursive: bool,
}

/// Receipt returned by `files/create/1` and `files/write/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileMutationReceipt {
    /// Normalized workspace-relative path.
    pub path: String,
    /// Entry kind created or written.
    pub kind: CreateEntryKind,
    /// Opaque `FileStamp`-derived version token for regular files.
    pub version: Option<String>,
    /// Written regular-file byte count (`0` for directories).
    pub bytes: u64,
}

/// Receipt returned by `files/rename/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameEntryReceipt {
    /// Previous workspace-relative path.
    pub from: String,
    /// New workspace-relative path.
    pub to: String,
    /// Moved entry kind.
    pub kind: CreateEntryKind,
    /// Opaque `FileStamp`-derived version token when the moved entry is a regular file.
    pub version: Option<String>,
}

/// Receipt returned by `files/delete/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteEntryReceipt {
    /// Removed workspace-relative path.
    pub path: String,
}

/// Opaque version from the complete opened-file stamp.
pub(crate) fn stamp_version(stamp: &FileStamp) -> String {
    format!(
        "{:x}:{:x}:{:x}:{:x}:{:x}:{}",
        stamp.len,
        stamp.modified.0,
        stamp.modified.1,
        stamp.changed.0,
        stamp.changed.1,
        hex::encode(stamp.file_id)
    )
}

#[test]
fn same_length_files_with_distinct_subsecond_status_changes_have_distinct_versions() {
    let earlier = FileStamp {
        len: 4,
        modified: (100, 0),
        changed: (101, 20),
        file_id: [3; 24],
    };
    let later = FileStamp { changed: (101, 21), ..earlier };
    assert_ne!(stamp_version(&earlier), stamp_version(&later));
}

/// Validates a `/`-separated workspace-relative path and returns its normal path segments.
pub(crate) fn validate_workspace_relative_path(
    path: &str,
    allow_empty: bool,
) -> std::result::Result<Vec<&str>, FilesMutationError> {
    if path.is_empty() {
        return if allow_empty {
            Ok(Vec::new())
        } else {
            Err(FilesMutationError::Invalid {
                message: "workspace path must not be empty".into(),
            })
        };
    }
    if path.len() > MAXIMUM_FILE_PATH_BYTES {
        return Err(FilesMutationError::Invalid {
            message: "workspace path exceeds maximum length".into(),
        });
    }
    if path.contains('\0') {
        return Err(FilesMutationError::Invalid {
            message: "workspace path must not contain NUL".into(),
        });
    }
    if path.starts_with('/')
        || path.starts_with('\\')
        || (path.len() >= 2 && path.as_bytes()[0].is_ascii_alphabetic() && path.as_bytes()[1] == b':')
    {
        return Err(FilesMutationError::OutsideWorkspace);
    }
    if path.contains('\\') {
        return Err(FilesMutationError::Invalid {
            message: "workspace path must use `/` separators".into(),
        });
    }
    let mut segments = Vec::new();
    for segment in path.split('/') {
        if segment == ".." {
            return Err(FilesMutationError::OutsideWorkspace);
        }
        if segment.is_empty() || segment == "." {
            return Err(FilesMutationError::Invalid {
                message: "workspace path contains empty or `.` segment".into(),
            });
        }
        segments.push(segment);
    }
    Ok(segments)
}

pub(crate) fn validate_create_request(
    request: &CreateFileRequest,
) -> std::result::Result<(), FilesMutationError> {
    let _ = validate_workspace_relative_path(&request.path, false)?;
    if let Some(encoded) = &request.content_base64 {
        if request.kind != CreateEntryKind::File {
            return Err(FilesMutationError::Invalid {
                message: "directories cannot specify initial file content".into(),
            });
        }
        if encoded.len() > MAXIMUM_WRITE_BASE64_BYTES {
            return Err(FilesMutationError::TooLarge {
                maximum: MAXIMUM_WRITE_FILE_BYTES,
            });
        }
    }
    Ok(())
}

pub(crate) fn validate_write_request(
    request: &WriteFileRequest,
) -> std::result::Result<(), FilesMutationError> {
    let _ = validate_workspace_relative_path(&request.path, false)?;
    if request.content_base64.len() > MAXIMUM_WRITE_BASE64_BYTES {
        return Err(FilesMutationError::TooLarge {
            maximum: MAXIMUM_WRITE_FILE_BYTES,
        });
    }
    Ok(())
}

pub(crate) fn validate_rename_request(
    request: &RenameEntryRequest,
) -> std::result::Result<(), FilesMutationError> {
    let _ = validate_workspace_relative_path(&request.from, false)?;
    let _ = validate_workspace_relative_path(&request.to, false)?;
    if request.from == request.to {
        return Err(FilesMutationError::Invalid {
            message: "rename source and destination must differ".into(),
        });
    }
    if request.to.starts_with(&request.from)
        && request.to.as_bytes().get(request.from.len()) == Some(&b'/')
    {
        return Err(FilesMutationError::Invalid {
            message: "cannot move a directory into its own descendant".into(),
        });
    }
    Ok(())
}

pub(crate) fn validate_delete_request(
    request: &DeleteEntryRequest,
) -> std::result::Result<(), FilesMutationError> {
    let _ = validate_workspace_relative_path(&request.path, false)?;
    Ok(())
}

fn decode_bounded_base64(encoded: &str) -> std::result::Result<Vec<u8>, FilesMutationError> {
    if encoded.len() > MAXIMUM_WRITE_BASE64_BYTES {
        return Err(FilesMutationError::TooLarge {
            maximum: MAXIMUM_WRITE_FILE_BYTES,
        });
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.as_bytes())
        .map_err(|_| FilesMutationError::Invalid {
            message: "invalid base64 file content".into(),
        })?;
    if bytes.len() > MAXIMUM_WRITE_FILE_BYTES {
        return Err(FilesMutationError::TooLarge {
            maximum: MAXIMUM_WRITE_FILE_BYTES,
        });
    }
    Ok(bytes)
}

fn map_io_error(error: &std::io::Error) -> FilesMutationError {
    if is_link_rejection(error) {
        return FilesMutationError::SymlinkRejected;
    }
    match error.kind() {
        std::io::ErrorKind::NotFound => FilesMutationError::NotFound,
        std::io::ErrorKind::AlreadyExists => FilesMutationError::AlreadyExists,
        std::io::ErrorKind::DirectoryNotEmpty => FilesMutationError::DirectoryNotEmpty,
        std::io::ErrorKind::NotADirectory => FilesMutationError::NotDirectory,
        std::io::ErrorKind::IsADirectory => FilesMutationError::NotRegularFile,
        std::io::ErrorKind::InvalidInput => FilesMutationError::Invalid {
            message: error.to_string(),
        },
        _ => FilesMutationError::Io {
            message: error.kind().to_string(),
        },
    }
}

fn open_workspace_root(root: &Path) -> std::result::Result<Directory, FilesMutationError> {
    open_absolute_directory_no_follow(root).map_err(|error| map_io_error(&error))
}

fn descend_parent_dir(
    root: &Directory,
    parent_segments: &[&str],
    create_parents: bool,
    cancel: &CancellationToken,
) -> std::result::Result<Directory, FilesMutationError> {
    let mut current = root.try_clone().map_err(|error| map_io_error(&error))?;
    for segment in parent_segments {
        if cancel.is_cancelled() {
            return Err(FilesMutationError::Cancelled);
        }
        current = match open_relative_directory_no_follow(&current, Path::new(segment)) {
            Ok(child) => child,
            Err(error) if is_link_rejection(&error) => {
                return Err(FilesMutationError::SymlinkRejected);
            }
            Err(error) if create_parents && error.kind() == std::io::ErrorKind::NotFound => {
                match create_directory_no_follow(&current, OsStr::new(segment)) {
                    Ok(child) => {
                        current.sync_all().map_err(|err| map_io_error(&err))?;
                        child
                    }
                    Err(DirectoryCreationError::NotCreated(err))
                        if err.kind() == std::io::ErrorKind::AlreadyExists =>
                    {
                        open_relative_directory_no_follow(&current, Path::new(segment))
                            .map_err(|err2| map_io_error(&err2))?
                    }
                    Err(DirectoryCreationError::NotCreated(err))
                    | Err(DirectoryCreationError::Created(err)) => {
                        return Err(map_io_error(&err));
                    }
                }
            }
            Err(error) => return Err(map_io_error(&error)),
        };
    }
    Ok(current)
}

struct StagedTempGuard<'a> {
    parent: &'a Directory,
    tmp_name: String,
    armed: bool,
}

impl Drop for StagedTempGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.parent.remove_child(Path::new(&self.tmp_name));
        }
    }
}

fn stage_and_publish_file(
    parent: &Directory,
    leaf: &str,
    content: &[u8],
    replace: bool,
    cancel: &CancellationToken,
) -> std::result::Result<String, FilesMutationError> {
    if cancel.is_cancelled() {
        return Err(FilesMutationError::Cancelled);
    }
    let mut nonce = [0_u8; 16];
    getrandom::fill(&mut nonce).map_err(|_| FilesMutationError::Io {
        message: "entropy unavailable".into(),
    })?;
    let tmp_name = format!(".rsi-tmp-{}", hex::encode(nonce));
    let mut staged = create_relative_workspace_file_no_follow(parent, Path::new(&tmp_name))
        .map_err(|error| map_io_error(&error))?;
    let mut guard = StagedTempGuard {
        parent,
        tmp_name: tmp_name.clone(),
        armed: true,
    };
    for chunk in content.chunks(128 * 1024) {
        if cancel.is_cancelled() {
            return Err(FilesMutationError::Cancelled);
        }
        staged
            .write_all(chunk)
            .map_err(|error| map_io_error(&error))?;
    }
    staged.sync_all().map_err(|error| map_io_error(&error))?;
    drop(staged);

    if cancel.is_cancelled() {
        return Err(FilesMutationError::Cancelled);
    }
    parent
        .move_workspace_child(
            Path::new(&tmp_name),
            parent,
            Path::new(leaf),
            EntryKind::File,
            replace,
        )
        .map_err(|error| map_io_error(&error))?;
    guard.armed = false;
    parent.sync_all().map_err(|error| map_io_error(&error))?;

    let opened =
        open_relative_file_no_follow(parent, Path::new(leaf)).map_err(|error| map_io_error(&error))?;
    let stamp = file_stamp(&opened).map_err(|error| map_io_error(&error))?;
    Ok(stamp_version(&stamp))
}

pub(crate) fn execute_create(
    root_path: &Path,
    request: &CreateFileRequest,
    cancel: &CancellationToken,
) -> std::result::Result<FileMutationReceipt, FilesMutationError> {
    validate_create_request(request)?;
    let segments = validate_workspace_relative_path(&request.path, false)?;
    let (leaf, parent_segments) = segments.split_last().ok_or_else(|| FilesMutationError::Invalid {
        message: "workspace path must not be empty".into(),
    })?;
    let content = match &request.content_base64 {
        Some(encoded) => decode_bounded_base64(encoded)?,
        None => Vec::new(),
    };
    let root = open_workspace_root(root_path)?;
    let parent = descend_parent_dir(&root, parent_segments, request.create_parents, cancel)?;
    match parent.child_kind(Path::new(leaf)) {
        Ok(EntryKind::Link) => return Err(FilesMutationError::SymlinkRejected),
        Ok(_) => return Err(FilesMutationError::AlreadyExists),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(map_io_error(&error)),
    }
    match request.kind {
        CreateEntryKind::Directory => {
            if cancel.is_cancelled() {
                return Err(FilesMutationError::Cancelled);
            }
            let _created = create_directory_no_follow(&parent, OsStr::new(leaf)).map_err(|err| {
                match err {
                    DirectoryCreationError::NotCreated(io_err)
                    | DirectoryCreationError::Created(io_err) => map_io_error(&io_err),
                }
            })?;
            parent.sync_all().map_err(|error| map_io_error(&error))?;
            Ok(FileMutationReceipt {
                path: request.path.clone(),
                kind: CreateEntryKind::Directory,
                version: None,
                bytes: 0,
            })
        }
        CreateEntryKind::File => {
            let version = stage_and_publish_file(&parent, leaf, &content, false, cancel)?;
            Ok(FileMutationReceipt {
                path: request.path.clone(),
                kind: CreateEntryKind::File,
                version: Some(version),
                bytes: content.len() as u64,
            })
        }
    }
}

pub(crate) fn execute_write(
    root_path: &Path,
    request: &WriteFileRequest,
    cancel: &CancellationToken,
) -> std::result::Result<FileMutationReceipt, FilesMutationError> {
    validate_write_request(request)?;
    let segments = validate_workspace_relative_path(&request.path, false)?;
    let (leaf, parent_segments) = segments.split_last().ok_or_else(|| FilesMutationError::Invalid {
        message: "workspace path must not be empty".into(),
    })?;
    let content = decode_bounded_base64(&request.content_base64)?;
    let root = open_workspace_root(root_path)?;
    let parent = descend_parent_dir(&root, parent_segments, request.create_parents, cancel)?;
    match parent.child_kind(Path::new(leaf)) {
        Ok(EntryKind::Link) => return Err(FilesMutationError::SymlinkRejected),
        Ok(EntryKind::Directory | EntryKind::Other) => {
            return Err(FilesMutationError::NotRegularFile);
        }
        Ok(EntryKind::File) => {
            if let Some(expected) = &request.expected_version {
                let current_file = open_relative_file_no_follow(&parent, Path::new(leaf))
                    .map_err(|error| map_io_error(&error))?;
                let current_version =
                    stamp_version(&file_stamp(&current_file).map_err(|error| map_io_error(&error))?);
                if &current_version != expected {
                    return Err(FilesMutationError::VersionMismatch {
                        current_version: Some(current_version),
                    });
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if request.expected_version.is_some() {
                return Err(FilesMutationError::VersionMismatch {
                    current_version: None,
                });
            }
        }
        Err(error) => return Err(map_io_error(&error)),
    }
    let version = stage_and_publish_file(&parent, leaf, &content, true, cancel)?;
    Ok(FileMutationReceipt {
        path: request.path.clone(),
        kind: CreateEntryKind::File,
        version: Some(version),
        bytes: content.len() as u64,
    })
}

pub(crate) fn execute_rename(
    root_path: &Path,
    request: &RenameEntryRequest,
    cancel: &CancellationToken,
) -> std::result::Result<RenameEntryReceipt, FilesMutationError> {
    validate_rename_request(request)?;
    let from_segments = validate_workspace_relative_path(&request.from, false)?;
    let to_segments = validate_workspace_relative_path(&request.to, false)?;
    let (from_leaf, from_parents) =
        from_segments
            .split_last()
            .ok_or_else(|| FilesMutationError::Invalid {
                message: "rename source path must not be empty".into(),
            })?;
    let (to_leaf, to_parents) =
        to_segments
            .split_last()
            .ok_or_else(|| FilesMutationError::Invalid {
                message: "rename destination path must not be empty".into(),
            })?;

    let root = open_workspace_root(root_path)?;
    let from_dir = descend_parent_dir(&root, from_parents, false, cancel)?;
    let src_kind = match from_dir.child_kind(Path::new(from_leaf)) {
        Ok(EntryKind::Link) => return Err(FilesMutationError::SymlinkRejected),
        Ok(EntryKind::File) => EntryKind::File,
        Ok(EntryKind::Directory) => EntryKind::Directory,
        Ok(EntryKind::Other) => {
            return Err(FilesMutationError::Invalid {
                message: "only regular files and directories can be renamed".into(),
            });
        }
        Err(error) => return Err(map_io_error(&error)),
    };
    let to_dir = descend_parent_dir(&root, to_parents, false, cancel)?;
    match to_dir.child_kind(Path::new(to_leaf)) {
        Ok(EntryKind::Link) => return Err(FilesMutationError::SymlinkRejected),
        Ok(_) if !request.replace => return Err(FilesMutationError::AlreadyExists),
        Ok(existing) if existing != src_kind => {
            return Err(if src_kind == EntryKind::File {
                FilesMutationError::NotRegularFile
            } else {
                FilesMutationError::NotDirectory
            });
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(map_io_error(&error)),
    }
    if cancel.is_cancelled() {
        return Err(FilesMutationError::Cancelled);
    }
    from_dir
        .move_workspace_child(
            Path::new(from_leaf),
            &to_dir,
            Path::new(to_leaf),
            src_kind,
            request.replace,
        )
        .map_err(|error| map_io_error(&error))?;
    from_dir.sync_all().map_err(|error| map_io_error(&error))?;
    if from_parents != to_parents {
        to_dir.sync_all().map_err(|error| map_io_error(&error))?;
    }
    let (kind, version) = if src_kind == EntryKind::File {
        let opened = open_relative_file_no_follow(&to_dir, Path::new(to_leaf))
            .map_err(|error| map_io_error(&error))?;
        let stamp = file_stamp(&opened).map_err(|error| map_io_error(&error))?;
        (CreateEntryKind::File, Some(stamp_version(&stamp)))
    } else {
        (CreateEntryKind::Directory, None)
    };
    Ok(RenameEntryReceipt {
        from: request.from.clone(),
        to: request.to.clone(),
        kind,
        version,
    })
}

pub(crate) fn execute_delete(
    root_path: &Path,
    request: &DeleteEntryRequest,
    cancel: &CancellationToken,
) -> std::result::Result<DeleteEntryReceipt, FilesMutationError> {
    validate_delete_request(request)?;
    let segments = validate_workspace_relative_path(&request.path, false)?;
    let (leaf, parent_segments) = segments.split_last().ok_or_else(|| FilesMutationError::Invalid {
        message: "delete path must not be empty".into(),
    })?;
    let root = open_workspace_root(root_path)?;
    let parent = descend_parent_dir(&root, parent_segments, false, cancel)?;
    if cancel.is_cancelled() {
        return Err(FilesMutationError::Cancelled);
    }
    match parent.child_kind(Path::new(leaf)) {
        Ok(EntryKind::Link) => return Err(FilesMutationError::SymlinkRejected),
        Ok(EntryKind::File) => {
            parent
                .remove_child(Path::new(leaf))
                .map_err(|error| map_io_error(&error))?;
        }
        Ok(EntryKind::Directory) => {
            if request.recursive {
                #[cfg(unix)]
                remove_child_tree_no_follow(parent.into_std_file(), OsStr::new(leaf))
                    .map_err(|error| map_io_error(&error))?;
                #[cfg(windows)]
                remove_child_tree_no_follow(&parent, OsStr::new(leaf))
                    .map_err(|error| map_io_error(&error))?;
                return Ok(DeleteEntryReceipt {
                    path: request.path.clone(),
                });
            }
            parent
                .remove_empty_directory(Path::new(leaf))
                .map_err(|error| map_io_error(&error))?;
        }
        Ok(EntryKind::Other) => {
            return Err(FilesMutationError::Invalid {
                message: "only regular files and directories can be deleted".into(),
            });
        }
        Err(error) => return Err(map_io_error(&error)),
    }
    parent.sync_all().map_err(|error| map_io_error(&error))?;
    Ok(DeleteEntryReceipt {
        path: request.path.clone(),
    })
}
