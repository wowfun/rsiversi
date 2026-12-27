#![allow(clippy::wildcard_imports)] // This is one implementation partition of runtime.

use super::*;

use hashlink::linked_hash_map::Entry;
use tokio::sync::oneshot;

pub(super) type ReconciliationTicket = oneshot::Receiver<()>;

enum Waiter {
    Done(oneshot::Sender<()>),
    Snapshot(oneshot::Sender<FiberSnapshot>),
}

type Waiters = smallvec::SmallVec<[Waiter; 1]>;

#[derive(Default)]
pub(super) struct ReconciliationFrontier {
    ready: hashlink::LinkedHashMap<FiberId, Waiters>,
    active: BTreeMap<FiberId, Waiters>,
    rerun: BTreeMap<FiberId, Waiters>,
}

impl ReconciliationFrontier {
    fn enqueue(&mut self, id: FiberId) -> &mut Waiters {
        if self.active.contains_key(&id) {
            return self.rerun.entry(id).or_default();
        }
        // LinkedHashMap::or_insert refreshes an occupied entry. Coalescing a
        // second request must leave the first request in its FIFO position.
        match self.ready.entry(id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(Waiters::new()),
        }
    }

    pub(super) fn barrier(&mut self, id: FiberId) -> ReconciliationTicket {
        let (done, ticket) = oneshot::channel();
        self.enqueue(id).push(Waiter::Done(done));
        ticket
    }

    fn claim(&mut self, id: FiberId) -> bool {
        let Some(observers) = self.ready.remove(&id) else {
            return false;
        };
        self.active.insert(id, observers);
        true
    }

    fn take(&mut self, active_limit: usize) -> Option<FiberId> {
        if self.active.len() >= active_limit {
            return None;
        }
        let (id, waiters) = self.ready.pop_front()?;
        self.active.insert(id, waiters);
        Some(id)
    }

    fn finish(&mut self, id: FiberId, registered: bool) -> Waiters {
        let mut waiters = self.active.remove(&id).expect("transition owns a claim");
        if let Some(later) = self.rerun.remove(&id) {
            if registered {
                self.ready.insert(id, later);
            } else {
                waiters.extend(later);
            }
        }
        waiters
    }

    fn abandon(&mut self, id: FiberId) {
        // A cancelled nested poll has not completed either group.
        let waiters = self.finish(id, false);
        self.ready.insert(id, waiters);
    }

    fn has_queued(&self) -> bool {
        !self.ready.is_empty() || !self.rerun.is_empty()
    }

    fn is_idle(&self) -> bool {
        self.ready.is_empty() && self.active.is_empty() && self.rerun.is_empty()
    }

    #[cfg(test)]
    fn invariants_hold(&self) -> bool {
        self.ready.keys().all(|id| !self.active.contains_key(id))
            && self.rerun.keys().all(|id| self.active.contains_key(id))
    }
}

impl RuntimeState {
    pub(super) fn claim_scheduler(&mut self) -> bool {
        !std::mem::replace(&mut self.reconciliation_worker_running, true)
    }
}

struct PausedReconciliation<'a> {
    inner: &'a RuntimeInner,
}

struct NestedIntentClaim<'a> {
    runtime: &'a Runtime,
    fiber: Arc<Fiber>,
    completed: bool,
}

impl NestedIntentClaim<'_> {
    fn finish(mut self) {
        self.completed = true;
        self.runtime.finish_scheduled_intent(&self.fiber);
        self.runtime.inner.scheduler_wakeup.notify_one();
    }
}

impl Drop for NestedIntentClaim<'_> {
    fn drop(&mut self) {
        if self.completed {
            return;
        }
        let mut state = self
            .runtime
            .inner
            .state
            .lock()
            .expect("runtime state poisoned");
        state.reconciliations.abandon(self.fiber.id);
        drop(state);
        self.runtime.inner.scheduler_wakeup.notify_one();
    }
}

impl<'a> PausedReconciliation<'a> {
    fn new(inner: &'a RuntimeInner) -> Self {
        inner.paused_reconciliations.fetch_add(1, Ordering::AcqRel);
        inner.scheduler_wakeup.notify_one();
        Self { inner }
    }
}

impl Drop for PausedReconciliation<'_> {
    fn drop(&mut self) {
        let previous = self
            .inner
            .paused_reconciliations
            .fetch_sub(1, Ordering::AcqRel);
        debug_assert!(previous > 0);
        self.inner.scheduler_wakeup.notify_one();
    }
}

tokio::task_local! {
    /// The one scheduler slot held by the current Fiber transition. Nested
    /// apply and dependent barriers temporarily transfer this slot instead of
    /// blocking behind their own parent.
    static RECONCILIATION_SLOT: std::cell::RefCell<Option<tokio::sync::OwnedSemaphorePermit>>;
}

impl Fiber {
    fn cancel_loading_activation(&self) {
        let data = self.data.lock().expect("fiber state poisoned");
        if matches!(data.state, FiberState::Loading)
            && let Some(active) = data.active.as_ref()
        {
            active.activation_cancellation.cancel();
        }
    }
}

impl PendingApplyOwnership {
    pub(super) fn acknowledge(mut self, runtime: Runtime) -> FiberHandle {
        self.armed = false;
        FiberHandle {
            runtime,
            fiber: self.fiber.clone(),
        }
    }
}

impl Drop for PendingApplyOwnership {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.fiber.apply_cancellation.cancel();
        if let Some(inner) = self.runtime.upgrade() {
            Runtime { inner }.request_disposal(&self.fiber);
        }
    }
}

impl Runtime {
    pub(super) fn request_reconciliation(
        &self,
        id: FiberId,
    ) -> Option<oneshot::Receiver<FiberSnapshot>> {
        let (answer, reply) = oneshot::channel();
        let spawn = {
            let mut state = self.inner.state.lock().expect("runtime state poisoned");
            state.fibers.get(&id)?.cancel_loading_activation();
            state
                .reconciliations
                .enqueue(id)
                .push(Waiter::Snapshot(answer));
            state.claim_scheduler()
        };
        self.start_reconciliation_requests(spawn);
        Some(reply)
    }

    pub(super) fn retry_reconciliation(&self, id: FiberId) {
        let mut state = self.inner.state.lock().expect("runtime state poisoned");
        // Called by the current transition before it has installed Loading.
        state.reconciliations.enqueue(id);
    }

    pub(super) fn request_disposal(&self, fiber: &Arc<Fiber>) {
        if !fiber.disposal.try_start() {
            return;
        }
        let spawn = {
            let mut state = self.inner.state.lock().expect("runtime state poisoned");
            // Loading installation takes the same lock. It either observes
            // disposal or publishes the exact token we cancel here.
            fiber.disposal_requested.cancel();
            fiber.cancel_loading_activation();
            state.reconciliations.enqueue(fiber.id);
            state.claim_scheduler()
        };
        self.start_reconciliation_requests(spawn);
    }

    /// Nested work may claim its own ready intent when a single scheduler
    /// slot is being shared with the parent.
    pub(super) async fn drive_nested_intent(&self, id: FiberId) {
        if RECONCILIATION_SLOT.try_with(|_| ()).is_err() {
            return;
        }
        let fiber = {
            let mut state = self.inner.state.lock().expect("runtime state poisoned");
            if !state.reconciliations.claim(id) {
                return;
            }
            Arc::clone(&state.fibers[&id])
        };
        let claim = NestedIntentClaim {
            runtime: self,
            fiber,
            completed: false,
        };
        self.drive_transition(&claim.fiber).await;
        claim.finish();
    }

    /// Runs an operation without retaining the current transition slot, then
    /// reacquires the slot before the enclosing Fiber resumes mutation.
    pub(super) async fn yield_reconciliation_slot<F, T>(&self, operation: F) -> T
    where
        F: std::future::Future<Output = T>,
    {
        let permit = RECONCILIATION_SLOT
            .try_with(|slot| slot.borrow_mut().take())
            .ok()
            .flatten();
        let Some(permit) = permit else {
            return operation.await;
        };
        drop(permit);
        let paused = PausedReconciliation::new(&self.inner);
        // Reinstall the slot before an unwind reaches the enclosing
        // reconciliation catch boundary, so rollback cannot bypass admission.
        let output = std::panic::AssertUnwindSafe(operation).catch_unwind().await;
        let permit = self.inner.resources.reconciliations.acquire().await;
        RECONCILIATION_SLOT.with(|slot| {
            let previous = slot.borrow_mut().replace(permit);
            debug_assert!(previous.is_none());
        });
        drop(paused);
        match output {
            Ok(output) => output,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    pub(super) async fn with_reconciliation_slot<F, T>(&self, operation: F) -> T
    where
        F: std::future::Future<Output = T>,
    {
        let permit = self.inner.resources.reconciliations.acquire().await;
        RECONCILIATION_SLOT
            .scope(std::cell::RefCell::new(Some(permit)), operation)
            .await
    }

    pub(super) fn notify_appearances(
        &self,
        services: &[ServiceSlot],
        locals: &[LocalSlot],
        except: Option<FiberId>,
    ) {
        if services.is_empty() && locals.is_empty() {
            return;
        }
        let spawn = {
            let mut state = self.inner.state.lock().expect("runtime state poisoned");
            let affected = Self::dependent_ids(&state, services, locals, except);
            if affected.is_empty() {
                return;
            }
            for id in affected {
                state.reconciliations.enqueue(id);
            }
            state.claim_scheduler()
        };
        self.start_reconciliation_requests(spawn);
    }

    fn dependent_ids(
        state: &RuntimeState,
        services: &[ServiceSlot],
        locals: &[LocalSlot],
        except: Option<FiberId>,
    ) -> BTreeSet<FiberId> {
        services
            .iter()
            .filter_map(|slot| state.dependents.get(slot))
            .chain(
                locals
                    .iter()
                    .filter_map(|slot| state.local_dependents.get(slot)),
            )
            .flatten()
            .copied()
            .filter(|id| Some(*id) != except)
            .collect()
    }

    /// A Loading generation cannot publish after losing an exact provider.
    /// Withdraw visibility and cancel those activations under one lock.
    pub(super) fn request_withdrawals_locked(
        state: &mut RuntimeState,
        services: &[ServiceSlot],
        locals: &[LocalSlot],
        except: Option<FiberId>,
    ) -> (Vec<(FiberId, ReconciliationTicket)>, bool) {
        let ids = Self::dependent_ids(state, services, locals, except);
        let mut tickets = Vec::with_capacity(ids.len());
        for id in ids {
            state.fibers[&id].cancel_loading_activation();
            tickets.push((id, state.reconciliations.barrier(id)));
        }
        let spawn = !tickets.is_empty() && state.claim_scheduler();
        (tickets, spawn)
    }

    pub(super) fn start_reconciliation_requests(&self, spawn: bool) {
        if !spawn {
            self.inner.scheduler_wakeup.notify_one();
            return;
        }
        let usage = self
            .inner
            .resources
            .scheduler_workers
            .try_reserve(1)
            .expect("one scheduler-running flag owns the single worker reservation");
        let runtime = self.clone();
        self.execution()
            .spawn_detached(async move { runtime.run_reconciliation_worker(usage).await });
    }

    async fn run_reconciliation_worker(&self, mut worker_usage: ResourceReservation) {
        let concurrency = self
            .inner
            .limits
            .execution
            .maximum_concurrent_reconciliations;
        let mut active = futures_util::stream::FuturesUnordered::new();
        loop {
            let active_limit = concurrency
                .saturating_add(self.inner.paused_reconciliations.load(Ordering::Acquire))
                .min(self.inner.limits.topology.maximum_fibers);
            while let Some(fiber) = self.take_scheduled_intent(active_limit) {
                active.push(async move {
                    let transition = contain_panic_result(
                        std::panic::AssertUnwindSafe(self.drive_transition(&fiber))
                            .catch_unwind()
                            .await,
                    );
                    if transition.is_err() {
                        self.mark_terminal_owned(format!(
                            "runtime-owned Fiber {} transition escaped containment",
                            fiber.id.0
                        ));
                    }
                    fiber
                });
            }
            if active.is_empty() {
                let should_stop = {
                    let mut state = self.inner.state.lock().expect("runtime state poisoned");
                    if state.reconciliations.has_queued() {
                        false
                    } else {
                        state.reconciliation_worker_running = false;
                        // State serialization keeps the running flag and the
                        // one-worker ledger at one linearization point.
                        worker_usage.shrink_to(0);
                        true
                    }
                };
                if should_stop {
                    self.inner.scheduler_idle.notify_waiters();
                    return;
                }
                self.inner.scheduler_wakeup.notified().await;
                continue;
            }

            let wakeup = self.inner.scheduler_wakeup.notified();
            tokio::pin!(wakeup);
            wakeup.as_mut().enable();
            let completed = tokio::select! {
                completed = active.next() => completed,
                () = wakeup.as_mut() => None,
            };
            if let Some(fiber) = completed {
                self.finish_scheduled_intent(&fiber);
            }
        }
    }

    fn take_scheduled_intent(&self, active_limit: usize) -> Option<Arc<Fiber>> {
        let mut state = self.inner.state.lock().expect("runtime state poisoned");
        let id = state.reconciliations.take(active_limit)?;
        Some(Arc::clone(&state.fibers[&id]))
    }

    fn finish_scheduled_intent(&self, fiber: &Fiber) {
        let (waiters, snapshot) = {
            let mut state = self.inner.state.lock().expect("runtime state poisoned");
            let registered = state.fibers.contains_key(&fiber.id);
            let waiters = state.reconciliations.finish(fiber.id, registered);
            let snapshot = waiters
                .iter()
                .any(|waiter| matches!(waiter, Waiter::Snapshot(_)))
                .then(|| fiber.snapshot());
            (waiters, snapshot)
        };
        // Sending can run arbitrary wakers. Release the registry first.
        for waiter in waiters {
            match waiter {
                Waiter::Done(tx) => {
                    let _ = tx.send(());
                }
                Waiter::Snapshot(tx) => {
                    let _ = tx.send(
                        snapshot
                            .as_ref()
                            .expect("reconfiguration captured its snapshot")
                            .clone(),
                    );
                }
            }
        }
    }

    pub(super) async fn wait_scheduler_idle(&self) {
        loop {
            let notified = self.inner.scheduler_idle.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let idle = {
                let state = self.inner.state.lock().expect("runtime state poisoned");
                !state.reconciliation_worker_running && state.reconciliations.is_idle()
            };
            if idle {
                return;
            }
            notified.as_mut().await;
        }
    }

    async fn drive_transition(&self, fiber: &Arc<Fiber>) {
        // Only the active queue owner can enter. Re-requests stay in the
        // rerun queue until this transition finishes or returns its claim.
        if fiber.disposal_requested.is_cancelled() {
            self.run_scheduled_disposal(Arc::clone(fiber)).await;
        } else {
            self.with_reconciliation_slot(self.reconcile_fiber(Arc::clone(fiber)))
                .await;
        }
    }

    pub(super) async fn join_reconciliation_requests(
        &self,
        tickets: Vec<(FiberId, ReconciliationTicket)>,
    ) {
        if tickets.is_empty() {
            return;
        }
        self.yield_reconciliation_slot(async {
            futures_util::stream::iter(tickets)
                .for_each_concurrent(
                    self.inner
                        .limits
                        .execution
                        .maximum_concurrent_reconciliations,
                    |(id, ticket)| async move {
                        self.drive_nested_intent(id).await;
                        ticket
                            .await
                            .expect("admitted withdrawal settles before its driver retires");
                    },
                )
                .await;
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PreparedActivation, Requirement};

    #[test]
    fn active_rerequests_stay_out_of_the_ready_frontier() {
        const ACTIVE: usize = 4_096;
        let active_id_limit = u64::try_from(ACTIVE).expect("test size fits a Fiber ID");
        let mut frontier = ReconciliationFrontier::default();
        for raw in 1..=active_id_limit {
            frontier.enqueue(FiberId(raw));
        }
        for raw in 1..=active_id_limit {
            assert_eq!(frontier.take(ACTIVE), Some(FiberId(raw)));
        }
        assert!(frontier.ready.is_empty());
        assert_eq!(frontier.active.len(), ACTIVE);

        for raw in 1..=active_id_limit {
            frontier.enqueue(FiberId(raw));
            frontier.enqueue(FiberId(raw));
        }
        assert!(frontier.ready.is_empty());
        assert_eq!(frontier.rerun.len(), ACTIVE);
        assert!(frontier.invariants_hold());
        assert_eq!(frontier.take(ACTIVE + 1), None);

        let completed = FiberId(active_id_limit);
        frontier.finish(completed, true);
        assert_eq!(frontier.ready.len(), 1);
        assert!(frontier.ready.contains_key(&completed));
        assert!(!frontier.rerun.contains_key(&completed));
        assert!(frontier.invariants_hold());
        assert_eq!(frontier.take(ACTIVE), Some(completed));
    }

    #[test]
    fn rerun_does_not_overtake_an_already_ready_fiber() {
        let repeatedly_requested = FiberId(1);
        let waiting = FiberId(2);
        let mut frontier = ReconciliationFrontier::default();

        frontier.enqueue(repeatedly_requested);
        assert_eq!(frontier.take(1), Some(repeatedly_requested));
        frontier.enqueue(waiting);
        frontier.enqueue(repeatedly_requested);
        frontier.finish(repeatedly_requested, true);

        assert_eq!(
            frontier.take(1),
            Some(waiting),
            "a rerun must join the tail instead of starving ready work"
        );
    }

    #[test]
    fn requeued_arbitrary_claim_joins_the_ready_tail() {
        let first = FiberId(1);
        let claimed = FiberId(2);
        let mut frontier = ReconciliationFrontier::default();

        frontier.enqueue(first);
        frontier.enqueue(claimed);
        frontier.enqueue(first);
        assert_eq!(frontier.ready.front().unwrap().0, &first);
        assert!(frontier.claim(claimed));
        frontier.enqueue(claimed);
        frontier.finish(claimed, true);

        assert_eq!(frontier.take(1), Some(first));
        assert_eq!(frontier.take(2), Some(claimed));
        assert!(frontier.invariants_hold());
    }

    #[test]
    fn arbitrary_claims_leave_no_ready_work() {
        const FIBERS: u64 = 4_096;
        let mut frontier = ReconciliationFrontier::default();
        for raw in 1..=FIBERS {
            frontier.enqueue(FiberId(raw));
        }
        for raw in (1..=FIBERS).rev() {
            let id = FiberId(raw);
            assert!(frontier.claim(id));
            frontier.finish(id, false);
        }

        assert!(frontier.ready.is_empty());
        assert_eq!(frontier.take(1), None);
        assert!(frontier.invariants_hold());
    }

    #[test]
    fn abandoned_and_removed_work_preserves_frontier_ownership() {
        let abandoned = FiberId(1);
        let removed = FiberId(2);
        let mut frontier = ReconciliationFrontier::default();

        frontier.enqueue(abandoned);
        assert!(frontier.claim(abandoned));
        frontier.abandon(abandoned);
        assert!(frontier.ready.contains_key(&abandoned));

        frontier.enqueue(removed);
        assert!(frontier.claim(removed));
        frontier.enqueue(removed);
        frontier.finish(removed, false);
        assert!(!frontier.ready.contains_key(&removed));
        assert!(!frontier.rerun.contains_key(&removed));
        assert!(frontier.invariants_hold());
    }

    #[derive(Debug)]
    struct PassiveFactory;

    #[async_trait::async_trait]
    impl PluginFactory for PassiveFactory {
        fn prepare(&self, desired: &ConfigValue) -> Result<PreparedActivation> {
            Ok(PreparedActivation::new(desired.clone()))
        }

        async fn activate(&self, _: ActivationPlan) -> Result<()> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct GatedProvider;

    #[async_trait::async_trait]
    impl PluginFactory for GatedProvider {
        fn prepare(&self, desired: &ConfigValue) -> Result<PreparedActivation> {
            Ok(PreparedActivation::new(desired.clone()))
        }

        async fn activate(&self, plan: ActivationPlan) -> Result<()> {
            plan.context().provide(
                "saturation-trigger",
                "test.saturation-trigger",
                ContractVersion(1),
                Arc::new(GatedEndpoint),
            )?;
            Ok(())
        }
    }

    #[derive(Debug)]
    struct GatedEndpoint;

    #[async_trait::async_trait]
    impl ServiceEndpoint for GatedEndpoint {
        async fn serve(&self, _: InvocationContext, _: crate::ProviderChannel<'_>) -> Result<()> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct GatedConsumer {
        started: Arc<tokio::sync::Semaphore>,
        release: Arc<tokio::sync::Semaphore>,
    }

    #[async_trait::async_trait]
    impl PluginFactory for GatedConsumer {
        fn prepare(&self, desired: &ConfigValue) -> Result<PreparedActivation> {
            Ok(
                PreparedActivation::new(desired.clone()).requiring(Requirement::new(
                    "saturation-trigger",
                    "test.saturation-trigger",
                    ContractVersion(1),
                )),
            )
        }

        async fn activate(&self, _: ActivationPlan) -> Result<()> {
            self.started.add_permits(1);
            self.release
                .acquire()
                .await
                .expect("the activation gate remains open")
                .forget();
            Ok(())
        }
    }

    #[derive(Debug)]
    struct PanickingDropFactory;

    impl Drop for PanickingDropFactory {
        fn drop(&mut self) {
            panic!("factory drop panic evidence");
        }
    }

    #[async_trait::async_trait]
    impl PluginFactory for PanickingDropFactory {
        fn prepare(&self, desired: &ConfigValue) -> Result<PreparedActivation> {
            Ok(PreparedActivation::new(desired.clone()))
        }

        async fn activate(&self, _: ActivationPlan) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn claiming_an_intent_separates_current_and_future_waiters() {
        let id = FiberId(1);
        let mut queue = ReconciliationFrontier::default();
        let mut first = queue.barrier(id);
        assert!(queue.claim(id));
        let mut second = queue.barrier(id);
        for waiter in queue.finish(id, true) {
            let Waiter::Done(done) = waiter else {
                unreachable!()
            };
            done.send(()).unwrap();
        }
        first.try_recv().unwrap();
        assert!(matches!(
            second.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert_eq!(queue.take(1), Some(id));
        let mut last = queue.barrier(id);
        for waiter in queue.finish(id, false) {
            let Waiter::Done(done) = waiter else {
                unreachable!()
            };
            done.send(()).unwrap();
        }
        second.try_recv().unwrap();
        last.try_recv().unwrap();
        assert!(queue.is_idle());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn every_waiter_receives_the_first_result_including_its_request() {
        let runtime = Runtime::default();
        let fiber = runtime
            .root()
            .apply(
                ResolvedFactory::linked(
                    "coalescing",
                    "1",
                    UpdateMode::Replayable,
                    Arc::new(PassiveFactory),
                ),
                ConfigValue::Null,
            )
            .await
            .unwrap();
        let replies = (0..1024)
            .map(|_| runtime.request_reconciliation(fiber.id()).unwrap())
            .collect::<Vec<_>>();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            for reply in replies {
                assert_eq!(reply.await.unwrap().state, FiberState::Active);
            }
        })
        .await
        .expect("concurrent settlement overtook registration");
        assert!(fiber.dispose().await.is_clean());
        assert!(runtime.shutdown().await.is_complete());
    }

    #[tokio::test(start_paused = true)]
    async fn reconfigure_waits_for_the_run_that_includes_it() {
        let runtime = Runtime::default();
        let started = Arc::new(tokio::sync::Semaphore::new(0));
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        let consumer = runtime
            .root()
            .apply(
                crate::plugin::resolved_test_factory(Arc::new(GatedConsumer {
                    started: Arc::clone(&started),
                    release: Arc::clone(&release),
                })),
                ConfigValue::Null,
            )
            .await
            .unwrap();
        assert!(matches!(consumer.snapshot().state, FiberState::Pending(_)));
        runtime.wait_scheduler_idle().await;
        let provider = runtime
            .root()
            .apply(
                ResolvedFactory::linked(
                    "saturation-provider",
                    "1",
                    UpdateMode::Replayable,
                    Arc::new(GatedProvider),
                ),
                ConfigValue::Null,
            )
            .await
            .unwrap();
        started
            .acquire()
            .await
            .expect("the activation-start gate remains open")
            .forget();

        let reconfigure_consumer = consumer.clone();
        let mut reconfigure = tokio::spawn(async move {
            reconfigure_consumer
                .reconfigure(serde_json::json!({"revision": 2}))
                .await
        });
        started
            .acquire()
            .await
            .expect("the activation-start gate remains open")
            .forget();

        if let Ok(result) =
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut reconfigure).await
        {
            release.add_permits(1);
            panic!("reconfiguration completed before its reconciliation run: {result:?}");
        }

        release.add_permits(1);
        let snapshot = reconfigure.await.unwrap().unwrap();
        assert!(matches!(snapshot.state, FiberState::Active));
        assert!(consumer.dispose().await.is_clean());
        assert!(provider.dispose().await.is_clean());
        assert!(runtime.shutdown().await.is_complete());
    }

    #[tokio::test(start_paused = true)]
    async fn late_disposal_panic_settles_registered_reconciliation_ticket() {
        let runtime = Runtime::default();
        let fiber = runtime
            .root()
            .apply(
                ResolvedFactory::linked(
                    "late-disposal-panic",
                    "1",
                    UpdateMode::Replayable,
                    Arc::new(PanickingDropFactory),
                ),
                ConfigValue::Null,
            )
            .await
            .unwrap();
        runtime.wait_scheduler_idle().await;

        // Register work and request disposal without yielding, so the one
        // scheduler worker observes both intents in its first poll.
        let ticket = runtime
            .request_reconciliation(fiber.id())
            .expect("a registered Fiber accepts reconciliation");
        runtime.request_disposal(&fiber.fiber);

        let report = fiber.dispose().await;
        assert!(report.is_clean());
        let snapshot = tokio::time::timeout(std::time::Duration::from_millis(100), ticket)
            .await
            .expect("terminal disposal left a registered reconciliation ticket pending")
            .unwrap();
        assert!(matches!(snapshot.state, FiberState::Disposed));
    }
}
