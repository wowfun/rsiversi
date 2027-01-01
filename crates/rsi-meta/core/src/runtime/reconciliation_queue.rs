#![allow(clippy::wildcard_imports)] // This is one implementation partition of runtime.

use super::*;

use hashlink::linked_hash_map::Entry;
use tokio::sync::oneshot;

pub(super) type ReconciliationTicket = oneshot::Receiver<()>;

pub(super) enum SchedulerAction {
    None,
    Wake,
    Start { first: Arc<Fiber>, more: bool },
}

pub(super) struct ReconfigurationClaim(pub(super) Arc<Fiber>);

impl Drop for ReconfigurationClaim {
    fn drop(&mut self) {
        self.0.reconfiguring.store(false, Ordering::Release);
    }
}

pub(super) struct Reconfiguration {
    pub(super) claim: ReconfigurationClaim,
    pub(super) reply: oneshot::Sender<Result<FiberSnapshot>>,
}

impl Reconfiguration {
    fn complete(self, result: Result<FiberSnapshot>) {
        drop(self.claim);
        let _ = self.reply.send(result);
    }

    pub(super) fn install(
        self,
        runtime: &Runtime,
        prepared: Result<(DesiredConfig, PreparedAttempt)>,
    ) {
        let (desired, attempt) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                return self.complete(Err(diagnostics::bound_error(
                    error,
                    runtime.inner.limits.payloads.maximum_diagnostic_bytes,
                )));
            }
        };
        let fiber = &self.claim.0;
        let (retired, action) = {
            let mut state = runtime.inner.state.lock().expect("runtime state poisoned");
            let mut data = fiber.data.lock().expect("fiber state poisoned");
            if fiber.disposal_started() {
                let id = fiber.id;
                drop(data);
                drop(state);
                drop((desired, attempt));
                return self.complete(Err(MetaError::FiberDisposed { fiber: id }));
            }
            data.target_revision = desired.revision;
            let previous = data.desired.replace(desired);
            let attempts = data.replace_attempt(&mut state, fiber, attempt);
            fiber.publish_snapshot(&data);
            data.cancel_loading_activation();
            drop(data);
            ((previous, attempts), state.queue_reconfiguration(self))
        };
        drop(retired);
        runtime.start_reconciliation_requests(action);
    }
}

enum Waiter {
    Done(oneshot::Sender<()>),
    Snapshot(Reconfiguration),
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

    fn take(&mut self, active_limit: usize) -> Option<FiberId> {
        if self.active.len() >= active_limit {
            return None;
        }
        let (id, waiters) = self.ready.pop_front()?;
        self.active.insert(id, waiters);
        Some(id)
    }

    fn finish(&mut self, id: FiberId, registered: impl FnOnce() -> bool) -> Waiters {
        let mut waiters = self.active.remove(&id).expect("transition owns a claim");
        if let Some(later) = self.rerun.remove(&id) {
            if registered() {
                self.ready.insert(id, later);
            } else {
                waiters.extend(later);
            }
        }
        waiters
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

struct Completion {
    waiters: Waiters,
    snapshot: Option<FiberSnapshot>,
}

impl Completion {
    // Sending can run arbitrary wakers. Release the registry first.
    fn deliver(mut self) {
        let mut waiters = self.waiters.into_iter();
        while let Some(waiter) = waiters.next() {
            match waiter {
                Waiter::Done(tx) => {
                    let _ = tx.send(());
                }
                Waiter::Snapshot(request) => {
                    let snapshot = if waiters.len() == 0 {
                        self.snapshot.take()
                    } else {
                        self.snapshot.clone()
                    };
                    request.complete(Ok(snapshot.expect("reconfiguration captured its snapshot")));
                }
            }
        }
    }
}

impl RuntimeState {
    fn finish_scheduled_intent(&mut self, fiber: &Fiber) -> Completion {
        let waiters = self
            .reconciliations
            .finish(fiber.id, || self.fibers.contains_key(&fiber.id));
        let snapshot = waiters
            .iter()
            .any(|waiter| matches!(waiter, Waiter::Snapshot(_)))
            .then(|| fiber.snapshot());
        Completion { waiters, snapshot }
    }

    fn queue_reconfiguration(&mut self, request: Reconfiguration) -> SchedulerAction {
        self.reconciliations
            .enqueue(request.claim.0.id)
            .push(Waiter::Snapshot(request));
        self.claim_scheduler()
    }

    pub(super) fn claim_scheduler(&mut self) -> SchedulerAction {
        let queue = &mut self.reconciliations;
        if queue.ready.is_empty() {
            // A rerun can only proceed when its current transition finishes.
            return SchedulerAction::None;
        }
        // With no active claims the caller owns the first claim for a new worker.
        match queue.take(1) {
            Some(id) => SchedulerAction::Start {
                first: Arc::clone(&self.fibers[&id]),
                more: !queue.ready.is_empty(),
            },
            None => SchedulerAction::Wake,
        }
    }
}

tokio::task_local! {
    /// Release the current transition's slot before waiting on plugin work.
    static RECONCILIATION_SLOT: std::cell::Cell<Option<tokio::sync::OwnedSemaphorePermit>>;
}

impl Fiber {
    pub(super) fn disposal_started(&self) -> bool {
        self.disposal.started.load(Ordering::Acquire)
    }

    fn cancel_loading_activation(&self) {
        self.data
            .lock()
            .expect("fiber state poisoned")
            .cancel_loading_activation();
    }
}

impl FiberData {
    fn cancel_loading_activation(&self) {
        if matches!(self.state, FiberState::Loading)
            && let Some(active) = self.active.as_ref()
        {
            active.activation_cancellation.cancel();
        }
    }
}

impl PendingApplyOwnership {
    pub(super) async fn finish(
        deadline: &crate::Deadline,
        registration: impl Future<Output = Result<Self>>,
    ) -> Result<FiberHandle> {
        let mut ownership = deadline
            .timeout(registration)
            .await
            .map_err(|_| MetaError::Timeout("plugin transition"))??;
        Ok(ownership.0.take().expect("only acknowledged once"))
    }
}

impl Drop for PendingApplyOwnership {
    fn drop(&mut self) {
        if let Some(handle) = &self.0 {
            handle.runtime.request_disposal(&handle.fiber);
        }
    }
}

impl Runtime {
    pub(super) fn request_disposal(&self, fiber: &Arc<Fiber>) {
        if !fiber.disposal_started() {
            self.request_disposals(std::slice::from_ref(fiber));
        }
    }

    pub(super) fn request_disposals(&self, fibers: &[Arc<Fiber>]) {
        let action = {
            let mut state = self.inner.state.lock().expect("runtime state poisoned");
            let mut queued = false;
            for fiber in fibers.iter().rev() {
                // Loading installation takes this lock. It either sees disposal
                // or publishes the exact generation token we cancel here.
                if fiber.disposal.try_start() {
                    fiber.cancel_loading_activation();
                    state.reconciliations.enqueue(fiber.id);
                    queued = true;
                }
            }
            if !queued {
                return;
            }
            state.claim_scheduler()
        };
        self.start_reconciliation_requests(action);
    }

    /// Yield only when the operation actually suspends the transition.
    pub(super) async fn yield_reconciliation_slot<F, T>(&self, operation: F) -> T
    where
        F: std::future::Future<Output = T>,
    {
        let mut permit = RECONCILIATION_SLOT
            .try_with(std::cell::Cell::take)
            .ok()
            .flatten();
        if permit.is_none() {
            return operation.await;
        }
        let output = {
            let mut operation =
                std::pin::pin!(std::panic::AssertUnwindSafe(operation).catch_unwind());
            std::future::poll_fn(|cx| {
                let result = operation.as_mut().poll(cx);
                if result.is_pending() {
                    permit = None;
                }
                result
            })
            .await
        };
        // Rollback after a panic must hold the same slot as normal publication.
        let permit = match permit {
            Some(permit) => permit,
            None => self.inner.resources.reconciliations.acquire().await,
        };
        let previous = RECONCILIATION_SLOT.with(|slot| slot.replace(Some(permit)));
        debug_assert!(previous.is_none());
        match output {
            Ok(output) => output,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    pub(super) fn request_appearances_locked<'a>(
        state: &mut RuntimeState,
        services: impl IntoIterator<Item = &'a ServiceSlot>,
        locals: impl IntoIterator<Item = &'a LocalSlot>,
        owner: FiberId,
    ) -> SchedulerAction {
        let affected: BTreeSet<_> = services
            .into_iter()
            .filter_map(|slot| state.dependents.get(slot))
            .chain(
                locals
                    .into_iter()
                    .inspect(|slot| state.notify_local(slot))
                    .filter_map(|slot| state.local_dependents.get(slot)),
            )
            .flatten()
            .copied()
            .filter(|id| *id != owner)
            .collect();
        if affected.is_empty() {
            return SchedulerAction::None;
        }
        for id in affected {
            state.reconciliations.enqueue(id);
        }
        state.claim_scheduler()
    }

    /// A Loading generation cannot publish after losing an exact provider.
    /// Withdraw visibility and cancel those activations under one lock.
    pub(super) fn request_withdrawals_locked<'a>(
        state: &mut RuntimeState,
        services: impl IntoIterator<Item = &'a Arc<ProviderBinding>>,
        locals: &[Arc<LocalBinding>],
        owner: FiberId,
    ) -> (Vec<ReconciliationTicket>, SchedulerAction) {
        let mut removed = false;
        let mut ids = BTreeSet::<FiberId>::new();
        for binding in services {
            let entry = state.providers.entry(Arc::clone(&binding.slot));
            if let Some(visibility) = SupplyEntry::withdraw(entry, binding) {
                removed = true;
                if visibility == SupplyVisibility::Active
                    && let Some(waiting) = state.dependents.get(binding.slot.as_ref())
                {
                    ids.extend(waiting);
                }
            }
        }
        for binding in locals {
            let entry = state.local_providers.entry(binding.slot);
            if let Some(visibility) = SupplyEntry::withdraw(entry, binding) {
                removed = true;
                if visibility == SupplyVisibility::Active {
                    state.notify_local(&binding.slot);
                    if let Some(waiting) = state.local_dependents.get(&binding.slot) {
                        ids.extend(waiting);
                    }
                }
            }
        }
        if removed {
            state.advance_revision();
        }
        ids.remove(&owner);
        if ids.is_empty() {
            return (Vec::new(), SchedulerAction::None);
        }
        let mut tickets = Vec::with_capacity(ids.len());
        for id in ids {
            state.fibers[&id].cancel_loading_activation();
            tickets.push(state.reconciliations.barrier(id));
        }
        (tickets, state.claim_scheduler())
    }

    pub(super) fn start_reconciliation_requests(&self, action: SchedulerAction) {
        let (first, more) = match action {
            SchedulerAction::None => return,
            SchedulerAction::Wake => return self.inner.scheduler_wakeup.notify_one(),
            SchedulerAction::Start { first, more } => (first, more),
        };
        self.inner
            .resources
            .scheduler_running
            .store(true, Ordering::Release);
        let runtime = self.clone();
        self.execution().spawn_detached(async move {
            runtime.run_reconciliation_worker(first, more).await;
        });
    }

    async fn run_reconciliation_worker(&self, first: Arc<Fiber>, mut more: bool) {
        let slots = &self.inner.resources.reconciliations;
        // The sole worker dispatches and polls every transition. No other
        // consumer can take a slot between checking capacity and dispatch.
        let dispatch = |fiber| {
            let permit = slots.try_acquire().expect("worker owns an available slot");
            self.run_scheduled_transition(fiber, permit)
        };
        let mut active = futures_util::stream::FuturesUnordered::new();
        active.push(dispatch(first));
        let mut finished = smallvec::SmallVec::<[Arc<Fiber>; 1]>::new();
        let mut more_replies = Vec::new();
        loop {
            if !more || slots.available() == 0 {
                tokio::select! {
                    biased;
                    () = std::future::poll_fn(|cx| {
                        use std::task::Poll;
                        while let Poll::Ready(Some(fiber)) = active.poll_next_unpin(cx) {
                            finished.push(fiber);
                        }
                        // Only this poll can release a transition slot. New work
                        // arriving after the last refill has its own wakeup.
                        if !finished.is_empty() || (more && slots.available() != 0) {
                            Poll::Ready(())
                        } else {
                            Poll::Pending
                        }
                    }) => {}
                    () = self.inner.scheduler_wakeup.notified() => {}
                }
            }
            let active_limit = active.len() + slots.available();
            let first_reply;
            let idle = {
                let mut state = self.inner.state.lock().expect("runtime state poisoned");
                let mut replies = finished
                    .iter()
                    .map(|fiber| state.finish_scheduled_intent(fiber))
                    .filter(|reply| !reply.waiters.is_empty());
                first_reply = replies.next();
                more_replies.extend(replies);
                while let Some(id) = state.reconciliations.take(active_limit) {
                    active.push(dispatch(Arc::clone(&state.fibers[&id])));
                }
                more = !state.reconciliations.ready.is_empty();
                let idle = active.is_empty();
                if idle {
                    self.inner
                        .resources
                        .scheduler_running
                        .store(false, Ordering::Release);
                }
                idle
            };
            for reply in first_reply.into_iter().chain(more_replies.drain(..)) {
                reply.deliver();
            }
            finished.clear();
            if idle {
                self.inner.scheduler_idle.notify_waiters();
                return;
            }
        }
    }

    async fn run_scheduled_transition(
        &self,
        fiber: Arc<Fiber>,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) -> Arc<Fiber> {
        let transition = contain_panic_result(
            std::panic::AssertUnwindSafe(RECONCILIATION_SLOT.scope(
                std::cell::Cell::new(Some(permit)),
                self.drive_transition(&fiber),
            ))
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
    }

    pub(super) async fn wait_scheduler_idle(&self) {
        loop {
            let notified = self.inner.scheduler_idle.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let idle = {
                let state = self.inner.state.lock().expect("runtime state poisoned");
                state.reconciliations.is_idle()
            };
            if idle {
                return;
            }
            notified.as_mut().await;
        }
    }

    async fn drive_transition(&self, fiber: &Arc<Fiber>) {
        if fiber.disposal_started() {
            self.run_scheduled_disposal(fiber).await;
        } else {
            self.reconcile_fiber(fiber).await;
        }
    }

    pub(super) async fn join_reconciliation_requests(&self, tickets: Vec<ReconciliationTicket>) {
        if tickets.is_empty() {
            return;
        }
        self.yield_reconciliation_slot(async {
            // Every dependency is already queued on the worker. Awaiting
            // their receipts in order does not serialize the transitions.
            for ticket in tickets {
                ticket
                    .await
                    .expect("admitted withdrawal settles before its driver retires");
            }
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
        frontier.finish(completed, || true);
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
        frontier.finish(repeatedly_requested, || true);

        assert_eq!(
            frontier.take(1),
            Some(waiting),
            "a rerun must join the tail instead of starving ready work"
        );
    }

    #[test]
    fn a_duplicate_request_keeps_its_place_in_the_ready_queue() {
        let mut frontier = ReconciliationFrontier::default();
        frontier.enqueue(FiberId(1));
        frontier.enqueue(FiberId(2));
        frontier.enqueue(FiberId(1));
        assert_eq!(frontier.take(1), Some(FiberId(1)));
        frontier.finish(FiberId(1), || panic!("no rerun to admit"));
        assert_eq!(frontier.take(1), Some(FiberId(2)));
        frontier.finish(FiberId(2), || panic!("no rerun to admit"));
        assert!(frontier.is_idle());
    }

    #[test]
    fn terminal_disposal_retires_the_queued_rerun() {
        let removed = FiberId(2);
        let mut frontier = ReconciliationFrontier::default();
        frontier.enqueue(removed);
        assert_eq!(frontier.take(1), Some(removed));
        frontier.enqueue(removed);
        frontier.finish(removed, || false);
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
        assert_eq!(queue.take(1), Some(id));
        let mut second = queue.barrier(id);
        for waiter in queue.finish(id, || true) {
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
        for waiter in queue.finish(id, || false) {
            let Waiter::Done(done) = waiter else {
                unreachable!()
            };
            done.send(()).unwrap();
        }
        second.try_recv().unwrap();
        last.try_recv().unwrap();
        assert!(queue.is_idle());
    }

    fn request_snapshot(
        runtime: &Runtime,
        fiber: &FiberHandle,
    ) -> oneshot::Receiver<Result<FiberSnapshot>> {
        let (answer, reply) = oneshot::channel();
        let action = {
            let mut state = runtime.inner.state.lock().unwrap();
            state.queue_reconfiguration(Reconfiguration {
                claim: ReconfigurationClaim(Arc::clone(&fiber.fiber)),
                reply: answer,
            })
        };
        runtime.start_reconciliation_requests(action);
        reply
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
            .map(|_| request_snapshot(&runtime, &fiber))
            .collect::<Vec<_>>();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            for reply in replies {
                assert_eq!(reply.await.unwrap().unwrap().state, FiberState::Active);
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
        let ticket = request_snapshot(&runtime, &fiber);
        runtime.request_disposal(&fiber.fiber);

        let report = fiber.dispose().await;
        assert!(report.is_clean());
        let snapshot = tokio::time::timeout(std::time::Duration::from_millis(100), ticket)
            .await
            .expect("terminal disposal left a registered reconciliation ticket pending")
            .unwrap()
            .unwrap();
        assert!(matches!(snapshot.state, FiberState::Disposed));
    }
}
