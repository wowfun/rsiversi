//! Bounded, symlink-safe Session-authorized workspace watch hub and external stamp scanner.
use crate::mutations::{FilesMutationError, map_io_error, validate_workspace_relative_path};
use rsi_files_native_fs::{
    EntryKind, FileStamp, file_stamp, is_link_rejection, open_absolute_directory_no_follow,
    open_relative_directory_no_follow, open_relative_file_no_follow, stamp_version,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc;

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
    validate_workspace_relative_path(&request.path, true)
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
struct WatchTarget {
    root: Arc<str>,
    path: String,
}

#[derive(Debug)]
struct WatchSubscriber {
    target: Arc<WatchTarget>,
    // The final slot carries a rescan marker, even if the receiver is stalled.
    tx: mpsc::Sender<Option<WatchFileEvent>>,
}

/// Immediate invalidation for changes published through this Host.
#[derive(Debug, Default)]
pub(crate) struct WatchHub {
    roots: Mutex<BTreeMap<Arc<str>, Vec<WatchSubscriber>>>,
}

pub(crate) struct WatchRegistration {
    hub: Arc<WatchHub>,
    target: Arc<WatchTarget>,
    rx: mpsc::Receiver<Option<WatchFileEvent>>,
}

impl WatchHub {
    pub(crate) fn subscribe(self: &Arc<Self>, root: &str, path: String) -> WatchRegistration {
        let (tx, rx) = mpsc::channel(MAXIMUM_WATCH_QUEUE_EVENTS + 1);
        let target = Arc::new(WatchTarget {
            root: root.into(),
            path,
        });
        self.roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(target.root.clone())
            .or_default()
            .push(WatchSubscriber {
                target: target.clone(),
                tx,
            });
        WatchRegistration {
            hub: self.clone(),
            target,
            rx,
        }
    }

    pub(crate) fn notify_local<const N: usize>(
        &self,
        root: &str,
        changes: impl FnOnce() -> [WatchFileEvent; N],
    ) {
        let roots = self
            .roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(subscribers) = roots.get(root) else {
            return;
        };
        let events = changes();
        for sub in subscribers {
            for event in &events {
                if matches_watch_scope(&sub.target.path, &event.path)
                    && let Ok(slot) = sub.tx.try_reserve()
                {
                    slot.send((sub.tx.capacity() > 0).then(|| event.clone()));
                }
            }
        }
    }

    pub(crate) fn clear(&self) {
        self.roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

impl Drop for WatchRegistration {
    fn drop(&mut self) {
        self.rx.close();
        let mut roots = self
            .hub
            .roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(list) = roots.get_mut(&self.target.root) {
            list.retain(|sub| !sub.tx.is_closed());
            if list.is_empty() {
                roots.remove(&self.target.root);
            }
        }
    }
}

impl WatchRegistration {
    pub(crate) async fn scan(
        &self,
        job: tokio::sync::OwnedSemaphorePermit,
    ) -> Result<Result<WatchedSnapshot, FilesMutationError>, tokio::task::JoinError> {
        let target = self.target.clone();
        tokio::task::spawn_blocking(move || {
            let _job = job;
            scan_watched_snapshot(Path::new(&*target.root), &target.path)
        })
        .await
    }

    pub(crate) fn ready(&self, initial: &WatchedSnapshot) -> WatchFilesFrame {
        let path = &self.target.path;
        WatchFilesFrame::Ready {
            path: path.clone(),
            version: initial.entries.get(path).and_then(Observed::version),
        }
    }

    pub(crate) async fn changes(
        &mut self,
        baseline: &mut WatchedSnapshot,
        jobs: &Arc<tokio::sync::Semaphore>,
        ticks: &mut tokio::time::Interval,
    ) -> Option<WatchFilesFrame> {
        loop {
            tokio::select! {
                first = self.rx.recv() => {
                    let mut events = Vec::new();
                    let mut event = first?;
                    loop {
                        let Some(change) = event else { return Some(WatchFilesFrame::rescan()) };
                        if events.len() == MAXIMUM_WATCH_QUEUE_EVENTS {
                            return Some(WatchFilesFrame::rescan());
                        }
                        if change.path.len() >= self.target.path.len() {
                            baseline.apply(&change);
                        } else if change.kind == WatchEventKind::Removed {
                            baseline.entries.clear();
                        }
                        events.push(change);
                        let Ok(next) = self.rx.try_recv() else { break };
                        event = next;
                    }
                    return Some(WatchFilesFrame::Changes { events, rescan_required:false });
                }
                _ = ticks.tick() => {
                    let Ok(job) = jobs.clone().try_acquire_owned() else { continue };
                    let Ok(Ok(next)) = self.scan(job).await else {
                        return Some(WatchFilesFrame::rescan());
                    };
                    if let Some(frame) = baseline.update(next) {
                        return Some(frame);
                    }
                }
            }
        }
    }
}

impl WatchFilesFrame {
    pub(crate) fn rescan() -> Self {
        Self::Changes {
            events: Vec::new(),
            rescan_required: true,
        }
    }
}

#[derive(PartialEq, Eq)]
enum Observed {
    Directory,
    File(FileStamp),
    // Compared once, on the next successful scan following a local mutation.
    Published(String),
}

impl Observed {
    fn version(&self) -> Option<String> {
        match self {
            Self::Directory => None,
            Self::File(stamp) => Some(stamp_version(stamp)),
            Self::Published(version) => Some(version.clone()),
        }
    }

    fn matches(&self, previous: &Self) -> bool {
        match (self, previous) {
            (Self::File(stamp), Self::Published(token)) => stamp_version(stamp) == *token,
            _ => self == previous,
        }
    }
}

#[derive(Default)]
pub(crate) struct WatchedSnapshot {
    entries: BTreeMap<String, Observed>,
    pub(crate) truncated: bool,
}

impl WatchedSnapshot {
    fn apply(&mut self, event: &WatchFileEvent) {
        if self.truncated {
            return;
        }
        match event.kind {
            WatchEventKind::Changed => {
                let value = event
                    .version
                    .clone()
                    .map_or(Observed::Directory, Observed::Published);
                self.entries.insert(event.path.clone(), value);
                if self.entries.len() > MAXIMUM_WATCH_ENTRIES {
                    self.entries.clear();
                    self.truncated = true;
                }
            }
            WatchEventKind::Removed => {
                if self.entries.remove(&event.path) == Some(Observed::Directory) {
                    let prefix = format!("{}/", event.path);
                    self.entries.retain(|key, _| !key.starts_with(&prefix));
                }
            }
        }
    }

    fn update(&mut self, next: Self) -> Option<WatchFilesFrame> {
        let previous = std::mem::replace(self, next);
        if self.truncated || previous.truncated {
            return Some(WatchFilesFrame::rescan());
        }
        let changed = self
            .entries
            .iter()
            .filter(|(path, current)| {
                !previous
                    .entries
                    .get(*path)
                    .is_some_and(|old| current.matches(old))
            })
            .map(|(path, current)| WatchFileEvent {
                kind: WatchEventKind::Changed,
                path: path.clone(),
                version: current.version(),
            });
        let removed = previous
            .entries
            .keys()
            .filter(|path| !self.entries.contains_key(*path))
            .map(|path| WatchFileEvent {
                kind: WatchEventKind::Removed,
                path: path.clone(),
                version: None,
            });
        let mut changes = changed.chain(removed);
        let events: Vec<_> = changes.by_ref().take(MAXIMUM_WATCH_QUEUE_EVENTS).collect();
        (!events.is_empty()).then(|| WatchFilesFrame::Changes {
            events,
            rescan_required: changes.next().is_some(),
        })
    }
}

// A listed child can disappear, become unreadable or be replaced by a link
// before its handle is opened. Other failures invalidate the whole scan.
fn listed_child<T>(result: std::io::Result<T>) -> Result<Option<T>, FilesMutationError> {
    use std::io::ErrorKind::{NotFound, PermissionDenied};
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error)
            if matches!(error.kind(), NotFound | PermissionDenied) || is_link_rejection(&error) =>
        {
            Ok(None)
        }
        Err(error) => Err(map_io_error(&error)),
    }
}

/// The request path has already passed workspace-relative validation at admission.
/// Reopen from the root on each scan so a moved parent cannot redirect the watch.
fn scan_watched_snapshot(
    root_path: &Path,
    watch_path: &str,
) -> Result<WatchedSnapshot, FilesMutationError> {
    let map_scan_error = |error| map_io_error(&error);
    let root = open_absolute_directory_no_follow(root_path).map_err(map_scan_error)?;
    let mut snapshot = WatchedSnapshot::default();
    let start = if watch_path.is_empty() {
        root
    } else {
        let (parent, leaf) = match watch_path.rsplit_once('/') {
            Some((parent, name)) => {
                match open_relative_directory_no_follow(&root, Path::new(parent)) {
                    Ok(parent) => (parent, Path::new(name)),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        return Ok(snapshot);
                    }
                    Err(error) => return Err(map_scan_error(error)),
                }
            }
            None => (root, Path::new(watch_path)),
        };
        match parent.child_kind(leaf) {
            Ok(EntryKind::Link) => return Err(FilesMutationError::SymlinkRejected),
            Ok(EntryKind::File) => {
                let file = open_relative_file_no_follow(&parent, leaf).map_err(map_scan_error)?;
                let stamp = file_stamp(&file).map_err(map_scan_error)?;
                snapshot
                    .entries
                    .insert(watch_path.to_owned(), Observed::File(stamp));
                return Ok(snapshot);
            }
            Ok(EntryKind::Directory) => {
                let dir =
                    open_relative_directory_no_follow(&parent, leaf).map_err(map_scan_error)?;
                snapshot
                    .entries
                    .insert(watch_path.to_owned(), Observed::Directory);
                dir
            }
            Ok(EntryKind::Other) => return Ok(snapshot),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(snapshot),
            Err(error) => return Err(map_scan_error(error)),
        }
    };

    let mut relative = watch_path.to_owned();
    let rows = start.entries().map_err(map_scan_error)?;
    let mut stack = vec![(start, rows, relative.len())];
    let mut remaining = MAXIMUM_WATCH_ENTRIES - snapshot.entries.len();
    while let Some((dir, rows, prefix)) = stack.last_mut() {
        let Some(item) = rows.next() else {
            stack.pop();
            continue;
        };
        if remaining == 0 {
            return Ok(WatchedSnapshot {
                truncated: true,
                ..Default::default()
            });
        }
        remaining -= 1;
        let entry = item.map_err(map_scan_error)?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name == ".git" || name.starts_with(".rsi-tmp-") {
            continue;
        }
        relative.truncate(*prefix);
        if *prefix > 0 {
            relative.push('/');
        }
        relative.push_str(name);
        let child = Path::new(name);
        let Some(kind) = listed_child(entry.file_type())? else {
            continue;
        };
        let observation = match kind {
            EntryKind::File => {
                let stamp =
                    open_relative_file_no_follow(dir, child).and_then(|file| file_stamp(&file));
                let Some(stamp) = listed_child(stamp)? else {
                    continue;
                };
                Observed::File(stamp)
            }
            EntryKind::Directory => {
                let Some(nested) = listed_child(open_relative_directory_no_follow(dir, child))?
                else {
                    continue;
                };
                let Some(rows) = listed_child(nested.entries())? else {
                    continue;
                };
                stack.push((nested, rows, relative.len()));
                Observed::Directory
            }
            EntryKind::Link | EntryKind::Other => continue,
        };
        snapshot.entries.insert(relative.clone(), observation);
    }
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn wide_watch_keeps_descendants_of_every_sibling() {
        let root = tempfile::tempdir().unwrap();
        for i in 0..160 {
            let dir = root.path().join(i.to_string());
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("note"), "one").unwrap();
        }
        let snapshot = scan_watched_snapshot(root.path(), "").unwrap();
        assert!(!snapshot.truncated);
        assert_eq!(snapshot.entries.len(), 320);
    }

    #[test]
    fn entry_limit_never_exposes_a_partial_baseline() {
        let root = tempfile::tempdir().unwrap();
        for i in 0..=MAXIMUM_WATCH_ENTRIES {
            fs::File::create(root.path().join(i.to_string())).unwrap();
        }
        let partial = scan_watched_snapshot(root.path(), "").unwrap();
        assert!(partial.truncated);
        assert!(partial.entries.is_empty());
        let single = scan_watched_snapshot(root.path(), "42").unwrap();
        assert!(!single.truncated);
        assert_eq!(single.entries.len(), 1);
    }

    #[test]
    fn removing_the_watched_parent_invalidates_then_rediscovers_the_file() {
        let root = tempfile::tempdir().unwrap();
        let scan = || scan_watched_snapshot(root.path(), "folder/note").unwrap();
        let create = || {
            fs::create_dir(root.path().join("folder")).unwrap();
            fs::write(root.path().join("folder/note"), "text").unwrap();
        };
        create();
        let mut previous = scan();
        fs::remove_dir_all(root.path().join("folder")).unwrap();
        assert!(matches!(previous.update(scan()),
            Some(WatchFilesFrame::Changes { events, rescan_required:false })
                if events.len() == 1 && events[0].kind == WatchEventKind::Removed));
        assert!(previous.update(scan()).is_none());
        create();
        assert!(matches!(previous.update(scan()),
            Some(WatchFilesFrame::Changes { events, rescan_required:false })
                if events.len() == 1 && events[0].kind == WatchEventKind::Changed));
    }

    #[tokio::test]
    async fn local_queue_has_one_overflow_signal_and_releases_the_root() {
        let hub = Arc::new(WatchHub::default());
        let mut registration = hub.subscribe("root", "notes".to_owned());
        let mut baseline = WatchedSnapshot::default();
        let jobs = Arc::new(tokio::sync::Semaphore::new(0));
        let later = std::time::Duration::from_secs(60);
        let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + later, later);
        let change = |path| {
            [WatchFileEvent {
                kind: WatchEventKind::Changed,
                path,
                version: None,
            }]
        };
        hub.notify_local::<1>("unwatched", || panic!("unexpected materialization"));
        hub.notify_local("root", || change("notes-other/ignored".into()));
        for i in 0..MAXIMUM_WATCH_QUEUE_EVENTS {
            hub.notify_local("root", || change(format!("notes/{i}")));
        }
        assert!(matches!(
            registration.changes(&mut baseline, &jobs, &mut ticks).await,
            Some(WatchFilesFrame::Changes { events, rescan_required:false })
                if events.len() == MAXIMUM_WATCH_QUEUE_EVENTS
        ));
        for i in 0..MAXIMUM_WATCH_QUEUE_EVENTS + 2 {
            hub.notify_local("root", || change(format!("notes/{i}")));
        }
        assert_eq!(
            registration.changes(&mut baseline, &jobs, &mut ticks).await,
            Some(WatchFilesFrame::rescan())
        );
        assert!(registration.rx.is_empty());
        drop(registration);
        assert!(hub.roots.lock().unwrap().is_empty());
    }
}
