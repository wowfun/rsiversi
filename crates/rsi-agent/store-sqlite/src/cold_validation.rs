//! Bounded cold-read ownership and connection-scoped cooperative cancellation.
use super::*;
use std::cell::RefCell;
use tokio::sync::{OwnedSemaphorePermit, watch};
use tokio_util::sync::CancellationToken;

const CAPACITY: usize = 256;

pub(super) struct ColdValidation {
    callers: Semaphore,
    jobs: Arc<Semaphore>,
    pub(super) flights: Mutex<BTreeMap<SessionId, ProofResult>>,
    #[cfg(any(test, feature = "test-support"))]
    metrics: Metrics,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
struct Metrics {
    queue_ns: AtomicU64,
    work_ns: AtomicU64,
    cache_hits: AtomicU64,
    shared_flights: AtomicU64,
    refusals: AtomicU64,
}
impl Default for ColdValidation {
    fn default() -> Self {
        Self {
            callers: Semaphore::new(CAPACITY),
            jobs: Arc::new(Semaphore::new(CAPACITY)),
            flights: Mutex::new(BTreeMap::new()),
            #[cfg(any(test, feature = "test-support"))]
            metrics: Metrics::default(),
        }
    }
}

impl ColdValidation {
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn record_hit(&self) {
        self.metrics.cache_hits.fetch_add(1, Ordering::Relaxed);
    }

    fn caller(&self) -> Result<tokio::sync::SemaphorePermit<'_>> {
        rsi_counters::observe!(Budgets);
        self.callers.try_acquire().map_err(|_| self.refused())
    }

    fn job(&self) -> Result<OwnedSemaphorePermit> {
        rsi_counters::observe!(Budgets);
        self.jobs
            .clone()
            .try_acquire_owned()
            .map_err(|_| self.refused())
    }

    #[cfg_attr(
        not(any(test, feature = "test-support")),
        expect(
            clippy::unused_self,
            reason = "Only test builds collect per-Store refusal counts"
        )
    )]
    fn refused(&self) -> StoreError {
        #[cfg(any(test, feature = "test-support"))]
        self.metrics.refusals.fetch_add(1, Ordering::Relaxed);
        StoreError::ValidationBusy
    }
}

type ProofResult = watch::Receiver<Result<()>>;

struct PendingProof {
    owner: Arc<StoreInner>,
    session: SessionId,
    _job: OwnedSemaphorePermit,
}

impl Drop for PendingProof {
    fn drop(&mut self) {
        self.owner
            .cold_validation
            .flights
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.session);
    }
}

struct ProofJob {
    // On unwind the flight and its resources must retire before the sender closes.
    pending: PendingProof,
    #[cfg(any(test, feature = "test-support"))]
    queued: std::time::Instant,
    result: watch::Sender<Result<()>>,
}

impl ProofJob {
    fn new(owner: &Arc<StoreInner>, session: SessionId) -> Result<(Self, ProofResult)> {
        let pending = PendingProof {
            _job: owner.cold_validation.job()?,
            owner: owner.clone(),
            session,
        };
        let (result, receiver) = watch::channel(Ok(()));
        Ok((
            Self {
                pending,
                #[cfg(any(test, feature = "test-support"))]
                queued: std::time::Instant::now(),
                result,
            },
            receiver,
        ))
    }

    fn finish(self, result: Result<()>) {
        drop(self.pending);
        let _ = self.result.send(result);
    }

    fn start(self) {
        let lane = &self.pending.owner.validation_admission;
        rsi_counters::observe!(Budgets);
        if let Ok(permit) = lane.clone().try_acquire_owned() {
            self.dispatch(permit);
        } else {
            // Only a queued proof needs a task to wait independently of its callers.
            let lane = lane.clone();
            tokio::spawn(async move {
                rsi_counters::observe!(Budgets);
                let Ok(permit) = lane.acquire_owned().await else {
                    return self.finish(Err(closed()));
                };
                let PendingProof { owner, session, .. } = &self.pending;
                if owner.touch_validated_session(session) {
                    // A pin may belong to a compact blank. Reuse it in place
                    // without publishing a new catalog proof.
                    drop(permit);
                    self.finish(Ok(()));
                } else {
                    self.dispatch(permit);
                }
            });
        }
    }

    fn dispatch(self, permit: OwnedSemaphorePermit) {
        #[cfg(feature = "test-support")]
        let dispatched = std::time::Instant::now();
        tokio::task::spawn_blocking(move || {
            let PendingProof { owner, session, .. } = &self.pending;
            let result = run_validation(
                owner,
                #[cfg(any(test, feature = "test-support"))]
                self.queued,
                #[cfg(feature = "test-support")]
                dispatched,
                ReadMode::Proof,
                |transaction| owner.validate_selected(transaction, session),
                |()| {
                    let mut cache = owner.validated_sessions.lock().map_err(|_| {
                        StoreError::Io("SQLite Session proof cache mutex was poisoned".into())
                    })?;
                    cache.refresh(session);
                    Ok(())
                },
            );
            drop(permit);
            self.finish(result);
        });
    }
}

fn closed() -> StoreError {
    StoreError::Io("SQLite validation admission closed".into())
}

struct StopOnDrop(CancellationToken);
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

enum ReadMode {
    Proof,
    Private(CancellationToken),
}
thread_local! {
    static READ_SCOPE: RefCell<Option<ReadMode>> = const { RefCell::new(None) };
}
struct ReadScope(Option<ReadMode>);
impl ReadScope {
    fn enter(mode: ReadMode) -> Self {
        Self(READ_SCOPE.with(|scope| scope.replace(Some(mode))))
    }
}
impl Drop for ReadScope {
    fn drop(&mut self) {
        READ_SCOPE.with(|scope| scope.replace(self.0.take()));
    }
}
pub(super) fn in_read_scope() -> bool {
    READ_SCOPE.with(|scope| scope.borrow().is_some())
}
pub(super) fn private_cancel() -> Option<CancellationToken> {
    READ_SCOPE.with(|scope| match scope.borrow().as_ref() {
        Some(ReadMode::Private(stop)) => Some(stop.clone()),
        _ => None,
    })
}
pub(super) fn check_token(stop: &CancellationToken) -> Result<()> {
    if stop.is_cancelled() {
        Err(abandoned())
    } else {
        Ok(())
    }
}
pub(super) fn check() -> Result<()> {
    READ_SCOPE.with(|scope| match scope.borrow().as_ref() {
        Some(ReadMode::Private(stop)) => check_token(stop),
        _ => Ok(()),
    })
}
fn abandoned() -> StoreError {
    StoreError::ValidationBusy
}

struct ProgressGuard<'a>(&'a mut Connection);
impl Drop for ProgressGuard<'_> {
    fn drop(&mut self) {
        self.0
            .progress_handler(0, None::<fn() -> bool>)
            .unwrap_or_else(|error| eprintln!("SQLite validation hook cleanup failed: {error}"));
    }
}

fn run_validation<T, U>(
    owner: &StoreInner,
    #[cfg(any(test, feature = "test-support"))] queued: std::time::Instant,
    #[cfg(feature = "test-support")] dispatched: std::time::Instant,
    mode: ReadMode,
    operation: impl FnOnce(&Transaction<'_>) -> Result<T>,
    publish: impl FnOnce(T) -> Result<U>,
) -> Result<U> {
    #[cfg(feature = "test-support")]
    let _measurement = test_support::LaneProbe::start(
        Some(owner.validation_measurements.clone()),
        queued,
        dispatched,
        super::StoreOperation::Validation,
        std::any::type_name::<U>(),
    );
    #[cfg(any(test, feature = "test-support"))]
    owner.cold_validation.metrics.queue_ns.fetch_add(
        u64::try_from(queued.elapsed().as_nanos()).unwrap_or(u64::MAX),
        Ordering::Relaxed,
    );
    let mut connection = owner.validation_reader()?;
    let _epoch_guard = owner.enter_reader_epoch(2);
    super::run_connection(&mut connection, &owner.validation_admission, |connection| {
        let cancellable = matches!(mode, ReadMode::Private(_));
        let read = |db: &mut Connection| {
            let transaction = crate::read_snapshot(db)?;
            let scope = ReadScope::enter(mode);
            #[cfg(any(test, feature = "test-support"))]
            let started = std::time::Instant::now();
            let result = operation(&transaction);
            #[cfg(any(test, feature = "test-support"))]
            owner.cold_validation.metrics.work_ns.fetch_add(
                u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX),
                Ordering::Relaxed,
            );
            drop(scope);
            let result = result?;
            transaction.commit().map_err(sql_error)?;
            Ok(result)
        };
        let result = if cancellable {
            #[cfg(any(test, feature = "test-support"))]
            let steps = owner.validation_vm_steps.clone();
            connection
                .progress_handler(
                    1_000,
                    Some(move || {
                        #[cfg(any(test, feature = "test-support"))]
                        steps.fetch_add(1_000, Ordering::Relaxed);
                        check().is_err()
                    }),
                )
                .map_err(sql_error)?;
            let progress = ProgressGuard(connection);
            read(progress.0)?
        } else {
            read(connection)?
        };
        publish(result)
    })
}

impl SqliteStore {
    pub(super) async fn with_validation<T, F>(&self, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>) -> Result<T> + Send + 'static,
    {
        self.with_validation_publish(operation, Ok).await
    }

    pub(super) async fn with_validation_publish<T, U, F, G>(
        &self,
        operation: F,
        publish: G,
    ) -> Result<U>
    where
        T: Send + 'static,
        U: Send + 'static,
        F: FnOnce(&Transaction<'_>) -> Result<T> + Send + 'static,
        G: FnOnce(T) -> Result<U> + Send + 'static,
    {
        let cold = &self.inner.cold_validation;
        let _caller = cold.caller()?;
        let job = cold.job()?;
        #[cfg(any(test, feature = "test-support"))]
        let queued = std::time::Instant::now();
        rsi_counters::observe!(Budgets);
        let permit = self
            .inner
            .validation_admission
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| closed())?;
        let stop = StopOnDrop(CancellationToken::new());
        let cancel = stop.0.clone();
        let owner = self.inner.clone();
        #[cfg(feature = "test-support")]
        let dispatched = std::time::Instant::now();
        tokio::task::spawn_blocking(move || {
            let _job = job;
            let _permit = permit;
            if cancel.is_cancelled() {
                return Err(abandoned());
            }
            run_validation(
                &owner,
                #[cfg(any(test, feature = "test-support"))]
                queued,
                #[cfg(feature = "test-support")]
                dispatched,
                ReadMode::Private(cancel),
                operation,
                publish,
            )
        })
        .await
        .map_err(|error| StoreError::Io(format!("SQLite worker failed: {error}")))?
    }

    pub(super) async fn validated_activity_selection(
        &self,
        sessions: &[SessionId],
    ) -> Vec<(SessionId, Result<()>)> {
        let mut missing = Vec::new();
        {
            let mut cache = self.inner.validated_sessions.lock().ok();
            for (slot, id) in sessions.iter().enumerate() {
                if !cache.as_mut().is_some_and(|cache| cache.has_proof(id)) {
                    missing.push(slot);
                }
            }
        }
        #[cfg(any(test, feature = "test-support"))]
        self.inner.cold_validation.metrics.cache_hits.fetch_add(
            u64::try_from(sessions.len() - missing.len()).expect("bounded selection"),
            Ordering::Relaxed,
        );
        let mut selected: Vec<_> = sessions.iter().cloned().map(|id| (id, Ok(()))).collect();
        for slot in missing {
            selected[slot].1 = self.ensure_session_validated(&sessions[slot]).await;
        }
        selected
    }

    pub(super) async fn ensure_session_validated(&self, id: &SessionId) -> Result<()> {
        if self.has_cached_proof(id) || self.is_blank(id)? {
            return Ok(());
        }
        self.validate_after_miss(id).await
    }

    /// True for a compact blank. Otherwise establishes the required catalog
    /// proof before the caller opens an indexed read.
    pub(super) async fn is_blank_for_indexed_read(&self, id: &SessionId) -> Result<bool> {
        let (resident, pinned) =
            self.inner
                .validated_sessions
                .lock()
                .map_or((false, false), |mut cache| {
                    let resident = cache.touch(id);
                    (resident, !resident && cache.has_live_pin(id))
                });
        // Only catalog sessions enter the LRU. Live pins also cover compact blanks.
        if !resident && self.is_blank(id)? {
            return Ok(true);
        }
        if resident || pinned {
            #[cfg(any(test, feature = "test-support"))]
            self.inner.cold_validation.record_hit();
        } else {
            self.validate_after_miss(id).await?;
        }
        Ok(false)
    }

    fn has_cached_proof(&self, id: &SessionId) -> bool {
        let hit = self.inner.touch_validated_session(id);
        #[cfg(any(test, feature = "test-support"))]
        if hit {
            self.inner.cold_validation.record_hit();
        }
        hit
    }

    pub(super) async fn validate_after_miss(&self, id: &SessionId) -> Result<()> {
        let cold = &self.inner.cold_validation;
        let _caller = cold.caller()?;
        let (mut result, job) = {
            let mut flights = cold
                .flights
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.has_cached_proof(id) {
                return Ok(());
            }
            if let Some(result) = flights.get(id) {
                #[cfg(any(test, feature = "test-support"))]
                cold.metrics.shared_flights.fetch_add(1, Ordering::Relaxed);
                (result.clone(), None)
            } else {
                let (job, result) = ProofJob::new(&self.inner, id.clone())?;
                flights.insert(id.clone(), result.clone());
                (result, Some(job))
            }
        };
        if let Some(job) = job {
            job.start();
        }
        // Every subscriber is installed before the single result is sent.
        result
            .changed()
            .await
            .map_err(|_| StoreError::Io("SQLite validation worker stopped".into()))?;
        result.borrow_and_update().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::future::Future;
    #[cfg(unix)]
    use std::task::Poll;

    #[test]
    fn proof_wakes_waiters_after_releasing_its_writer_lease() {
        use std::task::{Context, Wake, Waker};

        struct OfflineProbe {
            root: std::path::PathBuf,
            acquired: std::sync::atomic::AtomicBool,
        }
        impl Wake for OfflineProbe {
            fn wake(self: Arc<Self>) {
                let lease = filesystem::acquire_existing_writer_lock(&self.root);
                self.acquired.store(lease.is_ok(), Ordering::SeqCst);
            }
        }

        let root = super::super::tests::private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        let id = SessionId::new("wake-proof").unwrap();
        let (job, mut result) = ProofJob::new(&store.inner, id.clone()).unwrap();
        store
            .inner
            .cold_validation
            .flights
            .lock()
            .unwrap()
            .insert(id, result.clone());
        let probe = Arc::new(OfflineProbe {
            root: root.path().to_owned(),
            acquired: std::sync::atomic::AtomicBool::new(false),
        });
        let waker = Waker::from(probe.clone());
        let mut changed = std::pin::pin!(result.changed());
        assert!(
            changed
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        drop(store);
        job.finish(Ok(()));
        assert!(
            probe.acquired.load(Ordering::SeqCst),
            "proof worker still owns the writer at notification"
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn failed_flight_owner_resolves_waiters_and_allows_a_new_proof() {
        let root = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(root.path()).unwrap();
        let id = super::super::tests::seed_session(&store, "failed-flight").await;
        drop(store);
        let store = SqliteStore::open(root.path()).unwrap();
        let (job, result) = ProofJob::new(&store.inner, id.clone()).unwrap();
        store
            .inner
            .cold_validation
            .flights
            .lock()
            .unwrap()
            .insert(id.clone(), result);
        let mut waiter = Box::pin(store.ensure_session_validated(&id));
        std::future::poll_fn(|cx| {
            assert!(waiter.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        let task = tokio::spawn(async move {
            let _pending = job;
            panic!("injected validation owner failure");
        });
        assert!(task.await.unwrap_err().is_panic());
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(2), waiter)
                .await
                .unwrap(),
            Err(StoreError::Io(_))
        ));
        assert!(
            store
                .inner
                .cold_validation
                .flights
                .lock()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store.inner.cold_validation.jobs.available_permits(),
            CAPACITY
        );
        store.ensure_session_validated(&id).await.unwrap();
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn poisoned_proof_cache_refuses_publication_and_releases_flight() {
        let root = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(root.path()).unwrap();
        let id = super::super::tests::seed_session(&store, "poisoned-proof").await;
        drop(store);
        let store = SqliteStore::open(root.path()).unwrap();
        let owner = store.inner.clone();
        assert!(
            std::thread::spawn(move || {
                let _cache = owner.validated_sessions.lock().unwrap();
                panic!("injected cache failure");
            })
            .join()
            .is_err()
        );
        assert!(matches!(
            store.ensure_session_validated(&id).await,
            Err(StoreError::Io(_))
        ));
        assert!(
            store
                .inner
                .cold_validation
                .flights
                .lock()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store.inner.cold_validation.jobs.available_permits(),
            CAPACITY
        );
        assert!(matches!(
            store.ensure_session_validated(&id).await,
            Err(StoreError::Io(_))
        ));
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn cancelled_private_queued_read_never_dispatches() {
        let root = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(root.path()).unwrap();
        let lane = store
            .inner
            .validation_admission
            .clone()
            .acquire_owned()
            .await
            .unwrap();
        let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = ran.clone();
        let mut read = Box::pin(store.with_validation(move |_| {
            observed.store(true, Ordering::Relaxed);
            Ok(())
        }));
        std::future::poll_fn(|cx| {
            assert!(read.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        drop(read);
        drop(lane);
        assert!(!ran.load(Ordering::Relaxed));
        assert_eq!(
            store.inner.cold_validation.jobs.available_permits(),
            CAPACITY
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn proof_scan_survives_all_waiter_deadlines_and_publishes_once() {
        let root = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(root.path()).unwrap();
        let id = super::super::tests::seed_session(&store, "proof-deadlines").await;
        drop(store);
        let store = SqliteStore::open(root.path()).unwrap();
        let (entered_tx, entered) = tokio::sync::oneshot::channel();
        let (release, gate) = std::sync::mpsc::channel();
        *store.inner.validation_barrier.lock().unwrap() = Some((entered_tx, gate));
        let owner = store.clone();
        let selected = id.clone();
        let first = tokio::spawn(async move { owner.ensure_session_validated(&selected).await });
        entered.await.unwrap();
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        for _ in 0..3 {
            let mut next = Box::pin(store.ensure_session_validated(&id));
            std::future::poll_fn(|cx| {
                assert!(
                    next.as_mut().poll(cx).is_pending(),
                    "next caller must join the ongoing scan"
                );
                Poll::Ready(())
            })
            .await;
            drop(next);
        }
        assert_eq!(
            store.inner.cold_validation.jobs.available_permits(),
            CAPACITY - 1
        );
        release.send(()).unwrap();
        let drained = tokio::time::timeout(
            Duration::from_secs(2),
            store
                .inner
                .cold_validation
                .jobs
                .clone()
                .acquire_many_owned(u32::try_from(CAPACITY).unwrap()),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(store.inner.touch_validated_session(&id));
        assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 1);
        drop(drained);
        let hits = store.cold_validation_metrics().cache_hits;
        store.ensure_session_validated(&id).await.unwrap();
        assert_eq!(store.cold_validation_metrics().cache_hits, hits + 1);
        assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn saturated_jobs_allow_joining_a_flight_but_refuse_new_work() {
        let root = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(root.path()).unwrap();
        let id = super::super::tests::seed_session(&store, "shared-at-capacity").await;
        drop(store);
        let store = SqliteStore::open(root.path()).unwrap();
        let lane = store
            .inner
            .validation_admission
            .clone()
            .acquire_owned()
            .await
            .unwrap();
        let mut first = std::pin::pin!(store.ensure_session_validated(&id));
        std::future::poll_fn(|cx| {
            assert!(first.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        // The lane barrier keeps the first flight incomplete while unrelated
        // ownership fills every remaining job slot without consuming callers.
        let jobs = store
            .inner
            .cold_validation
            .jobs
            .clone()
            .try_acquire_many_owned(u32::try_from(CAPACITY - 1).unwrap())
            .unwrap();
        assert_eq!(store.inner.cold_validation.jobs.available_permits(), 0);
        let mut second = std::pin::pin!(store.ensure_session_validated(&id));
        std::future::poll_fn(|cx| {
            assert!(second.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        assert_eq!(store.cold_validation_metrics().shared_flights, 1);
        let fresh = SessionId::new("new-flight-at-capacity").unwrap();
        assert!(matches!(
            store.ensure_session_validated(&fresh).await,
            Err(StoreError::ValidationBusy)
        ));
        assert_eq!(store.cold_validation_metrics().admission_refusals, 1);
        assert_eq!(
            store.inner.cold_validation.callers.available_permits(),
            CAPACITY - 2
        );
        drop(jobs);
        drop(lane);
        let (first, second) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(first, second)
        })
        .await
        .unwrap();
        first.unwrap();
        second.unwrap();
        assert!(store.inner.touch_validated_session(&id));
        assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 1);
        assert_eq!(
            store.inner.cold_validation.callers.available_permits(),
            CAPACITY
        );
        let drained = tokio::time::timeout(
            Duration::from_secs(2),
            store
                .inner
                .cold_validation
                .jobs
                .clone()
                .acquire_many_owned(u32::try_from(CAPACITY).unwrap()),
        )
        .await
        .unwrap()
        .unwrap();
        drop(drained);
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn abandoned_sql_is_interrupted_and_hook_does_not_poison_reuse() {
        let root = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(root.path()).unwrap();
        let worker = store.clone();
        let task = tokio::spawn(async move {
            worker.with_validation(|tx| {
                tx.query_row("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<100000000) SELECT sum(x) FROM n", [], |row| row.get::<_, i64>(0)).map_err(sql_error)
            }).await
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while store.inner.validation_vm_steps.load(Ordering::Relaxed) < 10_000 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        let drained = tokio::time::timeout(
            Duration::from_secs(2),
            store
                .inner
                .cold_validation
                .jobs
                .clone()
                .acquire_many_owned(u32::try_from(CAPACITY).unwrap()),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(store.inner.validation_vm_steps.load(Ordering::Relaxed) < 10_000_000);
        drop(drained);
        assert_eq!(
            store
                .with_validation(|tx| tx
                    .query_row("SELECT 42", [], |row| row.get::<_, i64>(0))
                    .map_err(sql_error))
                .await
                .unwrap(),
            42
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn completed_read_can_publish_after_its_waiter_leaves() {
        let root = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(root.path()).unwrap();
        let (entered_tx, entered) = tokio::sync::oneshot::channel();
        let (release, gate) = std::sync::mpsc::channel();
        let published = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let output = published.clone();
        let worker = store.clone();
        let task = tokio::spawn(async move {
            worker
                .with_validation_publish(
                    |tx| {
                        tx.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))
                            .map_err(sql_error)
                    },
                    move |value| {
                        entered_tx.send(()).unwrap();
                        gate.recv().unwrap();
                        output.store(true, Ordering::Release);
                        Ok(value)
                    },
                )
                .await
        });
        entered.await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(
            store.inner.cold_validation.jobs.available_permits(),
            CAPACITY - 1
        );
        release.send(()).unwrap();
        let drained = tokio::time::timeout(
            Duration::from_secs(2),
            store
                .inner
                .cold_validation
                .jobs
                .clone()
                .acquire_many_owned(u32::try_from(CAPACITY).unwrap()),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(published.load(Ordering::Acquire));
        drop(drained);
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn cold_queue_refuses_capacity_before_dispatch_and_releases_cancelled_jobs() {
        let root = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(root.path()).unwrap();
        let lane = store
            .inner
            .validation_admission
            .clone()
            .acquire_owned()
            .await
            .unwrap();
        let mut tasks = Vec::new();
        for _ in 0..CAPACITY {
            let worker = store.clone();
            tasks.push(tokio::spawn(async move {
                worker.with_validation(|_| Ok(())).await
            }));
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            while store.inner.cold_validation.jobs.available_permits() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(matches!(
            store
                .with_validation(|_| -> Result<()> { panic!("refused job dispatched") })
                .await,
            Err(StoreError::ValidationBusy)
        ));
        for task in tasks {
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
        }
        drop(lane);
        let drained = tokio::time::timeout(
            Duration::from_secs(2),
            store
                .inner
                .cold_validation
                .jobs
                .clone()
                .acquire_many_owned(u32::try_from(CAPACITY).unwrap()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            store.inner.cold_validation.callers.available_permits(),
            CAPACITY
        );
        drop(drained);
    }
    #[test]
    fn cancelled_read_scope_refuses_instead_of_reporting_io() {
        let stop = CancellationToken::new();
        stop.cancel();
        let scope = ReadScope::enter(ReadMode::Private(stop));
        assert!(matches!(check(), Err(StoreError::ValidationBusy)));
        drop(scope);
        assert!(check().is_ok());
    }

    #[test]
    fn sqlite_interruption_is_a_refusal_only_for_owned_read_validation() {
        let interrupted = || {
            rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_INTERRUPT),
                None,
            )
        };
        assert!(matches!(sql_error(interrupted()), StoreError::Io(_)));
        let scope = ReadScope::enter(ReadMode::Proof);
        assert!(matches!(
            sql_error(interrupted()),
            StoreError::ValidationBusy
        ));
        drop(scope);
        assert!(matches!(sql_error(interrupted()), StoreError::Io(_)));
    }
}

#[cfg(any(test, feature = "test-support"))]
/// Cumulative observations of this Store's bounded cold-validation lane.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct ColdValidationMetrics {
    /// Calls satisfied by an existing validated Session proof.
    pub cache_hits: u64,
    /// Callers joining an already-owned proof flight.
    pub shared_flights: u64,
    /// Refused cold caller or job admissions.
    pub admission_refusals: u64,
    /// Total nanoseconds queued and dispatched before validation starts.
    pub queue_dispatch_ns: u64,
    /// Total nanoseconds executing validation operations.
    pub work_ns: u64,
}
#[cfg(any(test, feature = "test-support"))]
impl SqliteStore {
    /// Returns cumulative observations without retaining identities or individual samples.
    pub fn cold_validation_metrics(&self) -> ColdValidationMetrics {
        let cold = &self.inner.cold_validation.metrics;
        ColdValidationMetrics {
            cache_hits: cold.cache_hits.load(Ordering::Relaxed),
            shared_flights: cold.shared_flights.load(Ordering::Relaxed),
            admission_refusals: cold.refusals.load(Ordering::Relaxed),
            queue_dispatch_ns: cold.queue_ns.load(Ordering::Relaxed),
            work_ns: cold.work_ns.load(Ordering::Relaxed),
        }
    }
}
