use super::*;
use rsi_agent_session_protocol::{AgentMessageSourceKind, ExecutionOwner};
use rsi_agent_store_protocol::{StoreAgentSubtreeSnapshot, StoreReadyMessage};

pub(super) const fn needs_active_parent(kind: AgentMessageSourceKind) -> bool {
    !matches!(
        kind,
        AgentMessageSourceKind::Human
            | AgentMessageSourceKind::Application
            | AgentMessageSourceKind::Continuation
    )
}

pub(super) fn eligible(tree: &StoreAgentSubtreeSnapshot, message: &StoreReadyMessage) -> bool {
    let target = if message.session_id == tree.session.session_id {
        &tree.session
    } else {
        let Some(child) = tree.descendant(&message.session_id) else {
            return false;
        };
        if matches!(child.execution_owner, ExecutionOwner::TurnActivation { .. })
            && needs_active_parent(message.source_kind)
            && !tree
                .status(&child.parent_session_id)
                .is_some_and(|parent| parent.has_active_activation)
        {
            return false;
        }
        &child.status
    };
    !target.has_open_turn && !target.has_active_activation
}

pub(super) enum RootProgress {
    Skipped,
    Activated { exhausted: bool },
}

#[derive(Default)]
pub(super) struct ReadySchedulerState {
    cursor: Option<SessionId>,
    pub(super) health: rsi_agent_turn_protocol::ReadySchedulerHealth,
    error: Option<TurnError>,
    page: VecDeque<SessionId>,
    fetching: bool,
    retry_after: Option<Instant>,
    exhausted_until: Option<Instant>,
    rescan_requested: bool,
    preparing: BTreeSet<SessionId>,
}

impl ReadySchedulerState {
    fn record_failure(&mut self, error: &TurnError) {
        self.health.failures = self.health.failures.saturating_add(1);
        self.health.last_error = Some(bounded_diagnostic(&error.to_string()));
    }
}

enum ReadySlot {
    Page(Option<SessionId>),
    Root(SessionId),
}

struct ReadyReservation {
    kernel: AgentKernel,
    slot: Option<ReadySlot>,
}

impl ReadyReservation {
    async fn run(mut self, cancellation: CancellationToken) {
        if cancellation.is_cancelled() {
            return;
        }
        match self.slot.as_ref().expect("new reservation owns its slot") {
            ReadySlot::Root(root) => {
                let result = self.kernel.activate_ready_root(root, &cancellation).await;
                self.release(|scheduler| match result {
                    Ok(RootProgress::Activated { exhausted }) => {
                        if !exhausted {
                            scheduler.exhausted_until = None;
                        }
                        true
                    }
                    Ok(RootProgress::Skipped) => {
                        scheduler.exhausted_until = None;
                        scheduler.rescan_requested |= cancellation.is_cancelled();
                        false
                    }
                    Err(error) => {
                        scheduler.exhausted_until = None;
                        scheduler.record_failure(&error);
                        if matches!(error, TurnError::Invariant(_)) {
                            scheduler.error = Some(error);
                            true
                        } else {
                            false
                        }
                    }
                });
            }
            ReadySlot::Page(cursor) => {
                // The scheduler owns admitted Store I/O even if its first waiter leaves.
                let result = self
                    .kernel
                    .inner
                    .store
                    .list_ready_roots(cursor.as_ref(), MAXIMUM_ACTIVE_SESSIONS)
                    .await
                    .and_then(|page| {
                        page.validate(cursor.as_ref(), MAXIMUM_ACTIVE_SESSIONS)?;
                        Ok(page)
                    });
                self.release(|scheduler| match result {
                    Ok(page) => {
                        scheduler.retry_after = None;
                        scheduler.cursor = if page.has_more {
                            scheduler.exhausted_until = None;
                            page.sessions.last().cloned()
                        } else {
                            None
                        };
                        scheduler.page = page.sessions.into();
                        false
                    }
                    Err(error) => {
                        scheduler.exhausted_until = None;
                        scheduler.retry_after =
                            Some(Instant::now() + READY_SCHEDULER_FALLBACK_INTERVAL);
                        let transient = matches!(error, StoreError::Io(_));
                        let error = turn_store_error(error);
                        scheduler.record_failure(&error);
                        if transient {
                            false
                        } else {
                            scheduler.error = Some(error);
                            true
                        }
                    }
                });
            }
        }
    }

    fn release(&mut self, publish: impl FnOnce(&mut ReadySchedulerState) -> bool) {
        let Some(slot) = self.slot.take() else {
            return;
        };
        let inner = &self.kernel.inner;
        let mut scheduler = inner
            .ready_activation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match slot {
            ReadySlot::Root(root) => {
                scheduler.preparing.remove(&root);
            }
            ReadySlot::Page(_) => scheduler.fetching = false,
        }
        let wake = publish(&mut scheduler)
            || !scheduler.page.is_empty()
            || scheduler.rescan_requested
            || (scheduler.cursor.is_some()
                && scheduler
                    .retry_after
                    .is_none_or(|deadline| Instant::now() >= deadline));
        drop(scheduler);
        if wake {
            inner.claim_changed.notify_waiters();
        }
    }
}

impl Drop for ReadyReservation {
    fn drop(&mut self) {
        self.release(|scheduler| {
            scheduler.rescan_requested = true;
            true
        });
    }
}

impl AgentKernel {
    pub(super) fn request_ready_scan(&self) {
        let mut scheduler = self
            .inner
            .ready_activation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        scheduler.rescan_requested = true;
        drop(scheduler);
        self.inner.claim_changed.notify_waiters();
    }

    pub(super) fn record_ready_failure(&self, error: &TurnError) {
        self.inner
            .ready_activation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record_failure(error);
    }

    /// Caller holds the accepting Kernel state through task registration.
    pub(super) fn activate_one_ready_message(
        &self,
        cancellation: &CancellationToken,
    ) -> TurnResult<()> {
        if cancellation.is_cancelled() {
            return Ok(());
        }
        let mut scheduler = self
            .inner
            .ready_activation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(error) = scheduler.error.take() {
            return Err(error);
        }
        while rsi_counters::observe!(Budgets, scheduler.preparing.len() < 4) {
            let Some(root) = scheduler.page.pop_front() else {
                break;
            };
            if scheduler.preparing.insert(root.clone()) {
                self.spawn_ready(ReadySlot::Root(root), cancellation);
            }
        }
        if scheduler.page.is_empty()
            && !scheduler.fetching
            && scheduler
                .retry_after
                .is_none_or(|deadline| Instant::now() >= deadline)
            && (scheduler.rescan_requested
                || scheduler.cursor.is_some()
                || (scheduler.preparing.is_empty()
                    && scheduler
                        .exhausted_until
                        .is_none_or(|deadline| Instant::now() >= deadline)))
        {
            scheduler.rescan_requested = false;
            scheduler.fetching = true;
            // Use the waiter's fallback interval, starting before Store I/O.
            // Partial pages, skipped roots and remaining messages revoke it.
            scheduler.exhausted_until = (scheduler.cursor.is_none()
                && scheduler.preparing.is_empty())
            .then(|| Instant::now() + READY_SCHEDULER_FALLBACK_INTERVAL);
            self.spawn_ready(ReadySlot::Page(scheduler.cursor.clone()), cancellation);
        }
        Ok(())
    }

    fn spawn_ready(&self, slot: ReadySlot, cancellation: &CancellationToken) {
        let reservation = ReadyReservation {
            kernel: self.clone(),
            slot: Some(slot),
        };
        self.inner
            .tasks
            .spawn(reservation.run(cancellation.clone()));
    }

    pub(super) fn reserve_tree_lane(&self, root: &SessionId) -> Option<Arc<TreeClaimLane>> {
        let mut state = lock_state(&self.inner);
        let pool = tree_pool(&mut state, root);
        rsi_counters::observe!(Budgets);
        let permit = Arc::clone(&pool).try_acquire_owned().ok()?;
        Some(Arc::new(TreeClaimLane {
            pool,
            permit: Mutex::new(Some(permit)),
        }))
    }
}

impl AgentKernel {
    pub(super) fn register_executor_internal(
        &self,
        executor_id: String,
        configured_lanes: Option<usize>,
    ) -> TurnResult<ExecutorLease> {
        validate_identifier("executor", &executor_id)
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
        let registration_id = {
            let mut state = lock_state(&self.inner);
            if state.executors.contains_key(&executor_id) {
                return Err(TurnError::Invalid(
                    "executor identity is already registered".into(),
                ));
            }
            state.next_executor_registration = state
                .next_executor_registration
                .checked_add(1)
                .ok_or_else(|| TurnError::Invariant("executor identity exhausted".into()))?;
            let registration_id = state.next_executor_registration;
            state.executors.insert(executor_id.clone(), registration_id);
            if let Some(lanes) = configured_lanes {
                state.executor_lanes.insert(executor_id.clone(), lanes);
            }
            registration_id
        };
        self.inner.claim_changed.notify_waiters();
        let inner = Arc::downgrade(&self.inner);
        Ok(ExecutorLease::new(move || {
            deregister_executor(&inner, &executor_id, registration_id);
        }))
    }
}

const DEFAULT_SCHEDULER_ACTIVE_TURNS: usize = 4;

fn effective_tree_limit(state: &KernelState) -> usize {
    let total_lanes = if state.executor_lanes.is_empty() {
        DEFAULT_SCHEDULER_ACTIVE_TURNS
    } else {
        state
            .executor_lanes
            .values()
            .copied()
            .fold(0usize, usize::saturating_add)
    };
    total_lanes
        .saturating_sub(1)
        .clamp(1, MAXIMUM_RUNNING_AGENT_TREE_NODES)
}

pub(super) fn tree_pool(state: &mut KernelState, root: &SessionId) -> Arc<Semaphore> {
    let limit = effective_tree_limit(state);
    state
        .tree_lanes
        .retain(|_, (_, pool)| pool.strong_count() != 0);
    state
        .tree_lanes
        .get(root)
        .filter(|(cached_limit, _)| *cached_limit == limit)
        .and_then(|(_, pool)| Weak::upgrade(pool))
        .unwrap_or_else(|| {
            let pool = Arc::new(Semaphore::new(limit));
            state
                .tree_lanes
                .insert(root.clone(), (limit, Arc::downgrade(&pool)));
            pool
        })
}
