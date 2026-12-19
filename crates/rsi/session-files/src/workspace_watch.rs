use crate::{FilesMutationError, mutations::validate_workspace_relative_path};
use serde::{Deserialize, Serialize};

/// Maximum queued events per active `files/watch/2` subscriber before signaling `rescan_required`.
pub const MAXIMUM_WATCH_QUEUE_EVENTS: usize = 128;

/// Maximum directory entries scanned per handle-confined external watch tick before `rescan_required`.
pub const MAXIMUM_WATCH_ENTRIES: usize = 2_048;

/// Information a watch consumer needs to refresh its view.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchScope {
    /// A file version or the namespace of one directory.
    Entry,
    /// Changes to the target and its descendants.
    Subtree,
}

/// Request payload for `files/watch/2`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchFilesRequest {
    /// Whether the consumer needs changed descendant paths.
    pub scope: WatchScope,
    /// Workspace-relative file or directory path (`""` names the root).
    pub path: String,
}

/// Change category reported by `files/watch/2`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchEventKind {
    /// Entry was created, modified, or moved into the watched scope.
    Changed,
    /// Entry was deleted or moved out of the watched scope.
    Removed,
}

/// One workspace-relative invalidation event emitted by `files/watch/2`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchFileEvent {
    /// Workspace-relative `/`-separated path.
    pub path: String,
    /// Change category.
    pub kind: WatchEventKind,
    /// Current opaque version token when the target exists as a regular file.
    pub version: Option<String>,
}

/// Streamed frame emitted by `files/watch/2`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WatchFilesFrame {
    /// Initial handshake confirming watch admission and baseline version.
    Ready {
        /// Watched workspace-relative path (`""` for workspace root).
        path: String,
        /// Baseline version when watching a single existing regular file.
        version: Option<String>,
    },
    /// Coalesced batch of changes; `rescan_required` indicates bounded overflow or entry-cap truncation.
    Changes {
        /// Ordered change events (bounded by `MAXIMUM_WATCH_QUEUE_EVENTS`).
        events: Vec<WatchFileEvent>,
        /// True when queued events or directory entry bounds overflowed and callers must relist/reread.
        rescan_required: bool,
    },
}

pub(crate) fn validate_watch_request(
    request: &WatchFilesRequest,
) -> std::result::Result<(), FilesMutationError> {
    rsi_counters::observe!(Verification);
    validate_workspace_relative_path(&request.path, true)
}
