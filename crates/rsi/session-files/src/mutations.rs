use rsi_files_protocol::MAXIMUM_FILE_PATH_BYTES;
use serde::{Deserialize, Serialize};

/// Maximum raw file bytes accepted by `files/create/2` and `files/write/2`.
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

/// Request payload for `files/create/2`.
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

/// Request payload for `files/write/2`.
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

/// Request payload for `files/rename/2`.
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

/// Request payload for `files/delete/2`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteEntryRequest {
    /// Existing workspace-relative `/`-separated path to remove.
    pub path: String,
    /// Whether non-empty directories may be removed recursively without following links.
    #[serde(default)]
    pub recursive: bool,
}

/// Receipt returned by `files/create/2` and `files/write/2`.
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

/// Receipt returned by `files/rename/2`.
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

/// Receipt returned by `files/delete/2`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteEntryReceipt {
    /// Removed workspace-relative path.
    pub path: String,
}

/// Validates a `/`-separated workspace-relative path.
pub(crate) fn validate_workspace_relative_path(
    path: &str,
    allow_empty: bool,
) -> std::result::Result<(), FilesMutationError> {
    rsi_counters::observe!(Verification);
    if path.is_empty() {
        return if allow_empty {
            Ok(())
        } else {
            Err(FilesMutationError::Invalid {
                message: "workspace path must not be empty".into(),
            })
        };
    }
    rsi_counters::observe!(Budgets);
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
        || (path.len() >= 2
            && path.as_bytes()[0].is_ascii_alphabetic()
            && path.as_bytes()[1] == b':')
    {
        return Err(FilesMutationError::OutsideWorkspace);
    }
    if path.contains('\\') {
        return Err(FilesMutationError::Invalid {
            message: "workspace path must use `/` separators".into(),
        });
    }
    for segment in path.split('/') {
        if segment == ".." {
            return Err(FilesMutationError::OutsideWorkspace);
        }
        if segment.is_empty() || segment == "." {
            return Err(FilesMutationError::Invalid {
                message: "workspace path contains empty or `.` segment".into(),
            });
        }
    }
    Ok(())
}

pub(crate) fn validate_create_request(
    request: &CreateFileRequest,
) -> std::result::Result<(), FilesMutationError> {
    rsi_counters::observe!(Verification);
    validate_workspace_relative_path(&request.path, false)?;
    if let Some(encoded) = &request.content_base64 {
        if request.kind != CreateEntryKind::File {
            return Err(FilesMutationError::Invalid {
                message: "directories cannot specify initial file content".into(),
            });
        }
        rsi_counters::observe!(Budgets);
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
    rsi_counters::observe!(Verification);
    validate_workspace_relative_path(&request.path, false)?;
    rsi_counters::observe!(Budgets);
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
    rsi_counters::observe!(Verification);
    validate_workspace_relative_path(&request.from, false)?;
    validate_workspace_relative_path(&request.to, false)?;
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
    rsi_counters::observe!(Verification);
    validate_workspace_relative_path(&request.path, false)
}
