use async_trait::async_trait;
use rsi_files_protocol::FilesCaller;
use rsi_files_protocol::{
    DirectoryPage, FILE_TOKEN_LIFETIME, FileKind, FilePage, FileToken, Files, FilesBinding,
    FilesError, MAXIMUM_DIRECTORY_PAGE_ENTRIES, MAXIMUM_FILE_JOBS, MAXIMUM_FILE_PAGE_BYTES,
    MAXIMUM_FILE_TOKENS, OpenedFile, RelativePath, Result,
};
use std::sync::Arc;
use std::{
    collections::BTreeMap,
    sync::{
        Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
use tokio::sync::{Notify, Semaphore, SemaphorePermit};
use tokio_util::sync::CancellationToken;

#[cfg(any(unix, windows))]
#[path = "native.rs"]
mod platform;
#[cfg(not(any(unix, windows)))]
#[path = "unsupported.rs"]
mod platform;

static JOBS: Semaphore = Semaphore::const_new(MAXIMUM_FILE_JOBS);
static TOKENS: Semaphore = Semaphore::const_new(MAXIMUM_FILE_TOKENS);
static TOKEN_OWNERS: Mutex<TokenOwners> = Mutex::new(TokenOwners {
    owners: BTreeMap::new(),
    next_expiry: None,
});
static GENERATIONS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
struct Resource {
    binding: FilesBinding,
    expires: Instant,
    _permit: SemaphorePermit<'static>,
    data: platform::Resource,
}
#[derive(Debug, Default)]
struct State {
    closed: bool,
    jobs: usize,
    next: u64,
    tokens: BTreeMap<FileToken, Arc<Resource>>,
}
#[derive(Debug, Default)]
struct Owner {
    state: Mutex<State>,
    stopped: CancellationToken,
    drained: Notify,
}
#[derive(Debug)]
struct Job {
    owner: Arc<Owner>,
    _permit: SemaphorePermit<'static>,
}
impl Drop for Job {
    fn drop(&mut self) {
        let mut state = self
            .owner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.jobs -= 1;
        if state.closed && state.jobs == 0 {
            drop(state);
            self.owner.drained.notify_waiters();
        }
    }
}

/// Native read provider. Runtime compositions normally use `FilesFactory`.
#[derive(Debug)]
pub struct LocalFiles {
    generation: u64,
    owner: Arc<Owner>,
}
impl LocalFiles {
    /// Allocate an independent token generation.
    pub fn new() -> Result<Self> {
        let generation = GENERATIONS
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| FilesError::Capacity)?;
        Ok(Self {
            generation,
            owner: Arc::new(Owner::default()),
        })
    }
    /// Stop admission, revoke retained tokens and await actual blocking work.
    pub async fn close(&self) {
        let pending = {
            let mut state = self
                .owner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.closed = true;
            state.tokens.clear();
            (state.jobs != 0).then(|| self.owner.drained.notified())
        };
        self.owner.stopped.cancel();
        if let Some(drained) = pending {
            drained.await;
        }
    }
    async fn acquire(&self, cancellation: &CancellationToken) -> Result<Job> {
        if cancellation.is_cancelled() || self.owner.stopped.is_cancelled() {
            return Err(FilesError::Cancelled);
        }
        let permit = if let Ok(permit) = JOBS.try_acquire() {
            permit
        } else {
            tokio::select! {
                biased;
                () = cancellation.cancelled() => return Err(FilesError::Cancelled),
                () = self.owner.stopped.cancelled() => return Err(FilesError::Cancelled),
                permit = JOBS.acquire() => permit.map_err(|_| FilesError::Cancelled)?,
            }
        };
        let mut state = self
            .owner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.closed {
            return Err(FilesError::Cancelled);
        }
        state.jobs += 1;
        Ok(Job {
            owner: self.owner.clone(),
            _permit: permit,
        })
    }
    async fn run<T: Send + 'static>(
        &self,
        cancellation: CancellationToken,
        operation: impl FnOnce(CancellationToken) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let job = self.acquire(&cancellation).await?;
        let stopped = cancellation.child_token();
        let _on_drop = stopped.clone().drop_guard();
        let result = tokio::task::spawn_blocking(move || {
            let _job = job;
            check(&stopped)?;
            operation(stopped)
        });
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(FilesError::Cancelled),
            () = self.owner.stopped.cancelled() => Err(FilesError::Cancelled),
            result = result => result.map_err(|_| FilesError::Io)?,
        }
    }
    fn resource(&self, binding: &FilesBinding, token: &FileToken) -> Result<Arc<Resource>> {
        let mut state = self
            .owner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.closed {
            return Err(FilesError::Cancelled);
        }
        prune(&mut state, Instant::now());
        let resource = state.tokens.get(token).ok_or(FilesError::Unavailable)?;
        if &resource.binding != binding {
            return Err(FilesError::Binding);
        }
        Ok(resource.clone())
    }
}
impl Drop for LocalFiles {
    fn drop(&mut self) {
        self.owner.stopped.cancel();
        let mut state = self
            .owner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.closed = true;
        state.tokens.clear();
    }
}
// Fixed-width tokens sort by publication sequence. Their lifetimes never renew.
fn prune(state: &mut State, now: Instant) -> Option<Instant> {
    while let Some((_, first)) = state.tokens.first_key_value() {
        if first.expires > now {
            return Some(first.expires);
        }
        state.tokens.pop_first();
    }
    None
}

// Always take this registry before a provider state. The earliest expiry may
// be conservative after a release, but never later than a live deadline.
struct TokenOwners {
    owners: BTreeMap<u64, Weak<Owner>>,
    next_expiry: Option<Instant>,
}
impl TokenOwners {
    fn reclaim(&mut self, now: Instant) {
        let mut next = None;
        self.owners.retain(|_, weak| {
            let Some(owner) = weak.upgrade() else {
                return false;
            };
            let mut state = owner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(expires) = prune(&mut state, now) else {
                return false;
            };
            next = Some(next.map_or(expires, |old: Instant| old.min(expires)));
            true
        });
        self.next_expiry = next;
    }
}

fn token_slot() -> Result<SemaphorePermit<'static>> {
    if let Ok(permit) = TOKENS.try_acquire() {
        return Ok(permit);
    }
    let mut registry = TOKEN_OWNERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    registry.reclaim(Instant::now());
    TOKENS.try_acquire().map_err(|_| FilesError::Capacity)
}

fn check(cancellation: &CancellationToken) -> Result<()> {
    if cancellation.is_cancelled() {
        Err(FilesError::Cancelled)
    } else {
        Ok(())
    }
}
#[async_trait]
impl Files for LocalFiles {
    #[cfg(any(unix, windows))]
    async fn presence(
        &self,
        binding: FilesBinding,
        query: rsi_files_protocol::PresenceQuery,
        cancellation: CancellationToken,
    ) -> Result<Vec<rsi_files_protocol::PathPresence>> {
        self.run(cancellation, move |stop| {
            platform::presence(&binding, &query, &stop)
        })
        .await
    }
    #[cfg(any(unix, windows))]
    async fn stat_workspace_file(
        &self,
        binding: FilesBinding,
        path: RelativePath,
        cancellation: CancellationToken,
    ) -> Result<(rsi_files_protocol::FileStamp, bool)> {
        self.run(cancellation, move |stop| {
            platform::stat_workspace_file(&binding, path, &stop)
        })
        .await
    }
    async fn read_workspace_file(
        &self,
        binding: FilesBinding,
        path: RelativePath,
        maximum: usize,
        cancellation: CancellationToken,
    ) -> Result<rsi_files_protocol::WorkspaceFile> {
        self.run(cancellation, move |stop| {
            platform::read_workspace_file(&binding, path, maximum, &stop)
        })
        .await
    }
    async fn read_host_file(
        &self,
        binding: FilesBinding,
        path: rsi_files_protocol::ReadPath,
        maximum: usize,
        cancellation: CancellationToken,
    ) -> Result<Vec<u8>> {
        self.run(cancellation, move |stop| {
            platform::read_host_file(&binding, &path, maximum, &stop)
        })
        .await
    }
    async fn read_path(
        &self,
        request: rsi_files_protocol::PathRead,
        cancellation: CancellationToken,
    ) -> Result<rsi_files_protocol::PathPage> {
        self.run(cancellation, move |stopped| {
            platform::read_path(&request, &stopped)
        })
        .await
    }
    fn release_caller(&self, caller: &FilesCaller) {
        let mut state = self
            .owner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .tokens
            .retain(|_, resource| resource.binding.caller() != caller);
        prune(&mut state, Instant::now());
    }
    fn describe(&self, binding: &FilesBinding, token: &FileToken) -> Result<OpenedFile> {
        let resource = self.resource(binding, token)?;
        Ok(resource.data.describe(*token))
    }
    async fn open(
        &self,
        binding: FilesBinding,
        path: RelativePath,
        kind: FileKind,
        cancellation: CancellationToken,
    ) -> Result<OpenedFile> {
        let (binding, data, permit) = self
            .run(cancellation.clone(), move |stopped| {
                let permit = token_slot()?;
                let data = platform::open(&binding, path, kind, &stopped)?;
                check(&stopped)?;
                Ok((binding, data, permit))
            })
            .await?;
        check(&cancellation)?;
        let mut registry = TOKEN_OWNERS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        if registry.next_expiry.is_some_and(|deadline| deadline <= now)
            || registry.owners.len() >= MAXIMUM_FILE_TOKENS
        {
            registry.reclaim(now);
        }
        let mut state = self
            .owner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.closed {
            return Err(FilesError::Cancelled);
        }
        let next = state.next.checked_add(1).ok_or(FilesError::Capacity)?;
        state.next = next;
        let token = FileToken::from((u128::from(self.generation) << 64) | u128::from(next));
        let opened = data.describe(token);
        let expires = now + FILE_TOKEN_LIFETIME;
        state.tokens.insert(
            token,
            Arc::new(Resource {
                binding,
                expires,
                _permit: permit,
                data,
            }),
        );
        registry
            .owners
            .entry(self.generation)
            .or_insert_with(|| Arc::downgrade(&self.owner));
        registry.next_expiry.get_or_insert(expires);
        Ok(opened)
    }

    async fn read(
        &self,
        binding: FilesBinding,
        token: FileToken,
        offset: u64,
        maximum: usize,
        cancellation: CancellationToken,
    ) -> Result<FilePage> {
        if maximum == 0 || maximum > MAXIMUM_FILE_PAGE_BYTES {
            return Err(FilesError::Invalid);
        }
        let resource = self.resource(&binding, &token)?;
        self.run(cancellation, move |stopped| {
            resource.data.read(offset, maximum, &stopped)
        })
        .await
    }
    async fn list(
        &self,
        binding: FilesBinding,
        token: FileToken,
        offset: usize,
        maximum: usize,
        cancellation: CancellationToken,
    ) -> Result<DirectoryPage> {
        if maximum == 0 || maximum > MAXIMUM_DIRECTORY_PAGE_ENTRIES {
            return Err(FilesError::Invalid);
        }
        let resource = self.resource(&binding, &token)?;
        self.run(cancellation, move |stopped| {
            resource.data.list(offset, maximum, &stopped)
        })
        .await
    }
    fn release(&self, binding: &FilesBinding, token: &FileToken) -> Result<()> {
        let mut state = self
            .owner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune(&mut state, Instant::now());
        if state
            .tokens
            .get(token)
            .is_some_and(|resource| &resource.binding != binding)
        {
            return Err(FilesError::Binding);
        }
        state.tokens.remove(token);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn finite_path_reads_wait_for_a_job_and_observe_cancellation_and_retirement() {
        use rsi_files_protocol::{PathRead, ReadPage, ReadPath};
        let _serial = SERIAL.lock().await;
        let lanes = JOBS
            .acquire_many(u32::try_from(MAXIMUM_FILE_JOBS).unwrap())
            .await
            .unwrap();
        let temporary = tempfile::tempdir().unwrap();
        std::fs::write(temporary.path().join("file"), b"abc").unwrap();
        let request = PathRead::new(
            temporary.path().to_owned(),
            ReadPath::new(b"file").unwrap(),
            FileKind::File,
            0,
            3,
        )
        .unwrap();
        let files = LocalFiles::new().unwrap();
        let retiring = LocalFiles::new().unwrap();
        let cancel = CancellationToken::new();
        let first = files.read_path(request.clone(), cancel.clone());
        let second = retiring.read_path(request.clone(), CancellationToken::new());
        let third = files.read_path(request, CancellationToken::new());
        let binding = FilesBinding::new(
            FilesCaller::default(),
            "query",
            "test",
            temporary.path().to_owned(),
        )
        .unwrap();
        let workspace = files.read_workspace_file(
            binding.clone(),
            RelativePath::new(b"file").unwrap(),
            128,
            CancellationToken::new(),
        );
        tokio::pin!(first, second, third, workspace);
        tokio::select! {
            biased;
            result = &mut first => panic!("read ran without a lane: {result:?}"),
            result = &mut second => panic!("read ran without a lane: {result:?}"),
            result = &mut third => panic!("read ran without a lane: {result:?}"),
            result = &mut workspace => panic!("workspace ignored job saturation: {result:?}"),
            () = std::future::ready(()) => {}
        }
        cancel.cancel();
        retiring.close().await;
        assert!(matches!(first.await, Err(FilesError::Cancelled)));
        assert!(matches!(second.await, Err(FilesError::Cancelled)));
        drop(lanes);
        let ReadPage::File(page) = third.await.unwrap().page else {
            panic!("expected file")
        };
        assert_eq!(page.bytes.as_ref(), b"abc");
        let read = workspace.await.unwrap();
        assert_eq!(read.bytes, b"abc");
        let stat = files
            .stat_workspace_file(
                binding,
                RelativePath::new(b"file").unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(stat, (read.stamp.unwrap(), read.executable));
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn idle_provider_expiry_reclaims_global_capacity_but_keeps_in_flight_permits() {
        async fn open(service: &LocalFiles, binding: &FilesBinding) -> Result<OpenedFile> {
            service
                .open(
                    binding.clone(),
                    RelativePath::new(b"file").unwrap(),
                    FileKind::File,
                    CancellationToken::new(),
                )
                .await
        }
        let _serial = SERIAL.lock().await;
        let temporary = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let root = temporary.path().canonicalize().unwrap();
        #[cfg(windows)]
        let root = temporary.path().to_owned();
        std::fs::write(root.join("file"), "body").unwrap();
        let binding = FilesBinding::new(FilesCaller::default(), "session", "header", root).unwrap();
        let idle = LocalFiles::new().unwrap();
        let active = LocalFiles::new().unwrap();
        for _ in 0..MAXIMUM_FILE_TOKENS {
            open(&idle, &binding).await.unwrap();
        }
        assert!(matches!(
            open(&active, &binding).await,
            Err(FilesError::Capacity)
        ));
        let held = {
            let mut state = idle.owner.state.lock().unwrap();
            for resource in state.tokens.values_mut() {
                Arc::get_mut(resource).unwrap().expires = Instant::now()
                    .checked_sub(std::time::Duration::from_secs(1))
                    .unwrap();
            }
            state.tokens.values().next().unwrap().clone()
        };
        let opened = open(&active, &binding)
            .await
            .expect("another provider reclaims expired idle tokens");
        assert!(idle.owner.state.lock().unwrap().tokens.is_empty());
        assert_eq!(TOKENS.available_permits(), MAXIMUM_FILE_TOKENS - 2);
        assert_eq!(
            held.data
                .read(0, 4, &CancellationToken::new())
                .unwrap()
                .bytes
                .as_ref(),
            b"body"
        );
        drop(held);
        assert_eq!(TOKENS.available_permits(), MAXIMUM_FILE_TOKENS - 1);
        active.release(&binding, &opened.token).unwrap();
        assert_eq!(TOKENS.available_permits(), MAXIMUM_FILE_TOKENS);
        idle.close().await;
        active.close().await;
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn publication_reclaims_only_due_tokens_and_bounds_inactive_generations() {
        let _serial = SERIAL.lock().await;
        let temporary = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let root = temporary.path().canonicalize().unwrap();
        #[cfg(windows)]
        let root = temporary.path().to_owned();
        std::fs::write(root.join("file"), "body").unwrap();
        let binding = FilesBinding::new(FilesCaller::default(), "session", "header", root).unwrap();
        let old = LocalFiles::new().unwrap();
        let open = || {
            old.open(
                binding.clone(),
                RelativePath::new(b"file").unwrap(),
                FileKind::File,
                CancellationToken::new(),
            )
        };
        let expired = open().await.unwrap();
        let valid = open().await.unwrap();
        {
            let mut registry = TOKEN_OWNERS.lock().unwrap();
            let mut state = old.owner.state.lock().unwrap();
            let now = Instant::now();
            Arc::get_mut(state.tokens.get_mut(&expired.token).unwrap())
                .unwrap()
                .expires = now;
            registry.next_expiry = Some(now);
        }
        for _ in 0..=MAXIMUM_FILE_TOKENS {
            let other = LocalFiles::new().unwrap();
            let opened = other
                .open(
                    binding.clone(),
                    RelativePath::new(b"file").unwrap(),
                    FileKind::File,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(TOKEN_OWNERS.lock().unwrap().owners.len() <= MAXIMUM_FILE_TOKENS);
            assert_eq!(TOKENS.available_permits(), MAXIMUM_FILE_TOKENS - 2);
            other.release(&binding, &opened.token).unwrap();
        }
        assert_eq!(
            old.describe(&binding, &expired.token),
            Err(FilesError::Unavailable)
        );
        assert_eq!(old.describe(&binding, &valid.token).unwrap(), valid);
        old.close().await;
        assert_eq!(TOKENS.available_permits(), MAXIMUM_FILE_TOKENS);
    }

    #[tokio::test]
    async fn dropped_waiters_and_retirement_keep_actual_jobs_charged_across_generations() {
        let _serial = SERIAL.lock().await;
        let old = Arc::new(LocalFiles::new().unwrap());
        let new = LocalFiles::new().unwrap();
        let mut releases = Vec::new();
        for _ in 0..MAXIMUM_FILE_JOBS {
            let service = old.clone();
            let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let waiter = tokio::spawn(async move {
                service
                    .run(CancellationToken::new(), move |stopped| {
                        entered_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                        assert!(stopped.is_cancelled());
                        Ok(())
                    })
                    .await
            });
            entered_rx.await.unwrap();
            waiter.abort();
            assert!(waiter.await.unwrap_err().is_cancelled());
            releases.push(release_tx);
        }
        let cancel = CancellationToken::new();
        let next = new.acquire(&cancel);
        tokio::pin!(next);
        tokio::select! {
            biased;
            result = &mut next => panic!("started while all earlier jobs were running: {result:?}"),
            () = std::future::ready(()) => {}
        }
        let closing = old.clone();
        let close = tokio::spawn(async move {
            closing.close().await;
        });
        old.owner.stopped.cancelled().await;
        assert!(!close.is_finished());
        let second = old.clone();
        let drain = tokio::spawn(async move { second.close().await });
        tokio::task::yield_now().await;
        assert!(!drain.is_finished());
        assert_eq!(old.owner.state.lock().unwrap().jobs, MAXIMUM_FILE_JOBS);
        assert!(matches!(
            old.acquire(&CancellationToken::new()).await,
            Err(FilesError::Cancelled)
        ));
        for release in releases {
            release.send(()).unwrap();
        }
        tokio::time::timeout(std::time::Duration::from_secs(2), close)
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), drain)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(old.owner.state.lock().unwrap().jobs, 0);
        let permit = next.await.unwrap();
        drop(permit);
        new.close().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn expiry_is_fixed_and_last_in_flight_owner_keeps_its_token_permit() {
        let _serial = SERIAL.lock().await;
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        std::fs::write(root.join("file"), "body").unwrap();
        let service = LocalFiles::new().unwrap();
        let binding = FilesBinding::new(FilesCaller::default(), "session", "header", root).unwrap();
        let opened = service
            .open(
                binding.clone(),
                RelativePath::new(b"file").unwrap(),
                FileKind::File,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let held = service.resource(&binding, &opened.token).unwrap();
        let expires = held.expires;
        service
            .read(
                binding.clone(),
                opened.token,
                0,
                1,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            service.resource(&binding, &opened.token).unwrap().expires,
            expires
        );
        service.release(&binding, &opened.token).unwrap();
        assert_eq!(TOKENS.available_permits(), MAXIMUM_FILE_TOKENS - 1);
        drop(held);
        assert_eq!(TOKENS.available_permits(), MAXIMUM_FILE_TOKENS);
        let opened = service
            .open(
                binding.clone(),
                RelativePath::new(b"file").unwrap(),
                FileKind::File,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        {
            let mut state = service.owner.state.lock().unwrap();
            Arc::get_mut(state.tokens.get_mut(&opened.token).unwrap())
                .unwrap()
                .expires = Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .unwrap();
        }
        assert!(matches!(
            service.resource(&binding, &opened.token),
            Err(FilesError::Unavailable)
        ));
        assert_eq!(TOKENS.available_permits(), MAXIMUM_FILE_TOKENS);
        service.close().await;
    }
}
