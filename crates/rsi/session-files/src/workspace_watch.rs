//! Bounded, symlink-safe Session-authorized workspace watch hub and external stamp scanner.
use crate::mutations::{
    FilesMutationError, stamp_version, validate_workspace_relative_path,
};
use rsi_files_native_fs::{
    EntryKind, file_stamp, is_link_rejection, open_absolute_directory_no_follow,
    open_relative_directory_no_follow, open_relative_file_no_follow,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::{Notify, mpsc};

/// Maximum queued events per active `files/watch/1` subscriber before signaling `rescan_required`.
pub const MAXIMUM_WATCH_QUEUE_EVENTS: usize = 128;

/// Maximum directory entries scanned per handle-confined external watch tick before `rescan_required`.
pub const MAXIMUM_WATCH_ENTRIES: usize = 2_048;

/// Request payload for `files/watch/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchFilesRequest {
    /// Workspace-relative `/`-separated file or directory path (`""` watches the entire workspace).
    #[serde(default)]
    pub path: String,
}

/// Change category reported by `files/watch/1`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchEventKind {
    /// Entry was created, modified, or moved into the watched scope.
    Changed,
    /// Entry was deleted or moved out of the watched scope.
    Removed,
}

/// One workspace-relative invalidation event emitted by `files/watch/1`.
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

/// Streamed frame emitted by `files/watch/1`.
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
    let _ = validate_workspace_relative_path(&request.path, true)?;
    Ok(())
}

pub(crate) fn matches_watch_scope(watch_prefix: &str, event_path: &str) -> bool {
    if watch_prefix.is_empty() {
        return true;
    }
    event_path == watch_prefix
        || (event_path.starts_with(watch_prefix)
            && event_path.as_bytes().get(watch_prefix.len()) == Some(&b'/'))
        || (watch_prefix.starts_with(event_path)
            && watch_prefix.as_bytes().get(event_path.len()) == Some(&b'/'))
}

#[derive(Debug)]
struct WatchSubscriber {
    watch_prefix: String,
    tx: mpsc::Sender<WatchFileEvent>,
    overflowed: Arc<AtomicBool>,
    overflow_notify: Arc<Notify>,
}

/// Process-local broadcast hub for immediate invalidation of local workspace mutations.
#[derive(Debug, Default)]
pub(crate) struct WatchHub {
    roots: Mutex<BTreeMap<String, Vec<WatchSubscriber>>>,
}

pub(crate) struct WatchRegistration {
    pub rx: mpsc::Receiver<WatchFileEvent>,
    pub overflowed: Arc<AtomicBool>,
    pub overflow_notify: Arc<Notify>,
}

impl WatchHub {
    pub(crate) fn subscribe(&self, canonical_cwd: &str, watch_prefix: String) -> WatchRegistration {
        let (tx, rx) = mpsc::channel(MAXIMUM_WATCH_QUEUE_EVENTS);
        let overflowed = Arc::new(AtomicBool::new(false));
        let overflow_notify = Arc::new(Notify::new());
        let mut roots = self
            .roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let list = roots.entry(canonical_cwd.to_owned()).or_default();
        list.retain(|sub| !sub.tx.is_closed());
        list.push(WatchSubscriber {
            watch_prefix,
            tx,
            overflowed: overflowed.clone(),
            overflow_notify: overflow_notify.clone(),
        });
        WatchRegistration {
            rx,
            overflowed,
            overflow_notify,
        }
    }

    pub(crate) fn notify_local(&self, canonical_cwd: &str, events: &[WatchFileEvent]) {
        if events.is_empty() {
            return;
        }
        let mut roots = self
            .roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(list) = roots.get_mut(canonical_cwd) else {
            return;
        };
        list.retain(|sub| !sub.tx.is_closed());
        for sub in list.iter() {
            for event in events {
                if !matches_watch_scope(&sub.watch_prefix, &event.path) {
                    continue;
                }
                match sub.tx.try_send(event.clone()) {
                    Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => {}
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        sub.overflowed.store(true, Ordering::Release);
                        sub.overflow_notify.notify_one();
                    }
                }
            }
        }
        if list.is_empty() {
            roots.remove(canonical_cwd);
        }
    }

    pub(crate) fn clear(&self) {
        self.roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

pub(crate) struct WatchedSnapshot {
    pub entries: BTreeMap<String, String>,
    pub target_version: Option<String>,
    pub truncated: bool,
}

fn map_scan_error(error: &std::io::Error) -> FilesMutationError {
    if is_link_rejection(error) {
        return FilesMutationError::SymlinkRejected;
    }
    match error.kind() {
        std::io::ErrorKind::NotFound => FilesMutationError::NotFound,
        _ => FilesMutationError::Io {
            message: error.kind().to_string(),
        },
    }
}

/// Captures a bounded, symlink-free `FileStamp` snapshot of `watch_path` under `root_path`.
pub(crate) fn scan_watched_snapshot(
    root_path: &Path,
    watch_path: &str,
) -> std::result::Result<WatchedSnapshot, FilesMutationError> {
    let segments = validate_workspace_relative_path(watch_path, true)?;
    let root = open_absolute_directory_no_follow(root_path).map_err(|err| map_scan_error(&err))?;

    let mut entries = BTreeMap::new();
    let start_dir = if let Some((leaf, parents)) = segments.split_last() {
        let mut parent = root;
        for seg in parents {
            parent = open_relative_directory_no_follow(&parent, Path::new(seg))
                .map_err(|err| map_scan_error(&err))?;
        }
        match parent.child_kind(Path::new(leaf)) {
            Ok(EntryKind::Link) => return Err(FilesMutationError::SymlinkRejected),
            Ok(EntryKind::File) => {
                let opened = open_relative_file_no_follow(&parent, Path::new(leaf))
                    .map_err(|err| map_scan_error(&err))?;
                let ver = stamp_version(&file_stamp(&opened).map_err(|err| map_scan_error(&err))?);
                entries.insert(watch_path.to_owned(), ver.clone());
                return Ok(WatchedSnapshot {
                    entries,
                    target_version: Some(ver),
                    truncated: false,
                });
            }
            Ok(EntryKind::Directory) => open_relative_directory_no_follow(&parent, Path::new(leaf))
                .map_err(|err| map_scan_error(&err))?,
            Ok(EntryKind::Other) => {
                return Ok(WatchedSnapshot {
                    entries,
                    target_version: None,
                    truncated: false,
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(WatchedSnapshot {
                    entries,
                    target_version: None,
                    truncated: false,
                });
            }
            Err(err) => return Err(map_scan_error(&err)),
        }
    } else {
        root
    };

    let mut queue = VecDeque::new();
    queue.push_back((watch_path.to_owned(), start_dir));
    let mut visited = 0usize;
    let mut truncated = false;

    while let Some((prefix, dir)) = queue.pop_front() {
        let Ok(iter) = dir.entries() else {
            continue;
        };
        let mut children = Vec::new();
        for item in iter {
            let Ok(entry) = item else { continue };
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if name_str.starts_with(".rsi-tmp-") || name_str == ".git" {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            children.push((name_str.to_owned(), kind));
        }
        children.sort_by(|a, b| a.0.cmp(&b.0));

        for (name, kind) in children {
            visited += 1;
            if visited > MAXIMUM_WATCH_ENTRIES {
                truncated = true;
                break;
            }
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            match kind {
                EntryKind::File => {
                    if let Ok(opened) = open_relative_file_no_follow(&dir, Path::new(&name))
                        && let Ok(stamp) = file_stamp(&opened)
                    {
                        entries.insert(rel, stamp_version(&stamp));
                    }
                }
                EntryKind::Directory => {
                    entries.insert(rel.clone(), "dir".into());
                    if let Ok(child_dir) = open_relative_directory_no_follow(&dir, Path::new(&name)) {
                        queue.push_back((rel, child_dir));
                    }
                }
                EntryKind::Link | EntryKind::Other => {}
            }
        }
        if truncated {
            break;
        }
    }

    Ok(WatchedSnapshot {
        entries,
        target_version: None,
        truncated,
    })
}

pub(crate) fn diff_snapshots(
    previous: &BTreeMap<String, String>,
    current: &BTreeMap<String, String>,
) -> (Vec<WatchFileEvent>, bool) {
    let mut events = Vec::new();
    let mut overflowed = false;

    for (path, cur_ver) in current {
        if previous.get(path) != Some(cur_ver) {
            if events.len() >= MAXIMUM_WATCH_QUEUE_EVENTS {
                overflowed = true;
                break;
            }
            events.push(WatchFileEvent {
                path: path.clone(),
                kind: WatchEventKind::Changed,
                version: (cur_ver != "dir").then(|| cur_ver.clone()),
            });
        }
    }
    if !overflowed {
        for path in previous.keys() {
            if !current.contains_key(path) {
                if events.len() >= MAXIMUM_WATCH_QUEUE_EVENTS {
                    overflowed = true;
                    break;
                }
                events.push(WatchFileEvent {
                    path: path.clone(),
                    kind: WatchEventKind::Removed,
                    version: None,
                });
            }
        }
    }
    (events, overflowed)
}
