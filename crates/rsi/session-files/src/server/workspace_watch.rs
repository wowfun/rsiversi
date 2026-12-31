//! Bounded, symlink-safe Session-authorized workspace watch hub and external stamp scanner.
use super::mutations::map_io_error;
use crate::{
    FilesMutationError, MAXIMUM_WATCH_ENTRIES, MAXIMUM_WATCH_QUEUE_EVENTS,
    SessionFilesMutationError, WatchEventKind, WatchFileEvent, WatchFilesFrame, WatchFilesRequest,
    WatchScope,
};
use rsi_files_native_fs::{
    Directory, EntryKind, FileStamp, file_stamp, is_link_rejection,
    open_absolute_directory_no_follow, open_relative_directory_no_follow,
    open_relative_file_no_follow, stamp_version,
};
#[cfg(target_os = "linux")]
use std::os::fd::OwnedFd;
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc;

impl WatchFilesRequest {
    fn observes(&self, path: &str) -> bool {
        if self.path == path
            || self
                .path
                .strip_prefix(path)
                .is_some_and(|rest| rest.starts_with('/'))
        {
            return true;
        }
        let relative = if self.path.is_empty() {
            path
        } else if let Some(child) = path
            .strip_prefix(&self.path)
            .and_then(|p| p.strip_prefix('/'))
        {
            child
        } else {
            return false;
        };
        self.scope == WatchScope::Subtree || !relative.contains('/')
    }
}

#[derive(Clone, Copy)]
pub(crate) enum LocalChange<'a> {
    Changed(&'a str, Option<&'a str>),
    Removed(&'a str),
}

#[derive(Debug)]
struct WatchTarget {
    root: Arc<str>,
    request: WatchFilesRequest,
}

#[derive(Debug)]
enum Publisher {
    Entry(mpsc::Sender<()>),
    Subtree(mpsc::Sender<Option<WatchFileEvent>>),
}

enum Notifications {
    Entry(mpsc::Receiver<()>),
    Subtree(mpsc::Receiver<Option<WatchFileEvent>>),
}

#[derive(Debug)]
struct WatchSubscriber {
    target: Arc<WatchTarget>,
    tx: Publisher,
}

/// Immediate invalidation for changes published through this Host.
#[derive(Debug, Default)]
pub(crate) struct WatchHub {
    roots: Mutex<BTreeMap<Arc<str>, Vec<WatchSubscriber>>>,
}

pub(crate) struct WatchRegistration {
    hub: Arc<WatchHub>,
    target: Arc<WatchTarget>,
    rx: Notifications,
}

impl WatchHub {
    pub(crate) fn subscribe(
        self: &Arc<Self>,
        root: &str,
        request: WatchFilesRequest,
    ) -> WatchRegistration {
        let (tx, rx) = match request.scope {
            WatchScope::Entry => {
                let (tx, rx) = mpsc::channel(1);
                (Publisher::Entry(tx), Notifications::Entry(rx))
            }
            WatchScope::Subtree => {
                // The final slot carries a rescan marker even if the receiver is stalled.
                let (tx, rx) = mpsc::channel(MAXIMUM_WATCH_QUEUE_EVENTS + 1);
                (Publisher::Subtree(tx), Notifications::Subtree(rx))
            }
        };
        let target = Arc::new(WatchTarget {
            root: root.into(),
            request,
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

    pub(crate) fn notify_local(&self, root: &str, changes: &[LocalChange<'_>]) {
        let roots = self
            .roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(subscribers) = roots.get(root) else {
            return;
        };
        for sub in subscribers {
            for &change in changes {
                let (path, kind, version) = match change {
                    LocalChange::Changed(path, version) => (path, WatchEventKind::Changed, version),
                    LocalChange::Removed(path) => (path, WatchEventKind::Removed, None),
                };
                if !sub.target.request.observes(path) {
                    continue;
                }
                match &sub.tx {
                    Publisher::Entry(tx) => {
                        let _ = tx.try_send(());
                        break;
                    }
                    Publisher::Subtree(tx) => {
                        let Ok(slot) = tx.try_reserve() else { break };
                        slot.send((tx.capacity() > 0).then(|| WatchFileEvent {
                            path: path.to_owned(),
                            kind,
                            version: version.map(str::to_owned),
                        }));
                    }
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
        let mut roots = self
            .hub
            .roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(list) = roots.get_mut(&self.target.root) {
            list.retain(|sub| !Arc::ptr_eq(&sub.target, &self.target));
            if list.is_empty() {
                roots.remove(&self.target.root);
            }
        }
    }
}

impl WatchRegistration {
    pub(crate) async fn scan(
        &self,
        jobs: &Arc<tokio::sync::Semaphore>,
        previous: Option<WatchedSnapshot>,
    ) -> Result<(WatchedSnapshot, Option<WatchFilesFrame>), SessionFilesMutationError> {
        let job = jobs
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| rsi_api_protocol::ApiError::ShuttingDown)?;
        let target = self.target.clone();
        tokio::task::spawn_blocking(move || {
            let _job = job;
            let next = scan_watched_snapshot(
                Path::new(&*target.root),
                &target.request.path,
                target.request.scope,
            )?;
            let changes = previous.and_then(|old| next.changes_since(&old, &target.request.path));
            Ok::<_, FilesMutationError>((next, changes))
        })
        .await
        .map_err(|_| {
            rsi_api_protocol::ApiError::Backend("workspace watch scan task panicked".into())
        })?
        .map_err(Into::into)
    }

    pub(crate) fn ready(&self, initial: &WatchedSnapshot) -> WatchFilesFrame {
        let path = &self.target.request.path;
        WatchFilesFrame::Ready {
            path: path.clone(),
            version: initial
                .entry
                .as_ref()
                .or_else(|| initial.entries.get(path))
                .and_then(Observed::version),
        }
    }

    pub(crate) async fn changes(
        &mut self,
        baseline: &mut WatchedSnapshot,
        jobs: &Arc<tokio::sync::Semaphore>,
        ticks: &mut tokio::time::Interval,
    ) -> Result<Option<WatchFilesFrame>, SessionFilesMutationError> {
        loop {
            let scan = baseline.wait_for_scan(ticks, &self.target, jobs);
            match &mut self.rx {
                Notifications::Entry(rx) => tokio::select! {
                    wake = rx.recv() => if wake.is_none() { return Ok(None); },
                    () = scan => {}
                },
                Notifications::Subtree(rx) => tokio::select! {
                    first = rx.recv() => {
                        let path = &self.target.request.path;
                        return Ok(first.map(|event| Self::local_changes(rx, path, baseline, event)));
                    }
                    () = scan => {}
                },
            }
            let (next, changes) = self.scan(jobs, Some(std::mem::take(baseline))).await?;
            *baseline = next;
            if let Some(frame) = changes {
                return Ok(Some(frame));
            }
        }
    }

    fn local_changes(
        rx: &mut mpsc::Receiver<Option<WatchFileEvent>>,
        path: &str,
        baseline: &mut WatchedSnapshot,
        mut event: Option<WatchFileEvent>,
    ) -> WatchFilesFrame {
        let mut events = Vec::new();
        loop {
            let Some(change) = event else {
                return WatchFilesFrame::rescan();
            };
            if events.len() == MAXIMUM_WATCH_QUEUE_EVENTS {
                return WatchFilesFrame::rescan();
            }
            if change.path.len() >= path.len() {
                baseline.apply(&change);
            } else if change.kind == WatchEventKind::Removed {
                baseline.entries.clear();
            }
            events.push(change);
            let Ok(next) = rx.try_recv() else {
                return WatchFilesFrame::Changes {
                    events,
                    rescan_required: false,
                };
            };
            event = next;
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
    Listing(FileStamp),
    File(FileStamp),
    // Compared once, on the next successful scan following a local mutation.
    Published(String),
}

impl Observed {
    fn version(&self) -> Option<String> {
        rsi_counters::observe!(Fingerprinting);
        match self {
            Self::Directory | Self::Listing(_) => None,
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

#[cfg(target_os = "linux")]
const MAX_POOLED_ENTRY_SIGNALS: usize = 16;

#[cfg(target_os = "linux")]
static ENTRY_SIGNAL_POOL: Mutex<Vec<OwnedFd>> = Mutex::new(Vec::new());

#[cfg(target_os = "linux")]
struct WatchSignal {
    fd: OwnedFd,
    // Subtrees watch several directories on the same descriptor.
    entry: Option<i32>,
    stamp: FileStamp,
}

#[cfg(target_os = "linux")]
impl WatchSignal {
    fn entry(armed: std::io::Result<(OwnedFd, i32)>, stamp: FileStamp) -> Option<Self> {
        armed.ok().map(|(fd, wd)| Self {
            fd,
            entry: Some(wd),
            stamp,
        })
    }
}

#[cfg(target_os = "linux")]
fn entry_fd() -> Option<OwnedFd> {
    ENTRY_SIGNAL_POOL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .pop()
}

#[cfg(target_os = "linux")]
impl Drop for WatchedSnapshot {
    fn drop(&mut self) {
        let Some(WatchSignal { fd, entry, .. }) = self.signal.take() else {
            return;
        };
        if let Some(wd) = entry
            && rsi_files_native_fs::disarm_change_signal(&fd, wd).is_ok()
        {
            let mut pool = ENTRY_SIGNAL_POOL
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if pool.len() < MAX_POOLED_ENTRY_SIGNALS {
                pool.push(fd);
                return;
            }
        }
        retire_signal(fd);
    }
}

// An inotify close can wait tens of milliseconds. Reuse one blocking job for the whole burst.
#[cfg(target_os = "linux")]
fn retire_signal(mut fd: OwnedFd) {
    use std::sync::mpsc;
    static CLOSING: Mutex<Option<mpsc::Sender<OwnedFd>>> = Mutex::new(None);
    let mut closing = CLOSING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(sender) = closing.as_ref() {
        let Err(disconnected) = sender.send(fd) else {
            return;
        };
        fd = disconnected.0;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    // The job owns the queue. If shutdown cancels it, dropping the receiver closes
    // pending descriptors and the next sender starts a fresh job.
    let (sender, pending) = mpsc::channel();
    *closing = Some(sender);
    drop(closing);
    drop(runtime.spawn_blocking(move || {
        drop(fd);
        pending.try_iter().for_each(drop);
    }));
}

#[derive(Default)]
pub(crate) struct WatchedSnapshot {
    #[cfg(target_os = "linux")]
    signal: Option<WatchSignal>,
    entry: Option<Observed>,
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

    async fn wait_for_scan(
        &self,
        ticks: &mut tokio::time::Interval,
        target: &Arc<WatchTarget>,
        jobs: &Arc<tokio::sync::Semaphore>,
    ) {
        #[cfg(not(target_os = "linux"))]
        let _ = (target, jobs);
        #[cfg(target_os = "linux")]
        if let Some(WatchSignal { fd, stamp, .. }) = &self.signal
            && let Ok(ready) = tokio::io::unix::AsyncFd::with_interest(
                std::os::fd::AsFd::as_fd(fd),
                tokio::io::Interest::READABLE,
            )
        {
            // An ancestor can move without waking the retained target. Leave
            // its one-shot notification and reactor registration intact on idle.
            while tokio::time::timeout(std::time::Duration::from_secs(1), ready.readable())
                .await
                .is_err()
            {
                let Ok(_permit) = jobs.acquire().await else {
                    return;
                };
                let root_path = Path::new(&*target.root);
                let joined;
                let path = if target.request.path.is_empty() {
                    root_path
                } else {
                    joined = root_path.join(&target.request.path);
                    &joined
                };
                let current = rsi_files_native_fs::named_stamp(path);
                if !matches!(current, Ok(now) if now == *stamp) {
                    return;
                }
            }
            return;
        }
        ticks.tick().await;
    }

    fn changes_since(&self, previous: &Self, path: &str) -> Option<WatchFilesFrame> {
        if self.entry.is_some() || previous.entry.is_some() {
            return (self.entry != previous.entry).then(|| WatchFilesFrame::Changes {
                events: vec![WatchFileEvent {
                    path: path.to_owned(),
                    kind: if self.entry.is_some() {
                        WatchEventKind::Changed
                    } else {
                        WatchEventKind::Removed
                    },
                    version: self.entry.as_ref().and_then(Observed::version),
                }],
                rescan_required: false,
            });
        }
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
        let mut updates = changed.chain(removed);
        let events: Vec<_> = updates.by_ref().take(MAXIMUM_WATCH_QUEUE_EVENTS).collect();
        (!events.is_empty()).then(|| WatchFilesFrame::Changes {
            events,
            rescan_required: updates.next().is_some(),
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
    scope: WatchScope,
) -> Result<WatchedSnapshot, FilesMutationError> {
    let root =
        open_absolute_directory_no_follow(root_path).map_err(|error| map_io_error(&error))?;
    match scan_target(root, watch_path, scope) {
        // A target can disappear between classification and opening the handle.
        Err(FilesMutationError::NotFound) if !watch_path.is_empty() => {
            Ok(WatchedSnapshot::default())
        }
        result => result,
    }
}

fn scan_target(
    root: Directory,
    watch_path: &str,
    scope: WatchScope,
) -> Result<WatchedSnapshot, FilesMutationError> {
    let map_scan_error = |error| map_io_error(&error);
    let mut snapshot = WatchedSnapshot::default();
    let start = if watch_path.is_empty() {
        root
    } else {
        let (parent, leaf) = match watch_path.rsplit_once('/') {
            Some((parent, name)) => (
                open_relative_directory_no_follow(&root, Path::new(parent))
                    .map_err(map_scan_error)?,
                Path::new(name),
            ),
            None => (root, Path::new(watch_path)),
        };
        match parent.child_kind(leaf).map_err(map_scan_error)? {
            EntryKind::Link => return Err(FilesMutationError::SymlinkRejected),
            EntryKind::File => {
                let file = open_relative_file_no_follow(&parent, leaf).map_err(map_scan_error)?;
                #[cfg(target_os = "linux")]
                let armed = rsi_files_native_fs::arm_file_change_signal(entry_fd(), &file);
                let stamp = file_stamp(&file).map_err(map_scan_error)?;
                #[cfg(target_os = "linux")]
                {
                    snapshot.signal = WatchSignal::entry(armed, stamp);
                }
                if scope == WatchScope::Entry {
                    snapshot.entry = Some(Observed::File(stamp));
                } else {
                    snapshot
                        .entries
                        .insert(watch_path.to_owned(), Observed::File(stamp));
                }
                return Ok(snapshot);
            }
            EntryKind::Directory => {
                open_relative_directory_no_follow(&parent, leaf).map_err(map_scan_error)?
            }
            EntryKind::Other => return Ok(snapshot),
        }
    };

    if scope == WatchScope::Entry {
        #[cfg(target_os = "linux")]
        let armed = start.arm_change_signal(entry_fd());
        let stamp = start.stamp().map_err(map_scan_error)?;
        #[cfg(target_os = "linux")]
        {
            snapshot.signal = WatchSignal::entry(armed, stamp);
        }
        snapshot.entry = Some(Observed::Listing(stamp));
        return Ok(snapshot);
    }
    scan_subtree(start, watch_path)
}

fn scan_subtree(start: Directory, watch_path: &str) -> Result<WatchedSnapshot, FilesMutationError> {
    let mut snapshot = WatchedSnapshot::default();
    if !watch_path.is_empty() {
        snapshot
            .entries
            .insert(watch_path.to_owned(), Observed::Directory);
    }
    #[cfg(target_os = "linux")]
    let start_stamp = start.stamp().ok();
    #[cfg(target_os = "linux")]
    let mut signal = rsi_files_native_fs::init_change_signal().ok();
    #[cfg(target_os = "linux")]
    if let Some(fd) = &signal
        && start.watch_subtree_dir(fd).is_err()
    {
        signal = None;
    }
    let mut relative = watch_path.to_owned();
    let rows = start.entries().map_err(|error| map_io_error(&error))?;
    let mut stack = vec![(start, rows, relative.len())];
    let mut remaining = MAXIMUM_WATCH_ENTRIES - snapshot.entries.len();
    while let Some((dir, rows, prefix)) = stack.last_mut() {
        let Some(item) = rows.next() else {
            stack.pop();
            continue;
        };
        if remaining == 0 {
            snapshot.entries.clear();
            snapshot.truncated = true;
            return Ok(snapshot);
        }
        remaining -= 1;
        let Some(entry) = listed_child(item)? else {
            continue;
        };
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
                #[cfg(target_os = "linux")]
                if let Some(fd) = &signal
                    && nested.watch_subtree_dir(fd).is_err()
                {
                    signal = None;
                }
                stack.push((nested, rows, relative.len()));
                Observed::Directory
            }
            EntryKind::Link | EntryKind::Other => continue,
        };
        snapshot.entries.insert(relative.clone(), observation);
    }
    #[cfg(target_os = "linux")]
    {
        snapshot.signal = signal.zip(start_stamp).map(|(fd, stamp)| WatchSignal {
            fd,
            entry: None,
            stamp,
        });
    }
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    impl WatchedSnapshot {
        fn update(&mut self, next: Self, path: &str) -> Option<WatchFilesFrame> {
            let previous = std::mem::replace(self, next);
            self.changes_since(&previous, path)
        }
    }

    #[test]
    fn wide_watch_keeps_descendants_of_every_sibling() {
        let root = tempfile::tempdir().unwrap();
        for i in 0..160 {
            let dir = root.path().join(i.to_string());
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("note"), "one").unwrap();
        }
        let snapshot = scan_watched_snapshot(root.path(), "", WatchScope::Subtree).unwrap();
        assert!(!snapshot.truncated);
        assert_eq!(snapshot.entries.len(), 320);
    }

    #[test]
    fn entry_limit_never_exposes_a_partial_baseline() {
        let root = tempfile::tempdir().unwrap();
        for i in 0..=MAXIMUM_WATCH_ENTRIES {
            fs::File::create(root.path().join(i.to_string())).unwrap();
        }
        let partial = scan_watched_snapshot(root.path(), "", WatchScope::Subtree).unwrap();
        assert!(partial.truncated);
        assert!(partial.entries.is_empty());
        let single = scan_watched_snapshot(root.path(), "42", WatchScope::Subtree).unwrap();
        assert!(!single.truncated);
        assert_eq!(single.entries.len(), 1);
    }

    #[test]
    fn entry_watch_never_enumerates_or_reports_unrelated_descendants() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("expanded");
        fs::create_dir(&dir).unwrap();
        let scan = || scan_watched_snapshot(root.path(), "", WatchScope::Entry).unwrap();
        let mut previous = scan();
        for i in 0..=MAXIMUM_WATCH_ENTRIES {
            fs::File::create(dir.join(i.to_string())).unwrap();
        }
        assert!(previous.update(scan(), "").is_none());
        assert!(previous.entries.is_empty());
        assert!(!previous.truncated);
        fs::write(root.path().join("new"), "changed").unwrap();
        assert!(matches!(previous.update(scan(), ""),
            Some(WatchFilesFrame::Changes { events, rescan_required:false })
                if events.len() == 1 && events[0].path.is_empty()));
        assert!(previous.update(scan(), "").is_none());
    }

    #[test]
    fn entry_watch_detects_directory_replacement_with_the_same_last_write_time() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("expanded");
        fs::create_dir(&dir).unwrap();
        let modified = dir.metadata().unwrap().modified().unwrap();
        let scan = || scan_watched_snapshot(root.path(), "expanded", WatchScope::Entry).unwrap();
        let mut previous = scan();
        fs::rename(&dir, root.path().join("old")).unwrap();
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("new"), "changed").unwrap();
        #[cfg(unix)]
        let replacement = fs::File::open(&dir).unwrap();
        #[cfg(windows)]
        let replacement = {
            use std::os::windows::fs::OpenOptionsExt as _;
            // FILE_WRITE_ATTRIBUTES and FILE_FLAG_BACKUP_SEMANTICS for a directory.
            fs::File::options()
                .access_mode(0x100)
                .custom_flags(0x0200_0000)
                .open(&dir)
                .unwrap()
        };
        replacement.set_modified(modified).unwrap();
        drop(replacement);
        assert_eq!(dir.metadata().unwrap().modified().unwrap(), modified);
        assert!(matches!(previous.update(scan(), "expanded"),
            Some(WatchFilesFrame::Changes { events, rescan_required: false })
                if events.len() == 1 && events[0].path == "expanded" && events[0].version.is_none()));
        assert!(previous.update(scan(), "expanded").is_none());
    }

    #[test]
    fn removing_the_watched_parent_invalidates_then_rediscovers_the_file() {
        let root = tempfile::tempdir().unwrap();
        let scan =
            || scan_watched_snapshot(root.path(), "folder/note", WatchScope::Subtree).unwrap();
        let create = || {
            fs::create_dir(root.path().join("folder")).unwrap();
            fs::write(root.path().join("folder/note"), "text").unwrap();
        };
        create();
        let mut previous = scan();
        fs::remove_dir_all(root.path().join("folder")).unwrap();
        assert!(matches!(previous.update(scan(), "folder/note"),
            Some(WatchFilesFrame::Changes { events, rescan_required:false })
                if events.len() == 1 && events[0].kind == WatchEventKind::Removed));
        assert!(previous.update(scan(), "folder/note").is_none());
        create();
        assert!(matches!(previous.update(scan(), "folder/note"),
            Some(WatchFilesFrame::Changes { events, rescan_required:false })
                if events.len() == 1 && events[0].kind == WatchEventKind::Changed));
    }

    #[cfg(unix)]
    #[test]
    fn a_replacement_link_is_a_failed_watch_scan_not_a_disappearance() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("note");
        let scan = || scan_watched_snapshot(root.path(), "note", WatchScope::Entry);
        fs::write(&path, "first").unwrap();
        let mut previous = scan().unwrap();
        fs::remove_file(&path).unwrap();
        assert!(previous.update(scan().unwrap(), "note").is_some());
        std::os::unix::fs::symlink("unavailable", &path).unwrap();
        assert!(matches!(scan(), Err(FilesMutationError::SymlinkRejected)));
    }

    #[test]
    fn local_entry_wakes_coalesce_and_skip_unrelated_descendants() {
        let hub = Arc::new(WatchHub::default());
        let mut registration = hub.subscribe(
            "root",
            WatchFilesRequest {
                path: "notes/open".into(),
                scope: WatchScope::Entry,
            },
        );
        let publish = |path: &str| hub.notify_local("root", &[LocalChange::Changed(path, None)]);
        publish("notes/open-other");
        publish("notes/open/nested/text");
        let Notifications::Entry(rx) = &mut registration.rx else {
            panic!("entry watch allocated an event queue")
        };
        assert!(rx.is_empty());
        publish("notes/open/text");
        publish("notes/open/other");
        rx.try_recv().unwrap();
        assert!(rx.is_empty());
        hub.notify_local("root", &[LocalChange::Removed("notes")]);
        rx.try_recv().unwrap();
    }

    #[test]
    fn retiring_one_entry_keeps_other_observers_of_the_same_path() {
        let hub = Arc::new(WatchHub::default());
        let subscribe = || {
            hub.subscribe(
                "root",
                WatchFilesRequest {
                    path: "a".into(),
                    scope: WatchScope::Entry,
                },
            )
        };
        let first = subscribe();
        let mut other = subscribe();
        drop(first);
        hub.notify_local("root", &[LocalChange::Removed("a")]);
        let Notifications::Entry(rx) = &mut other.rx else {
            unreachable!()
        };
        rx.try_recv().unwrap();
        hub.clear();
        assert!(rx.is_closed());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn idle_entry_keeps_its_signal_until_a_write() {
        use std::time::Duration;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("note");
        fs::write(&path, "hello").unwrap();
        let baseline = scan_watched_snapshot(root.path(), "note", WatchScope::Entry).unwrap();
        if baseline.signal.is_none() || rsi_files_native_fs::named_stamp(&path).is_err() {
            // Ordinary polling applies on kernels without either facility.
            return;
        }
        let target = Arc::new(WatchTarget {
            root: root.path().to_str().unwrap().into(),
            request: WatchFilesRequest {
                path: "note".into(),
                scope: WatchScope::Entry,
            },
        });
        let jobs = Arc::new(tokio::sync::Semaphore::new(1));
        let mut ticks = tokio::time::interval(Duration::from_millis(150));
        let mut wake = std::pin::pin!(baseline.wait_for_scan(&mut ticks, &target, &jobs));
        assert!(
            tokio::time::timeout(Duration::from_millis(1300), &mut wake)
                .await
                .is_err()
        );
        fs::write(path, "after idle").unwrap();
        tokio::time::timeout(Duration::from_secs(2), wake)
            .await
            .unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_stopped_runtime_does_not_strand_later_watch_closes() {
        use std::{io::Read, os::unix::net::UnixStream, time::Duration};

        let stopped = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let handle = stopped.handle().clone();
        drop(stopped);
        let _enter = handle.enter();
        // Socket peers make the close observable without relying on fd numbers.
        for _ in 0..2 {
            let (fd, mut peer) = UnixStream::pair().unwrap();
            retire_signal(fd.into());
            peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(start_paused = true)]
    async fn an_unavailable_entry_signal_uses_the_regular_timer() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("note"), "first").unwrap();
        let hub = Arc::new(WatchHub::default());
        let mut watch = hub.subscribe(
            root.path().to_str().unwrap(),
            WatchFilesRequest {
                path: "note".into(),
                scope: WatchScope::Entry,
            },
        );
        let mut baseline = scan_watched_snapshot(root.path(), "note", WatchScope::Entry).unwrap();
        baseline.signal = None;
        fs::write(root.path().join("note"), "changed").unwrap();
        let jobs = Arc::new(tokio::sync::Semaphore::new(1));
        let interval = super::super::WATCH_SCAN_INTERVAL;
        let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
        let mut change = std::pin::pin!(watch.changes(&mut baseline, &jobs, &mut ticks));
        assert!(futures_util::poll!(&mut change).is_pending());
        tokio::time::advance(interval).await;
        assert!(matches!(
            change.await.unwrap(),
            Some(WatchFilesFrame::Changes {events, rescan_required:false})
                if events.len() == 1 && events[0].path == "note"
        ));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn idle_subtree_keeps_its_signal_until_a_nested_write() {
        use std::time::Duration;
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("src");
        fs::create_dir(&nested).unwrap();
        let file = nested.join("lib.rs");
        fs::write(&file, "pub fn one() {}\n").unwrap();
        let baseline = scan_watched_snapshot(root.path(), "", WatchScope::Subtree).unwrap();
        assert!(baseline.signal.is_some());
        assert!(rsi_files_native_fs::named_stamp(root.path()).is_ok());
        let target = Arc::new(WatchTarget {
            root: root.path().to_str().unwrap().into(),
            request: WatchFilesRequest {
                path: String::new(),
                scope: WatchScope::Subtree,
            },
        });
        let jobs = Arc::new(tokio::sync::Semaphore::new(1));
        let mut ticks = tokio::time::interval(Duration::from_millis(150));
        let mut wake = std::pin::pin!(baseline.wait_for_scan(&mut ticks, &target, &jobs));
        assert!(
            tokio::time::timeout(Duration::from_millis(1300), &mut wake)
                .await
                .is_err()
        );
        fs::write(file, "pub fn two() {}\n").unwrap();
        tokio::time::timeout(Duration::from_secs(2), wake)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_busy_scan_pool_keeps_the_entry_wake_until_a_slot_is_free() {
        let root = tempfile::tempdir().unwrap();
        let hub = Arc::new(WatchHub::default());
        let path = root.path().to_str().unwrap();
        let mut watch = hub.subscribe(
            path,
            WatchFilesRequest {
                path: "note".into(),
                scope: WatchScope::Entry,
            },
        );
        let mut baseline = scan_watched_snapshot(root.path(), "note", WatchScope::Entry).unwrap();
        let jobs = Arc::new(tokio::sync::Semaphore::new(1));
        let held = jobs.acquire().await.unwrap();
        let later = std::time::Duration::from_mins(1);
        let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + later, later);
        fs::write(root.path().join("note"), "changed").unwrap();
        hub.notify_local(path, &[LocalChange::Changed("note", None)]);
        let mut change = std::pin::pin!(watch.changes(&mut baseline, &jobs, &mut ticks));
        assert!(futures_util::poll!(&mut change).is_pending());
        drop(held);
        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), change)
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(frame, Some(WatchFilesFrame::Changes { events, rescan_required:false })
            if events.len() == 1 && events[0].path == "note" && events[0].version.is_some())
        );
    }

    #[tokio::test]
    async fn local_queue_has_one_overflow_signal_and_releases_the_root() {
        let hub = Arc::new(WatchHub::default());
        let mut registration = hub.subscribe(
            "root",
            WatchFilesRequest {
                path: "notes".to_owned(),
                scope: WatchScope::Subtree,
            },
        );
        let mut baseline = WatchedSnapshot::default();
        let jobs = Arc::new(tokio::sync::Semaphore::new(0));
        let later = std::time::Duration::from_mins(1);
        let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + later, later);
        let publish = |path: &str| hub.notify_local("root", &[LocalChange::Changed(path, None)]);
        publish("notes-other/ignored");
        for i in 0..MAXIMUM_WATCH_QUEUE_EVENTS {
            publish(&format!("notes/{i}"));
        }
        assert!(matches!(
            registration.changes(&mut baseline, &jobs, &mut ticks).await.unwrap(),
            Some(WatchFilesFrame::Changes { events, rescan_required:false })
                if events.len() == MAXIMUM_WATCH_QUEUE_EVENTS
        ));
        for i in 0..MAXIMUM_WATCH_QUEUE_EVENTS + 2 {
            publish(&format!("notes/{i}"));
        }
        assert_eq!(
            registration
                .changes(&mut baseline, &jobs, &mut ticks)
                .await
                .unwrap(),
            Some(WatchFilesFrame::rescan())
        );
        assert!(matches!(&registration.rx, Notifications::Subtree(rx) if rx.is_empty()));
        drop(registration);
        assert!(hub.roots.lock().unwrap().is_empty());
    }
}
