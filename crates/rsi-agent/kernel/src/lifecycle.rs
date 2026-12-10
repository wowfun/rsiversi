use super::*;

pub(super) fn initial_controls(
    prepared: &PreparedFreshSession,
) -> TurnResult<Vec<AgentControlRecord>> {
    let header = prepared.header();
    let staged = prepared.command_inputs();
    let held = &staged[..staged.len() - usize::from(prepared.first_command_task().is_some())];
    let mut controls = Vec::new();
    let commit = prepared
        .initial_commit()
        .map_err(|error| TurnError::Invalid(error.to_string()))?;
    controls.push(
        AgentControlRecord::new(
            1,
            header.created_at_ms(),
            AgentControlRecordBody::DomainStateCommitted { commit },
        )
        .map_err(|error| TurnError::Invalid(error.to_string()))?,
    );
    for input in held {
        let input = input.publication(true);
        controls.push(
            AgentControlRecord::new(
                controls.len() as u64 + 1,
                header.created_at_ms(),
                AgentControlRecordBody::MessageAccepted {
                    message: input.message,
                    delivery: input.delivery,
                    bound_turn_id: None,
                    root_session_id: agent_root_and_path(header).0,
                    target: MessageTarget::NextStep,
                    wake_required: false,
                },
            )
            .map_err(|error| TurnError::Invalid(error.to_string()))?,
        );
    }
    Ok(controls)
}

enum ResumeState {
    Resident(PreparedResumeSession),
    Loading(Arc<SessionLoad>),
    Cold,
}

impl AgentKernel {
    pub(super) async fn validate_fresh_baseline(
        &self,
        prepared: &PreparedFreshSession,
    ) -> TurnResult<()> {
        let page =
            observation::read_controls_bounded(&self.inner, prepared.header().session_id(), 0, 1)
                .await
                .map_err(turn_store_error)?;
        let stored = page.records.first().and_then(|record| match record.body() {
            AgentControlRecordBody::DomainStateCommitted { commit }
                if commit.source().is_initial() =>
            {
                Some(commit.request_sha256())
            }
            _ => None,
        });
        let expected = prepared
            .initial_commit()
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
        if stored != Some(expected.request_sha256()) {
            return Err(TurnError::Invalid(
                "fresh submission baseline disagrees with the durable session".into(),
            ));
        }
        Ok(())
    }

    /// Recovers every durable session and repairs unfinished tails before return.
    pub async fn recover(
        store: Arc<dyn SessionStore>,
        composition: Arc<dyn AgentComposition>,
    ) -> Result<Self> {
        Self::recover_with_clock(store, composition, Arc::new(SystemClock)).await
    }

    /// Recovers with a deterministic timestamp source.
    pub async fn recover_with_clock(
        store: Arc<dyn SessionStore>,
        composition: Arc<dyn AgentComposition>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self> {
        Self::recover_with_clock_and_limits(store, composition, clock, KernelLimits::default())
            .await
    }

    /// Recovers with a deterministic clock and explicit process-wide limits.
    pub async fn recover_with_clock_and_limits(
        store: Arc<dyn SessionStore>,
        composition: Arc<dyn AgentComposition>,
        clock: Arc<dyn Clock>,
        limits: KernelLimits,
    ) -> Result<Self> {
        Self::recover_with_validated_limits(
            store,
            composition,
            clock,
            ValidatedKernelLimits::new(limits)?,
            None,
            None,
        )
        .await
    }

    /// Recovers with an explicit cold plugin tool-receipt reader, even when all plugins are disabled.
    pub async fn recover_with_plugin_tool_receipts(
        store: Arc<dyn SessionStore>,
        composition: Arc<dyn AgentComposition>,
        clock: Arc<dyn Clock>,
        limits: KernelLimits,
        plugin_receipts: Option<&dyn PluginToolReceiptReader>,
    ) -> Result<Self> {
        Self::recover_with_validated_limits(
            store,
            composition,
            clock,
            ValidatedKernelLimits::new(limits)?,
            None,
            plugin_receipts,
        )
        .await
    }

    pub(super) async fn recover_with_validated_limits(
        store: Arc<dyn SessionStore>,
        composition: Arc<dyn AgentComposition>,
        clock: Arc<dyn Clock>,
        limits: ValidatedKernelLimits,
        event_context: Option<rsi_meta::Context>,
        plugin_receipts: Option<&dyn PluginToolReceiptReader>,
    ) -> Result<Self> {
        let limits = limits.0;
        let mut after = None;
        loop {
            let page = store
                .list_open_sessions(after.as_ref(), MAXIMUM_SESSIONS_PER_READ)
                .await?;
            let has_more = page.has_more;
            let next_after = page.sessions.last().cloned();
            for session_id in page.sessions {
                repair_unfinished_session(&store, clock.as_ref(), &session_id, plugin_receipts)
                    .await?;
            }
            if !has_more {
                break;
            }
            after = Some(next_after.ok_or_else(|| {
                KernelError::Invariant("session enumeration made no progress".into())
            })?);
        }
        let mut program_generation = [0u8; 32];
        getrandom::fill(&mut program_generation).map_err(|error| {
            KernelError::Invariant(format!("program generation entropy unavailable: {error}"))
        })?;
        let kernel = Self {
            inner: Arc::new(KernelInner {
                event_context,
                model_live: model_live::Models::default(),
                program_bytes: rsi_api_protocol::ByteBudget::default(),
                execution_messages: execution_admission::Messages::default(),
                tasks: TaskTracker::new(),
                store,
                evidence_cache: Mutex::default(),
                composition,
                resume_issuer: ResumeAdmissionIssuer::new(),
                claim_issuer: TurnClaimIssuer::new(),
                clock,
                state: Mutex::new(KernelState {
                    accepting: true,
                    controlled_work: controlled_work::Registry::default(),
                    sessions: BTreeMap::new(),
                    loading_sessions: BTreeMap::new(),
                    fresh_reservations: BTreeSet::new(),
                    executors: BTreeMap::new(),
                    executor_lanes: BTreeMap::new(),
                    next_executor_registration: 0,
                    finalizers: finalization::Registry::default(),
                    tree_lanes: BTreeMap::new(),
                    next_claim: 0,
                    claim_queue: VecDeque::new(),
                    queued: BTreeSet::new(),
                }),
                submission_admission: SubmissionAdmission::new(),
                commands: commands::CommandRequests::default(),
                continuation_issuer: rsi_agent_turn_protocol::ContinuationIssuer::default(),
                continuations: Mutex::new(BTreeMap::new()),
                programs: Mutex::new(BTreeMap::new()),
                program_generation: format!("{:x}", Sha256::digest(program_generation)),
                projection_admission: Arc::new(Semaphore::new(projection::MAXIMUM_CAPTURES)),
                projection_flights: Arc::default(),
                ready_activation: Mutex::new(ready::ReadySchedulerState::default()),
                claim_changed: Notify::new(),
                session_changes: SessionWatchHub::default(),
                flush_requested: Notify::new(),
                settlement_requested: Notify::new(),
                settlement_health: Mutex::new(SettlementHealth::default()),
                activity_observer_failures: AtomicU64::new(0),
                activity_observer_drop_panics: AtomicU64::new(0),
                stop_settlement: CancellationToken::new(),
                stop_worker: CancellationToken::new(),
                limits,
                process_pending_bytes: AtomicUsize::new(0),
                process_pending_changed: Notify::new(),
                observers: observer_resources::ObserverResources::default(),
                observation_retention: ObservationRetention::new(
                    limits.maximum_retained_observation_bytes,
                )
                .expect("validated Kernel retention limits"),
                store_read_admission: Arc::new(Semaphore::new(limits.maximum_store_read_bytes)),
            }),
        };
        kernel
            .discard_old_program_notices()
            .await
            .map_err(kernel_turn_error)?;
        kernel.reconcile_waiting_activations().await?;
        kernel
            .recover_program_runs()
            .await
            .map_err(kernel_turn_error)?;
        Ok(kernel)
    }

    /// Starts independent write-behind and bounded settlement workers.
    pub fn start_workers(&self) -> KernelWorkers {
        let flush_kernel = self.clone();
        let settlement_kernel = self.clone();
        let first_tick = Instant::now() + WRITE_BEHIND_INTERVAL;
        KernelWorkers {
            flush: tokio::spawn(async move { flush_kernel.flush_loop(first_tick).await }),
            settlement: tokio::spawn(async move { settlement_kernel.settlement_loop().await }),
        }
    }

    /// Closes producers, drains admitted work and pending Facts, and joins workers.
    /// A timeout leaves the owned drain running until resources can be released.
    pub async fn shutdown(&self, workers: KernelWorkers) -> Result<()> {
        {
            lock_state(&self.inner).accepting = false;
        }
        for lease in self
            .inner
            .continuations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter_map(rsi_agent_turn_protocol::WeakContinuationLease::upgrade)
        {
            lease.revoke();
        }
        for run in self
            .inner
            .programs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter_map(Weak::upgrade)
        {
            rsi_agent_turn_protocol::ProgramRun::cancellation(run.as_ref()).cancel();
        }
        self.inner.submission_admission.close();
        self.inner.stop_settlement.cancel();
        self.inner.claim_changed.notify_waiters();
        self.inner.flush_requested.notify_waiters();
        let kernel = self.clone();
        let drain = tokio::spawn(async move {
            let settlement_result = workers.settlement.await;
            kernel.inner.tasks.close();
            kernel.inner.tasks.wait().await;
            let flush_result = kernel.flush_every_session().await;
            kernel.inner.stop_worker.cancel();
            kernel.inner.flush_requested.notify_waiters();
            let flush_worker_result = workers.flush.await;
            kernel.quiesce();
            settlement_result.map_err(|error| {
                KernelError::Shutdown(format!("settlement worker failed: {error}"))
            })?;
            flush_worker_result
                .map_err(|error| KernelError::Shutdown(format!("flush worker failed: {error}")))?;
            flush_result
        });
        match tokio::time::timeout(SHUTDOWN_FLUSH_TIMEOUT, drain).await {
            Ok(result) => result
                .map_err(|error| KernelError::Shutdown(format!("shutdown task failed: {error}")))?,
            Err(_) => Err(KernelError::Shutdown(
                "shutdown drain timed out; admitted work continues with its resources retained"
                    .into(),
            )),
        }
    }

    pub(super) fn quiesce(&self) {
        let (sessions, loads, finalizers) = {
            let mut state = lock_state(&self.inner);
            let sessions = std::mem::take(&mut state.sessions);
            let loads = std::mem::take(&mut state.loading_sessions)
                .into_values()
                .collect::<Vec<_>>();
            let finalizers = std::mem::take(&mut state.finalizers);
            state.fresh_reservations.clear();
            state.executors.clear();
            state.executor_lanes.clear();
            state.claim_queue.clear();
            state.queued.clear();
            (sessions, loads, finalizers)
        };
        self.inner.execution_messages.clear();
        self.inner.process_pending_bytes.store(0, Ordering::Release);
        self.inner.process_pending_changed.notify_waiters();
        for session in sessions.values() {
            for turn in session.turns.values() {
                turn.cancellation.cancel();
            }
        }
        for load in loads {
            load.complete(Err(TurnError::ShuttingDown));
        }
        self.inner.claim_changed.notify_waiters();
        drop(sessions);
        drop(finalizers);
    }

    pub(super) async fn flush_loop(self, mut next_tick: Instant) {
        let mut running = futures_util::stream::FuturesUnordered::new();
        let mut stopping = false;
        let mut scan = true;
        loop {
            if scan {
                let batches = {
                    let mut state = lock_state(&self.inner);
                    state
                        .sessions
                        .iter_mut()
                        .filter_map(|(id, session)| Self::prepare_flush_batch(id, session))
                        .collect::<Vec<_>>()
                };
                for batch in batches {
                    running.push(self.flush_prepared(batch));
                }
                scan = false;
            }
            // One in-flight suffix per resident Session; the existing resident and
            // pending-byte limits bound this set even when cold sessions wait.
            debug_assert!(running.len() <= MAXIMUM_ACTIVE_SESSIONS);
            if stopping && running.is_empty() {
                let pending = lock_state(&self.inner).sessions.values().any(|session| {
                    !session.pending.is_empty() && session.permanent_flush_error.is_none()
                });
                if !pending {
                    break;
                }
            }
            tokio::select! {
                // Fair selection also lets new dirty Sessions and shutdown progress
                // while a hot Session repeatedly completes immediately.
                Some(id) = running.next(), if !running.is_empty() => {
                    let batch = lock_state(&self.inner).sessions.get_mut(&id)
                        .and_then(|session| Self::prepare_flush_batch(&id, session));
                    if let Some(batch) = batch { running.push(self.flush_prepared(batch)); }
                },
                () = self.inner.stop_worker.cancelled(), if !stopping => { stopping = true; scan = true; },
                () = tokio::time::sleep_until(next_tick) => {
                    next_tick = rebase_write_behind_tick(next_tick, Instant::now());
                    scan = true;
                },
                () = self.inner.flush_requested.notified() => { scan = true; },
            }
        }
    }

    async fn flush_prepared(&self, prepared: PreparedFlushBatch) -> SessionId {
        let session_id = prepared.session_id.clone();
        let (batch, baseline) = prepared.into_store_batch();
        let created_root = batch.header.as_ref().map(|header| {
            header
                .fork_origin()
                .map_or(header.session_id(), |origin| &origin.root_session_id)
                .clone()
        });
        let result =
            if !baseline.is_empty() || batch.facts.iter().any(|fact| is_terminal_fact(fact)) {
                self.flush_control_batch(batch, baseline).await
            } else {
                self.inner.store.append(batch).await
            };
        if result.is_ok() {
            self.inner.session_changes.committed(&session_id);
        }
        // Creation may have committed before its acknowledgement was lost.
        if let Some(root) = created_root {
            self.inner.session_changes.created_in_tree(&root);
        }
        self.complete_flush(&session_id, result);
        session_id
    }

    async fn flush_control_batch(
        &self,
        batch: AppendBatch,
        baseline: Vec<AgentControlRecord>,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::AppendCommit> {
        // Control writers hold submission admission and fence queued terminals before sampling
        // their control cursor. The flusher must not acquire that admission while they wait.
        let control_seq = if batch.header.is_some() {
            0
        } else {
            self.inner
                .store
                .read_watermarks(&batch.session_id)
                .await?
                .durable_control_seq
        };
        let committed = self
            .inner
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: batch.session_id.clone(),
                    expected_fact_seq: batch.expected_seq,
                    expected_control_seq: control_seq,
                    header: batch.header,
                    facts: batch.facts,
                    controls: baseline,
                }],
                required_active_activations: Vec::new(),
                quiescent_descendants_of: None,
            })
            .await?;
        let watermark = committed
            .sessions
            .first()
            .filter(|watermark| watermark.session_id == batch.session_id)
            .ok_or_else(|| {
                StoreError::Corrupt("terminal commit returned no exact Session watermark".into())
            })?;
        Ok(rsi_agent_store_protocol::AppendCommit {
            durable_seq: watermark.durable_fact_seq,
        })
    }

    /// Drains a resident Fact suffix while its submission admission prevents growth.
    pub(super) async fn flush_resident_admitted(&self, id: &SessionId) -> TurnResult<()> {
        let wait = {
            let state = lock_state(&self.inner);
            if let Some(session) = state.sessions.get(id) {
                if let Some(error) = &session.permanent_flush_error {
                    return Err(TurnError::Flush(error.clone()));
                }
                Some(DurabilityWait::new(
                    session,
                    session.live_seq().map_err(turn_kernel_error)?,
                ))
            } else {
                None
            }
        };
        if let Some(wait) = wait {
            self.wait_for_durable(wait)
                .await
                .map_err(turn_kernel_error)?;
        }
        Ok(())
    }

    /// Caller holds this Session's submission admission through its ensuing control commit.
    pub(super) async fn fence_pending_terminal(&self, session_id: &SessionId) -> TurnResult<()> {
        let wait = {
            let state = lock_state(&self.inner);
            state.sessions.get(session_id).and_then(|session| {
                session
                    .pending
                    .iter()
                    .rev()
                    .find(|fact| is_terminal_fact(fact))
                    .map(|terminal| DurabilityWait::new(session, terminal.seq()))
            })
        };
        if let Some(wait) = wait {
            self.wait_for_durable(wait)
                .await
                .map_err(turn_kernel_error)?;
        }
        Ok(())
    }

    fn prepare_flush_batch(
        session_id: &SessionId,
        session: &mut SessionRuntime,
    ) -> Option<PreparedFlushBatch> {
        if session.flush_inflight
            || session.pending.is_empty()
            || session.permanent_flush_error.is_some()
            || session
                .retry_not_before
                .is_some_and(|deadline| deadline > Instant::now())
        {
            return None;
        }
        let mut facts = Vec::new();
        let baseline = if session.header_pending {
            session.pending_initial_controls.clone()
        } else {
            vec![]
        };
        let mut bytes = baseline
            .iter()
            .map(AgentControlRecord::encoded_len)
            .sum::<usize>();
        for fact in &session.pending {
            if facts.len() == MAXIMUM_STORE_BATCH_FACTS {
                break;
            }
            let encoded = fact.encoded_len();
            let marker_bytes = if is_terminal_fact(fact) {
                notifications::terminal_boundary_record(u64::MAX, fact)
                    .expect("bounded typed terminal identity fits its control envelope")
                    .encoded_len()
            } else {
                0
            };
            if !facts.is_empty()
                && bytes.saturating_add(encoded).saturating_add(marker_bytes)
                    > MAXIMUM_STORE_BATCH_BYTES
            {
                break;
            }
            bytes = bytes.saturating_add(encoded);
            facts.push(Arc::clone(fact));
            if is_terminal_fact(fact) {
                break;
            }
        }
        session.flush_inflight = true;
        Some(PreparedFlushBatch {
            session_id: session_id.clone(),
            expected_seq: session.durable_seq,
            header: session
                .header_pending
                .then(|| session.header.as_ref().clone()),
            facts,
            baseline,
        })
    }

    pub(super) fn complete_flush(
        &self,
        session_id: &SessionId,
        result: std::result::Result<rsi_agent_store_protocol::AppendCommit, StoreError>,
    ) {
        let mut enqueue_after_commit = false;
        let mut claim_available = false;
        let mut pruned_turns = Vec::new();
        let mut evict_session = false;
        let mut released_process_capacity = false;
        let mut latched_permanent_failure = false;
        {
            let mut state = lock_state(&self.inner);
            let Some(session) = state.sessions.get_mut(session_id) else {
                return;
            };
            session.flush_inflight = false;
            match result {
                Ok(commit) => {
                    pruned_turns =
                        apply_committed_flush(session, commit, &self.inner.process_pending_bytes);
                    released_process_capacity = true;
                    enqueue_after_commit = true;
                    evict_session = session.admission_reservations == 0
                        && session.turns.is_empty()
                        && session.pending.is_empty();
                }
                Err(StoreError::ValidationBusy | StoreError::ReadCapacity) => {
                    // Shared admission and read-lock contention do not establish a
                    // permanent fault in this Session. Caller durability waits remain bounded.
                    session.retry_not_before = Some(Instant::now() + MINIMUM_RETRY_BACKOFF);
                }
                Err(StoreError::Io(_)) => {
                    session.retry_failures = session.retry_failures.saturating_add(1);
                    if session.retry_failures >= MAXIMUM_CONSECUTIVE_FLUSH_FAILURES {
                        session.permanent_flush_error = Some(format!(
                            "Store append failed {MAXIMUM_CONSECUTIVE_FLUSH_FAILURES} consecutive times"
                        ));
                        latched_permanent_failure = true;
                        let _previous = session.flush_status.send_replace(FlushStatus {
                            durable_seq: session.durable_seq,
                            permanent_error: session.permanent_flush_error.clone(),
                        });
                    } else {
                        let shift = session.retry_failures.saturating_sub(1).min(6);
                        let multiplier = 1_u32 << shift;
                        let backoff = MINIMUM_RETRY_BACKOFF
                            .checked_mul(multiplier)
                            .unwrap_or(MAXIMUM_RETRY_BACKOFF)
                            .min(MAXIMUM_RETRY_BACKOFF);
                        session.retry_not_before = Some(Instant::now() + backoff);
                    }
                }
                Err(error) => {
                    session.permanent_flush_error = Some(error.to_string());
                    latched_permanent_failure = true;
                    let _previous = session.flush_status.send_replace(FlushStatus {
                        durable_seq: session.durable_seq,
                        permanent_error: session.permanent_flush_error.clone(),
                    });
                }
            }
            if enqueue_after_commit {
                let next = session.oldest_claimable().cloned();
                let _ = session;
                if let Some(turn_id) = next {
                    enqueue(&mut state, session_id.clone(), turn_id);
                    claim_available = true;
                }
            }
            for turn_id in &pruned_turns {
                state.queued.remove(&(session_id.clone(), turn_id.clone()));
            }
            if !pruned_turns.is_empty() {
                state.claim_queue.retain(|(queued_session, queued_turn)| {
                    queued_session != session_id || !pruned_turns.contains(queued_turn)
                });
            }
            if evict_session {
                state.sessions.remove(session_id);
            }
        }
        if !pruned_turns.is_empty() {
            self.inner.settlement_requested.notify_one();
        }
        if claim_available {
            self.inner.claim_changed.notify_waiters();
        }
        if released_process_capacity || latched_permanent_failure {
            self.inner.process_pending_changed.notify_waiters();
        }
    }

    pub(super) async fn flush_every_session(&self) -> Result<()> {
        let targets = {
            let state = lock_state(&self.inner);
            state
                .sessions
                .iter()
                .map(|(session_id, session)| {
                    session.live_seq().map(|seq| {
                        (
                            session_id.clone(),
                            session.flush_status.subscribe(),
                            seq,
                            session.permanent_flush_error.clone(),
                        )
                    })
                })
                .collect::<Result<Vec<_>>>()?
        };
        self.inner.flush_requested.notify_one();
        let mut failures = Vec::new();
        for (session_id, status, through_seq, permanent_error) in targets {
            if let Some(error) = permanent_error {
                failures.push(format!("{}: {error}", session_id.as_str()));
                continue;
            }
            if let Err(error) = self.wait_on_flush_status(status, through_seq).await {
                failures.push(format!("{}: {error}", session_id.as_str()));
            }
        }
        if !failures.is_empty() {
            let count = failures.len();
            let first = failures.remove(0);
            return Err(KernelError::Shutdown(format!(
                "{count} session flush(es) failed; first failure: {first}"
            )));
        }
        Ok(())
    }

    pub(super) async fn wait_for_durable(&self, wait: DurabilityWait) -> Result<u64> {
        self.inner.flush_requested.notify_one();
        wait.wait(&self.inner.stop_worker).await
    }

    pub(super) async fn wait_on_flush_status(
        &self,
        status: watch::Receiver<FlushStatus>,
        through_seq: u64,
    ) -> Result<u64> {
        DurabilityWait {
            status,
            through_seq,
        }
        .wait(&self.inner.stop_worker)
        .await
    }

    /// Retries one atomic Agent commit after draining only resident, Fact-less
    /// append targets whose write-behind suffix advanced the Store CAS.
    ///
    /// Callers hold submission admission for every appended Session, so the
    /// resident live tail cannot grow while the retry drains and refreshes it.
    pub(super) async fn commit_agent_with_flush_conflict_retry(
        &self,
        mut commit: AtomicAgentCommit,
    ) -> TurnResult<std::result::Result<AtomicAgentCommitResult, StoreError>> {
        let first = self.inner.commit_agent(commit.clone()).await;
        let Err(conflict @ StoreError::Conflict { .. }) = first else {
            return Ok(first);
        };

        let mut refreshed = false;
        for append in &mut commit.sessions {
            if !append.facts.is_empty() || append.header.is_some() {
                continue;
            }
            let wait = {
                let state = lock_state(&self.inner);
                let Some(session) = state.sessions.get(&append.session_id) else {
                    continue;
                };
                let through_seq = session.live_seq().map_err(turn_kernel_error)?;
                if through_seq <= append.expected_fact_seq {
                    continue;
                }
                DurabilityWait::new(session, through_seq)
            };
            append.expected_fact_seq = self
                .wait_for_durable(wait)
                .await
                .map_err(turn_kernel_error)?;
            refreshed = true;
        }
        if !refreshed {
            return Ok(Err(conflict));
        }
        Ok(self.inner.commit_agent(commit).await)
    }

    pub(super) async fn read_ready_roots(
        &self,
        after: Option<&SessionId>,
    ) -> TurnResult<Option<rsi_agent_store_protocol::StoreReadyRootPage>> {
        match self
            .inner
            .store
            .list_ready_roots(after, MAXIMUM_ACTIVE_SESSIONS)
            .await
        {
            Ok(page) => {
                page.validate().map_err(turn_store_error)?;
                Ok(Some(page))
            }
            Err(error @ StoreError::Io(_)) => {
                self.record_ready_failure(&turn_store_error(error));
                Ok(None)
            }
            Err(error) => Err(turn_store_error(error)),
        }
    }

    #[allow(clippy::too_many_lines)] // One root's eligibility scan and atomic claim form one scheduler decision.
    pub(super) async fn activate_ready_root(
        &self,
        root_session_id: &SessionId,
        cancellation: &CancellationToken,
    ) -> TurnResult<bool> {
        if cancellation.is_cancelled() {
            return Ok(false);
        }
        let snapshot = self
            .inner
            .store
            .read_agent_subtree_snapshot(root_session_id)
            .await
            .map_err(turn_store_error)?;
        snapshot.validate().map_err(turn_store_error)?;
        let mut claimable_sessions = BTreeMap::new();
        for status in std::iter::once(snapshot.session)
            .chain(snapshot.descendants.into_iter().map(|child| child.status))
        {
            claimable_sessions.insert(
                status.session_id,
                !status.has_open_turn && !status.has_active_activation,
            );
        }
        let mut after = None;
        loop {
            if cancellation.is_cancelled() {
                return Ok(false);
            }
            let ready = self
                .inner
                .store
                .list_ready_messages(root_session_id, after.as_ref(), MAXIMUM_SESSIONS_PER_READ)
                .await
                .map_err(turn_store_error)?;
            ready.validate(after.as_ref()).map_err(turn_store_error)?;
            for message in &ready.messages {
                if cancellation.is_cancelled() {
                    return Ok(false);
                }
                if message.target != MessageTarget::NextTurn {
                    return Err(TurnError::Invariant(
                        "ready index contains a waking next-Step message".into(),
                    ));
                }
                if message.source_kind
                    == rsi_agent_session_protocol::AgentMessageSourceKind::Continuation
                    && self
                        .discard_stale_continuation(&message.session_id, &message.message_id)
                        .await?
                {
                    continue;
                }
                if !claimable_sessions
                    .get(&message.session_id)
                    .copied()
                    .unwrap_or(false)
                    || self
                        .inner
                        .submission_admission
                        .defer_claim(&message.session_id)
                {
                    continue;
                }
                let Some(lane) = self.reserve_tree_lane(root_session_id) else {
                    return Ok(false);
                };
                if cancellation.is_cancelled() {
                    return Ok(false);
                }
                let header = read_validated_header_bounded(&self.inner, &message.session_id)
                    .await
                    .map_err(turn_store_error)?;
                let execution = self
                    .inner
                    .execution_messages
                    .get(&message.session_id, &message.message_id);
                if execution_admission::admit(&header, execution.as_ref()).is_err() {
                    continue;
                }
                let path = agent_root_and_path(&header).1;
                let suffix = message.control_seq;
                let turn_id = message_turn_id(&message.session_id, suffix);
                let prepared = tokio::select! {
                    biased;
                    () = cancellation.cancelled() => return Ok(false),
                    result = self.prepare_resume(&message.session_id) => result?,
                };
                let prepared = if let Some(execution) = execution {
                    prepared.with_execution(execution)?
                } else {
                    prepared
                };
                let claimed = self
                    .claim_message_with_lane(
                        ClaimMessage {
                            session: prepared,
                            message_id: message.message_id.clone(),
                            activation_id: rsi_agent_session_protocol::ActivationId::new(format!(
                                "activation-{suffix}"
                            ))
                            .map_err(|error| TurnError::Invalid(error.to_string()))?,
                            path,
                            turn_id,
                            step_id: rsi_agent_session_protocol::StepId::new(format!(
                                "step-message-{suffix}"
                            ))
                            .map_err(|error| TurnError::Invalid(error.to_string()))?,
                        },
                        Some(lane),
                        Some(cancellation),
                    )
                    .await;
                if let Err(error) = claimed
                    && !matches!(
                        error,
                        TurnError::ContinuationDisarmed | TurnError::StaleClaim
                    )
                {
                    return Err(error);
                }
                return Ok(true);
            }
            if !ready.has_more {
                return Ok(false);
            }
            after = Some(
                ready
                    .messages
                    .last()
                    .ok_or_else(|| {
                        TurnError::Invariant("ready-message pagination made no progress".into())
                    })?
                    .cursor(),
            );
        }
    }

    pub(super) fn validate_claim<'a>(
        &self,
        state: &'a KernelState,
        claim: &TurnClaim,
    ) -> TurnResult<&'a TurnControl> {
        if !self.inner.claim_issuer.validates(claim) {
            return Err(TurnError::StaleClaim);
        }
        let registration_id = state
            .executors
            .get(claim.executor_id())
            .copied()
            .ok_or(TurnError::StaleClaim)?;
        let session = state
            .sessions
            .get(claim.session_id())
            .ok_or(TurnError::StaleClaim)?;
        let turn = session
            .turns
            .get(claim.turn_id())
            .ok_or(TurnError::StaleClaim)?;
        match &turn.claim {
            Some(owner)
                if !owner.mutations.is_retiring()
                    && owner.executor == claim.executor_id()
                    && owner.registration == registration_id
                    && owner.claim == claim.claim_id()
                    && owner.live_seq == claim.live_seq()
                    && turn.accepted_at_ms == claim.accepted_at_ms()
                    && turn.accepted_seq == claim.accepted_seq()
                    && self
                        .inner
                        .claim_issuer
                        .validates_header(claim, &session.header) =>
            {
                Ok(turn)
            }
            _ => Err(TurnError::StaleClaim),
        }
    }

    pub(super) fn admit_agent_read(
        &self,
        caller: &AgentCallerAuthority,
    ) -> TurnResult<Option<rsi_execution::ExecutionOperation>> {
        self.validate_agent_caller(caller)?;
        execution_admission::admit(caller.header(), caller.execution())
    }

    pub(super) fn validate_agent_caller(&self, caller: &AgentCallerAuthority) -> TurnResult<()> {
        let state = lock_state(&self.inner);
        let turn = self.validate_claim(&state, caller.claim())?;
        tool_origin::validate_caller(turn, caller)?;
        if let Some(error) = &state.sessions[caller.session_id()].permanent_flush_error {
            return Err(TurnError::Flush(error.clone()));
        }
        Ok(())
    }

    pub(super) fn validate_issued_claim(&self, claim: &TurnClaim) -> TurnResult<()> {
        self.inner
            .claim_issuer
            .validates(claim)
            .then_some(())
            .ok_or(TurnError::StaleClaim)
    }

    pub(super) async fn reserve_fresh_session(
        &self,
        header: &SessionHeader,
        durable_absence_known: bool,
    ) -> TurnResult<FreshReservationGuard> {
        let session_id = header.session_id();
        {
            let mut state = lock_state(&self.inner);
            if !state.accepting {
                return Err(TurnError::ShuttingDown);
            }
            if state.sessions.contains_key(session_id)
                || state.loading_sessions.contains_key(session_id)
                || state.fresh_reservations.contains(session_id)
            {
                return Err(TurnError::Invalid(
                    "fresh submission selected an existing or reserved session".into(),
                ));
            }
            if state
                .sessions
                .len()
                .saturating_add(state.loading_sessions.len())
                .saturating_add(state.fresh_reservations.len())
                >= MAXIMUM_ACTIVE_SESSIONS
            {
                return Err(TurnError::Capacity);
            }
            state.fresh_reservations.insert(session_id.clone());
        }
        let reservation = FreshReservationGuard::new(&self.inner, session_id.clone());
        if durable_absence_known {
            return Ok(reservation);
        }
        match read_header_bounded(&self.inner, session_id).await {
            Err(StoreError::NotFound(_)) => Ok(reservation),
            Ok(_) => Err(TurnError::Invalid(
                "fresh submission selected an existing session".into(),
            )),
            Err(error) => Err(turn_store_error(error)),
        }
    }

    pub(super) async fn pin_cold_composition(
        &self,
        header: &SessionHeader,
    ) -> TurnResult<AgentCompositionPin> {
        self.pin_cold_composition_at(header, None).await
    }

    pub(super) async fn pin_cold_composition_at(
        &self,
        header: &SessionHeader,
        captured: Option<&rsi_agent_store_protocol::StoreDomainStatePage>,
    ) -> TurnResult<AgentCompositionPin> {
        let owned;
        let page = if let Some(page) = captured {
            page
        } else {
            owned = observation::read_domain_states_bounded(&self.inner, header.session_id(), None)
                .await
                .map_err(turn_store_error)?;
            &owned
        };
        let selection = &page
            .generation
            .as_ref()
            .ok_or_else(|| {
                TurnError::Invalid("Session has no committed executable generation".into())
            })?
            .selection;
        let states = page
            .states
            .iter()
            .map(|state| state.snapshot.clone())
            .collect();
        let seed = rsi_agent_composition_protocol::AgentGenerationSeed::new(states)
            .map_err(turn_composition_error)?;
        let composition = if let Some(pin) = self.retained_cold_composition(header, selection)? {
            pin
        } else {
            let selected = header
                .for_preset(selection.preset().unwrap_or(header.agent_preset_id()))
                .map_err(|error| TurnError::Invalid(error.to_string()))?;
            self.inner
                .composition
                .pin_session(&selected, Some(&seed))
                .await
                .map_err(turn_composition_error)?
                .for_session_preset(header.agent_preset_id())
        };
        // Only current owners interpret retained state. Removed owners are history-only;
        // the output catalog describes the current executable set and is replaced on adoption.
        for snapshot in seed.states() {
            if composition
                .domains()
                .baseline()
                .iter()
                .any(|state| state.identity().id() == snapshot.identity().id())
            {
                composition
                    .domains()
                    .validate_snapshot(snapshot)
                    .map_err(|error| turn_composition_error(error.into()))?;
            }
        }
        Ok(composition)
    }

    fn retained_cold_composition(
        &self,
        header: &SessionHeader,
        selection: &rsi_agent_session_protocol::GenerationSelection,
    ) -> TurnResult<Option<AgentCompositionPin>> {
        if let Some(rsi_agent_session_protocol::ExecutionOwner::ProgramRun {
            session_id,
            run_id,
            ..
        }) = header.execution_owner()
        {
            let run = self
                .inner
                .programs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(session_id)
                .and_then(Weak::upgrade);
            if let Some(run) = run
                && run.run_id() == run_id
            {
                let pin = run
                    .pinned_composition()
                    .for_session_preset(header.agent_preset_id());
                return Ok((pin.selection() == selection).then_some(pin));
            }
        }
        for lease in self.session_continuations(header.session_id()) {
            let (retained_header, pin) = self.inner.continuation_issuer.inspect(&lease)?;
            if retained_header == header && pin.selection() == selection {
                return Ok(Some(pin.clone()));
            }
        }
        Ok(None)
    }

    fn resume_state(&self, session_id: &SessionId) -> TurnResult<ResumeState> {
        let state = lock_state(&self.inner);
        if !state.accepting {
            return Err(TurnError::ShuttingDown);
        }
        if let Some(session) = state.sessions.get(session_id) {
            return self
                .inner
                .resume_issuer
                .issue(
                    session.header.as_ref().clone(),
                    session.composition.clone(),
                    None,
                )
                .map(ResumeState::Resident);
        }
        if state.fresh_reservations.contains(session_id) {
            return Err(TurnError::Invalid(
                "resume selected a session that is still being created".into(),
            ));
        }
        Ok(state
            .loading_sessions
            .get(session_id)
            .cloned()
            .map_or(ResumeState::Cold, ResumeState::Loading))
    }

    pub(super) async fn prepare_resume_session(
        &self,
        session_id: &SessionId,
    ) -> TurnResult<PreparedResumeSession> {
        loop {
            match self.resume_state(session_id)? {
                ResumeState::Resident(prepared) => return Ok(prepared),
                ResumeState::Loading(load) => {
                    load.wait().await?;
                    continue;
                }
                ResumeState::Cold => {}
            }
            let header = read_validated_header_bounded(&self.inner, session_id)
                .await
                .map_err(turn_store_error)?;
            let page = observation::read_domain_states_bounded(&self.inner, session_id, None)
                .await
                .map_err(turn_store_error)?;
            let composition = match async {
                let composition = self.pin_cold_composition_at(&header, Some(&page)).await?;
                let seq = page
                    .durable_control_seq
                    .checked_add(1)
                    .ok_or_else(|| TurnError::Invariant("control sequence exhausted".into()))?;
                let adoption = generations::adoption_states(&composition, &page.states, seq)?;
                generations::validate_cold_state(&header, &composition, &adoption.states).await?;
                Ok(composition)
            }
            .await
            {
                Ok(composition) => composition,
                Err(error) => match self.resume_state(session_id)? {
                    ResumeState::Resident(prepared) => return Ok(prepared),
                    ResumeState::Loading(load) => {
                        load.wait().await?;
                        continue;
                    }
                    ResumeState::Cold => return Err(error),
                },
            };
            match self.resume_state(session_id)? {
                ResumeState::Resident(prepared) => return Ok(prepared),
                ResumeState::Loading(load) => {
                    load.wait().await?;
                }
                ResumeState::Cold => {
                    return self.inner.resume_issuer.issue(
                        header,
                        composition,
                        Some(page.domain_control_seq),
                    );
                }
            }
        }
    }

    pub(super) async fn ensure_prepared_session_loaded(
        &self,
        prepared: &PreparedResumeSession,
        admission: SubmissionAdmissionLease,
    ) -> TurnResult<SubmissionAdmissionLease> {
        let (header, composition) = self.inner.resume_issuer.inspect(prepared)?;
        let session_id = header.session_id();
        let (load, leader) = {
            let mut state = lock_state(&self.inner);
            if !state.accepting {
                return Err(TurnError::ShuttingDown);
            }
            if state.sessions.contains_key(session_id) {
                return Ok(admission);
            }
            if state.fresh_reservations.contains(session_id) {
                return Err(TurnError::Invalid(
                    "resume selected a session that is still being created".into(),
                ));
            }
            if let Some(load) = state.loading_sessions.get(session_id) {
                (Arc::clone(load), false)
            } else {
                if state
                    .sessions
                    .len()
                    .saturating_add(state.loading_sessions.len())
                    .saturating_add(state.fresh_reservations.len())
                    >= MAXIMUM_ACTIVE_SESSIONS
                {
                    return Err(TurnError::Capacity);
                }
                let load = Arc::new(SessionLoad::pending());
                state
                    .loading_sessions
                    .insert(session_id.clone(), Arc::clone(&load));
                (load, true)
            }
        };
        if !leader {
            load.wait().await?;
            return Ok(admission);
        }
        let load_guard = SessionLoadGuard::new(&self.inner, session_id.clone(), Arc::clone(&load));
        let commit = self
            .prepare_cold_generation(header, composition, prepared.domain_control_seq())
            .await?;
        // Turn Facts are unchanged by the control-only generation commit. Read
        // them while cancellation can still abandon all work without publication.
        let loaded = load_control_state(&self.inner.store, Some(&self.inner), header)
            .await
            .map_err(turn_kernel_error)?;
        let working_directory = self.stored_working_directory(header).await?;
        let header_fingerprint = header
            .fingerprint()
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
        let publishing = commit.is_some();
        let header = header.clone();
        let composition = composition.clone();
        let kernel = self.clone();
        let install = async move {
            let session_id = header.session_id();
            let published = match commit {
                Some(commit) => kernel.publish_cold_generation(commit).await,
                None => Ok(()),
            };
            let result = {
                let mut state = lock_state(&kernel.inner);
                if !state.accepting {
                    Err(TurnError::ShuttingDown)
                } else if state.sessions.contains_key(session_id) {
                    Ok(())
                } else if let Err(error) = published {
                    Err(error)
                } else {
                    let mut session = SessionRuntime::new(
                        header.clone(),
                        header_fingerprint,
                        composition.clone(),
                        loaded.fact_seq,
                        false,
                    );
                    session.working_directory = working_directory;
                    session.turns = loaded.turns;
                    session.turn_order = loaded.order;
                    for turn_id in &session.turn_order {
                        enqueue(&mut state, session_id.clone(), turn_id.clone());
                    }
                    state.sessions.insert(session_id.clone(), session);
                    Ok(())
                }
            };
            load_guard.complete(result.clone());
            if result.is_ok() {
                kernel.inner.claim_changed.notify_waiters();
            }
            result.map(|()| admission)
        };
        if publishing {
            self.owned_commit(install).await
        } else {
            install.await
        }
    }

    pub(super) async fn ensure_session_loaded(
        &self,
        session_id: &SessionId,
        admission: SubmissionAdmissionLease,
    ) -> TurnResult<SubmissionAdmissionLease> {
        let prepared = self.prepare_resume_session(session_id).await?;
        self.ensure_prepared_session_loaded(&prepared, admission)
            .await
    }

    pub(super) async fn reserve_resume_submission(
        &self,
        prepared: &PreparedResumeSession,
        mut admission: SubmissionAdmissionLease,
    ) -> TurnResult<(ResumeAdmissionGuard, SubmissionAdmissionLease)> {
        let (header, _) = self.inner.resume_issuer.inspect(prepared)?;
        let session_id = header.session_id().clone();
        loop {
            admission = self
                .ensure_prepared_session_loaded(prepared, admission)
                .await?;
            let mut state = lock_state(&self.inner);
            let Some(session) = state.sessions.get_mut(&session_id) else {
                continue;
            };
            session.admission_reservations = session
                .admission_reservations
                .checked_add(1)
                .ok_or_else(|| {
                    TurnError::Invariant("resume admission reservation count overflowed".into())
                })?;
            return Ok((
                ResumeAdmissionGuard {
                    inner: Arc::clone(&self.inner),
                    session_id,
                },
                admission,
            ));
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one admission transaction keeps publication and fresh-resident rollback under the same lock"
    )]
    pub(super) fn accept_turn(
        &self,
        session_selection: SubmitSession,
        turn_id: TurnId,
        body: SessionFactBody,
    ) -> TurnResult<(SubmittedTurn, DurabilityWait)> {
        let execution = session_selection.execution().cloned();
        let _execution_admission =
            execution_admission::admit(session_selection.header(), execution.as_ref())?;
        let session_id = session_selection.session_id().clone();
        let baseline = match &session_selection {
            SubmitSession::Fresh(prepared) => initial_controls(prepared)?,
            SubmitSession::Resume(_) => vec![],
        };
        let header_fingerprint = match &session_selection {
            SubmitSession::Fresh(prepared) => Some(
                prepared
                    .header()
                    .fingerprint()
                    .map_err(|error| TurnError::Invalid(error.to_string()))?,
            ),
            SubmitSession::Resume(_) => None,
        };
        let mut state = lock_state(&self.inner);
        if !state.accepting {
            if matches!(&session_selection, SubmitSession::Fresh(_)) {
                state.fresh_reservations.remove(&session_id);
            }
            return Err(TurnError::ShuttingDown);
        }
        let inserted_fresh = matches!(&session_selection, SubmitSession::Fresh(_));
        match session_selection {
            SubmitSession::Fresh(prepared) => {
                let (header, composition, resources) = prepared.into_parts();
                if state.sessions.contains_key(&session_id)
                    || !state.fresh_reservations.remove(&session_id)
                {
                    return Err(TurnError::Invalid(
                        "fresh submission lacks its exact resident reservation".into(),
                    ));
                }
                let mut resident = SessionRuntime::new(
                    header,
                    header_fingerprint.expect("fresh Header fingerprint"),
                    composition,
                    0,
                    true,
                );
                resident.pending_initial_controls = baseline;
                resident.pending_baseline_resources = Some(resources);
                state.sessions.insert(session_id.clone(), resident);
            }
            SubmitSession::Resume(prepared) => {
                let _parts = self.inner.resume_issuer.consume(prepared)?;
                if !state.sessions.contains_key(&session_id) {
                    return Err(TurnError::SessionNotFound(session_id.to_string()));
                }
            }
        }
        let staged = (|| {
            let session = state
                .sessions
                .get_mut(&session_id)
                .expect("fresh was inserted and resume was checked");
            if let Some(error) = &session.permanent_flush_error {
                return Err(TurnError::Flush(error.clone()));
            }
            let live_turns = session
                .turns
                .values()
                .filter(|turn| turn.terminal.is_none())
                .count();
            if live_turns >= MAXIMUM_LIVE_TURNS {
                return Err(TurnError::Capacity);
            }
            if session.turns.contains_key(&turn_id) {
                return Err(TurnError::Invariant(
                    "duplicate turn identity escaped submission retry handling".into(),
                ));
            }
            let fact = next_fact(&self.inner, session, body).map_err(turn_kernel_error)?;
            push_pending(&self.inner, session, fact.clone()).map_err(turn_kernel_error)?;
            Ok(fact)
        })();
        let fact = match staged {
            Ok(fact) => fact,
            Err(error) => {
                if inserted_fresh {
                    state.sessions.remove(&session_id);
                }
                return Err(error);
            }
        };
        let accepted_seq = fact.seq();
        let session = state
            .sessions
            .get_mut(&session_id)
            .expect("accepted session exists");
        let mut turn = TurnControl::accepted(&fact);
        turn.execution = execution;
        session.turns.insert(turn_id.clone(), turn);
        session.turn_order.push(turn_id.clone());
        publish_live_watermarks(session);
        let wait = DurabilityWait::new(session, accepted_seq);
        enqueue(&mut state, session_id.clone(), turn_id.clone());
        drop(state);
        self.inner.claim_changed.notify_waiters();
        Ok((
            SubmittedTurn {
                session_id,
                turn_id,
                accepted_seq,
            },
            wait,
        ))
    }

    pub(super) async fn existing_submission(
        &self,
        header: &SessionHeader,
        turn_id: &TurnId,
        body: &SessionFactBody,
        header_is_durable: bool,
    ) -> TurnResult<(Option<(SubmittedTurn, Option<DurabilityWait>)>, bool)> {
        let session_id = header.session_id();
        {
            let state = lock_state(&self.inner);
            if let Some(session) = state.sessions.get(session_id)
                && let Some(turn) = session.turns.get(turn_id)
            {
                if session.header.as_ref() != header {
                    return Err(submission_conflict(session_id, turn_id));
                }
                if turn.accepted_seq > session.durable_seq {
                    let accepted = session
                        .pending
                        .iter()
                        .find(|fact| fact.seq() == turn.accepted_seq)
                        .ok_or_else(|| {
                            TurnError::Invariant(
                                "live submission acceptance is absent from the pending suffix"
                                    .into(),
                            )
                        })?;
                    if accepted.body() != body {
                        return Err(submission_conflict(session_id, turn_id));
                    }
                    return Ok((
                        Some((
                            SubmittedTurn {
                                session_id: session_id.clone(),
                                turn_id: turn_id.clone(),
                                accepted_seq: turn.accepted_seq,
                            },
                            Some(DurabilityWait::new(session, turn.accepted_seq)),
                        )),
                        true,
                    ));
                }
            }
        }

        if !header_is_durable {
            let durable_header = match read_header_bounded(&self.inner, session_id).await {
                Ok(header) => header,
                Err(StoreError::NotFound(_)) => return Ok((None, false)),
                Err(error) => return Err(turn_store_error(error)),
            };
            if &durable_header != header {
                return Err(submission_conflict(session_id, turn_id));
            }
        }
        let boundary = match read_turn_boundary_bounded(&self.inner, session_id, turn_id).await {
            Ok(boundary) => boundary,
            Err(StoreError::NotFound(_) | StoreError::TurnNotFound { .. }) => {
                return Ok((None, true));
            }
            Err(error) => return Err(turn_store_error(error)),
        };
        let accepted_seq = boundary.accepted_seq();
        let (_, accepted, _, _) = boundary.into_parts();
        if accepted.body() != body {
            return Err(submission_conflict(session_id, turn_id));
        }
        Ok((
            Some((
                SubmittedTurn {
                    session_id: session_id.clone(),
                    turn_id: turn_id.clone(),
                    accepted_seq,
                },
                None,
            )),
            true,
        ))
    }

    pub(super) async fn submit_body(
        &self,
        session: SubmitSession,
        turn_id: TurnId,
        body: SessionFactBody,
    ) -> TurnResult<SubmittedTurn> {
        if matches!(&session, SubmitSession::Fresh(prepared) if !prepared.command_inputs().is_empty())
        {
            return Err(TurnError::Invalid(
                "draft command input requires Agent mailbox submission".into(),
            ));
        }
        let _execution_admission =
            execution_admission::admit(session.header(), session.execution())?;
        body.validate()
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
        if let SubmitSession::Resume(prepared) = &session {
            self.inner.resume_issuer.inspect(prepared)?;
        }
        let header = session.header();
        let submission_admission = self
            .inner
            .submission_admission
            .acquire(header.session_id())
            .await?;
        let header_is_durable = matches!(&session, SubmitSession::Resume(_));
        let (existing, durable_session_exists) = self
            .existing_submission(header, &turn_id, &body, header_is_durable)
            .await?;
        if let Some((receipt, pending)) = existing {
            drop(submission_admission);
            if let Some(wait) = pending {
                self.wait_for_durable(wait)
                    .await
                    .map_err(turn_kernel_error)?;
            }
            if let SubmitSession::Fresh(prepared) = &session {
                self.validate_fresh_baseline(prepared).await?;
            }
            return Ok(receipt);
        }
        if self.maintenance_cancellation(header.session_id()).is_some() {
            return Err(TurnError::SessionBusy);
        }
        let (resume_admission, submission_admission) = match &session {
            SubmitSession::Fresh(_) => (None, submission_admission),
            SubmitSession::Resume(prepared) => {
                let (resume, admission) = self
                    .reserve_resume_submission(prepared, submission_admission)
                    .await?;
                (Some(resume), admission)
            }
        };
        let fresh_reservation = match &session {
            SubmitSession::Fresh(prepared) => Some(
                self.reserve_fresh_session(prepared.header(), !durable_session_exists)
                    .await?,
            ),
            SubmitSession::Resume(_) => None,
        };
        let result = self.accept_turn(session, turn_id, body);
        drop(fresh_reservation);
        drop(resume_admission);
        drop(submission_admission);
        let (receipt, wait) = result?;
        self.wait_for_durable(wait)
            .await
            .map_err(turn_kernel_error)?;
        Ok(receipt)
    }
}

impl DurabilityWait {
    pub(super) async fn wait(mut self, stopping: &CancellationToken) -> Result<u64> {
        let deadline = Instant::now() + DURABILITY_WAIT_TIMEOUT;
        loop {
            let current = self.status.borrow().clone();
            if current.durable_seq >= self.through_seq {
                return Ok(current.durable_seq);
            }
            if let Some(error) = current.permanent_error {
                return Err(KernelError::Flush(error));
            }
            tokio::select! {
                changed = self.status.changed() => {
                    changed.map_err(|_| KernelError::Shutdown("flush status closed".into()))?;
                }
                () = stopping.cancelled() => {
                    return Err(KernelError::Shutdown("flush worker stopped".into()));
                }
                () = tokio::time::sleep_until(deadline) => {
                    return Err(KernelError::Flush(format!(
                        "durability wait timed out after {} seconds",
                        DURABILITY_WAIT_TIMEOUT.as_secs()
                    )));
                }
            }
        }
    }
}

fn message_turn_id(session: &SessionId, control_seq: u64) -> TurnId {
    use sha2::{Digest as _, Sha256};
    let mut hash = Sha256::new();
    hash.update(b"rsi.message-turn.v2\0");
    hash.update(session.as_str().as_bytes());
    let digest = hash.finalize();
    let tag = u64::from_be_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ]);
    TurnId::new(format!("message-{tag:016x}-{control_seq}"))
        .expect("bounded session-tagged turn identity")
}

#[cfg(test)]
mod message_identity_tests {
    #[test]
    fn message_turns_remain_distinct_across_parent_and_child_control_sequences() {
        let parent = rsi_agent_session_protocol::SessionId::new("parent").unwrap();
        let child = rsi_agent_session_protocol::SessionId::new("child").unwrap();
        let parent_3 = super::message_turn_id(&parent, 3);
        let parent_4 = super::message_turn_id(&parent, 4);
        assert_eq!(parent_3, super::message_turn_id(&parent, 3));
        assert!(parent_3.as_str().starts_with("message-"));
        assert!(parent_3.as_str().ends_with("-3"));
        assert_eq!(parent_3.as_str().len(), "message-".len() + 16 + "-3".len());
        assert_eq!(&parent_3.as_str()[..25], &parent_4.as_str()[..25]);
        assert_ne!(parent_3, super::message_turn_id(&child, 3));
        assert_ne!(
            super::message_turn_id(&child, 3),
            super::message_turn_id(&child, 4)
        );
    }
}
