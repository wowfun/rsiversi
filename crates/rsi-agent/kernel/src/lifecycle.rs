use super::*;

pub(super) fn initial_controls(
    prepared: &PreparedFreshSession,
) -> TurnResult<Vec<AgentControlRecord>> {
    let header = prepared.header();
    let staged = prepared.command_inputs();
    let held = &staged[..staged.len() - usize::from(prepared.first_command_task().is_some())];
    let mut controls = Vec::with_capacity(1 + held.len());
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
        controls.push(
            AgentControlRecord::new(
                controls.len() as u64 + 1,
                header.created_at_ms(),
                AgentControlRecordBody::MessageAccepted {
                    message: (*input.message).clone(),
                    delivery: input.delivery,
                    bound_turn_id: None,
                    root_session_id: header.agent_root_id().clone(),
                    target: MessageTarget::NextStep,
                    wake_required: false,
                },
            )
            .map_err(|error| TurnError::Invalid(error.to_string()))?,
        );
    }
    Ok(controls)
}

pub(super) struct ReadyClaim<'a> {
    pub(super) lane: Arc<TreeClaimLane>,
    pub(super) cancellation: &'a CancellationToken,
    pub(super) selection: Option<ColdSelection>,
}

pub(super) struct ColdSelection {
    control_seq: u64,
    permission: auto_review::Permission,
}

enum ResumeState {
    Resident(PreparedResumeSession),
    Loading(Arc<SessionLoad>),
    Cold,
}

impl KernelState {
    fn resume_target(&mut self, id: &SessionId) -> TurnResult<Option<&mut SessionRuntime>> {
        if !self.accepting {
            return Err(TurnError::ShuttingDown);
        }
        let session = self.sessions.get_mut(id);
        if session.is_none() && self.fresh_reservations.contains(id) {
            return Err(TurnError::Invalid(
                "resume selected a session that is still being created".into(),
            ));
        }
        Ok(session)
    }

    fn admit_fresh(&self, id: &SessionId) -> TurnResult<()> {
        if self.sessions.contains_key(id)
            || self.loading_sessions.contains_key(id)
            || self.fresh_reservations.contains(id)
        {
            return Err(TurnError::Invalid(
                "fresh submission selected an existing or reserved session".into(),
            ));
        }
        if self.at_session_capacity() {
            return Err(TurnError::Capacity);
        }
        Ok(())
    }

    fn at_session_capacity(&self) -> bool {
        rsi_counters::observe!(
            Budgets,
            self.sessions.len() + self.loading_sessions.len() + self.fresh_reservations.len()
                >= MAXIMUM_ACTIVE_SESSIONS
        )
    }
}

impl AgentKernel {
    pub(super) async fn workspace_environment(
        &self,
        id: &SessionId,
        validation: Option<rsi_agent_store_protocol::SessionValidationLease>,
    ) -> TurnResult<Option<rsi_agent_session_protocol::WorkspaceId>> {
        if let Some(resident) = lock_state(&self.inner).sessions.get(id) {
            return Ok(resident.workspace_environment.clone());
        }
        let validation = match validation {
            Some(lease) => lease,
            None => self
                .inner
                .store
                .prepare_session(id)
                .await
                .map_err(turn_store_error)?,
        };
        let bytes = rsi_agent_session_protocol::MAXIMUM_DOMAIN_CONTROL_BYTES;
        let (page, _budget, _lease) = store_reads::read_prepared(
            &self.inner,
            id,
            bytes,
            Some(validation),
            move |store, id| async move { store.read_controls(&id, 0, 1, bytes).await },
        )
        .await
        .map_err(turn_store_error)?;
        Ok(page.records.first().and_then(|record| match record.body() {
            AgentControlRecordBody::DomainStateCommitted { commit } => {
                commit.source().workspace_environment().cloned()
            }
            _ => None,
        }))
    }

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
            page.validate(after.as_ref(), MAXIMUM_SESSIONS_PER_READ)?;
            after = page.sessions.last().filter(|_| page.has_more).cloned();
            for session_id in page.sessions {
                repair_unfinished_session(&store, clock.as_ref(), &session_id, plugin_receipts)
                    .await?;
            }
            if after.is_none() {
                break;
            }
        }
        let settings = event_context
            .as_ref()
            .and_then(rsi_meta::Context::lookup_local::<rsi_settings_protocol::SettingsContract>);
        let kernel = Self {
            inner: Arc::new(KernelInner {
                subagents: settings.as_ref().and_then(|s| s.scope("rsi.subagent").ok()),
                auto_review: settings
                    .as_ref()
                    .and_then(|s| s.scope("rsi.auto-review").ok())
                    .and_then(auto_review::ReviewSettings::new),
                event_context,
                model_live: model_live::Models::default(),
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
        kernel.reconcile_waiting_activations().await?;
        Ok(kernel)
    }

    /// Starts independent write-behind and bounded settlement workers.
    pub fn start_workers(&self) -> KernelWorkers {
        let flush_kernel = self.clone();
        let settlement_kernel = self.clone();
        let first_tick = Instant::now() + WRITE_BEHIND_INTERVAL;
        KernelWorkers {
            flush: AbortOnDropHandle::new(tokio::spawn(async move {
                flush_kernel.flush_loop(first_tick).await;
            })),
            settlement: AbortOnDropHandle::new(tokio::spawn(async move {
                tokio::join!(
                    settlement_kernel.watch_auto_review(),
                    settlement_kernel.clone().settlement_loop()
                );
            })),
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
                turn.cancellation().cancel();
            }
        }
        for load in loads {
            load.complete(Err(TurnError::ShuttingDown));
        }
        self.inner.claim_changed.notify_waiters();
        drop(sessions);
        drop(finalizers);
    }

    pub(super) async fn wait_write_behind_tick(&self, next_tick: &mut Instant) {
        loop {
            // Subscribe before sampling. notify_waiters also reaches unpolled futures.
            let changed = self.inner.process_pending_changed.notified();
            if self.inner.process_pending_bytes.load(Ordering::Acquire) != 0 {
                tokio::time::sleep_until(*next_tick).await;
                return;
            }
            changed.await;
            *next_tick = Instant::now() + WRITE_BEHIND_INTERVAL;
        }
    }

    pub(super) async fn flush_loop(self, mut next_tick: Instant) {
        let mut running = futures_util::stream::FuturesUnordered::new();
        let mut stopping = false;
        let mut scan = self.inner.process_pending_bytes.load(Ordering::Acquire) != 0;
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
                Some(next) = running.next(), if !running.is_empty() => {
                    if let Some(batch) = next { running.push(self.flush_prepared(batch)); }
                },
                () = self.inner.stop_worker.cancelled(), if !stopping => { stopping = true; scan = true; },
                () = self.wait_write_behind_tick(&mut next_tick) => {
                    next_tick = rebase_write_behind_tick(next_tick, Instant::now());
                    scan = true;
                },
                () = self.inner.flush_requested.notified() => { scan = true; },
            }
        }
    }

    async fn flush_prepared(&self, prepared: PreparedFlushBatch) -> Option<PreparedFlushBatch> {
        let PreparedFlushBatch { batch, baseline } = prepared;
        let session_id = batch.session_id.clone();
        // Preparation stops at the first terminal Fact.
        if batch.header.is_some()
            || batch
                .facts
                .last()
                .is_some_and(|fact| is_terminal_fact(fact))
        {
            // The atomic writer publishes both stream positions and tree membership.
            let result = self.flush_control_batch(batch, baseline).await;
            self.complete_flush(&session_id, result)
        } else {
            match self.inner.store.append(batch).await {
                Ok(receipt) => self.publish_fact_receipt(&session_id, receipt),
                Err(error) => self.complete_flush(&session_id, Err(error)),
            }
        }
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
            state
                .sessions
                .get(id)
                .map(DurabilityWait::tail)
                .transpose()?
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
                    .pending_terminal_seq()
                    .map(|seq| DurabilityWait::new(session, seq))
            })
        };
        if let Some(wait) = wait {
            self.wait_for_durable(wait)
                .await
                .map_err(turn_kernel_error)?;
        }
        Ok(())
    }

    pub(super) fn prepare_flush_batch(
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
        let mut facts = Vec::with_capacity(session.pending.len().min(MAXIMUM_STORE_BATCH_FACTS));
        let baseline = session
            .creation
            .as_ref()
            .map_or_else(Vec::new, |fresh| fresh.controls.clone());
        let mut bytes = baseline
            .iter()
            .map(AgentControlRecord::encoded_len)
            .sum::<usize>();
        for fact in &session.pending {
            rsi_counters::observe!(Budgets);
            if facts.len() == MAXIMUM_STORE_BATCH_FACTS {
                break;
            }
            let terminal = is_terminal_fact(fact);
            bytes += fact.encoded_len();
            if !facts.is_empty()
                && (bytes > MAXIMUM_STORE_BATCH_BYTES
                    || terminal && !notifications::terminal_boundary_fits(bytes, fact))
            {
                break;
            }
            facts.push(Arc::clone(fact));
            if terminal {
                break;
            }
        }
        session.flush_inflight = true;
        Some(PreparedFlushBatch {
            batch: AppendBatch {
                session_id: session_id.clone(),
                expected_seq: session.durable_seq,
                header: session
                    .creation
                    .as_ref()
                    .map(|_| session.header.as_ref().clone()),
                facts,
            },
            baseline,
        })
    }

    pub(super) fn complete_flush(
        &self,
        session_id: &SessionId,
        result: std::result::Result<rsi_agent_store_protocol::AppendCommit, StoreError>,
    ) -> Option<PreparedFlushBatch> {
        let (terminal, next_batch) = {
            let mut state = lock_state(&self.inner);
            let session = state.sessions.get_mut(session_id)?;
            session.flush_inflight = false;
            match result {
                Ok(commit) => {
                    let terminal =
                        apply_committed_flush(session, commit, &self.inner.process_pending_bytes);
                    let next = Self::prepare_flush_batch(session_id, session);
                    if session.admission_reservations == 0
                        && session.turns.is_empty()
                        && session.pending.is_empty()
                    {
                        state.sessions.remove(session_id);
                    } else if terminal && let Some(turn_id) = session.oldest_claimable().cloned() {
                        enqueue(&mut state, session_id.clone(), turn_id);
                    }
                    (terminal, next)
                }
                Err(error) => {
                    let message = match error {
                        StoreError::ValidationBusy | StoreError::ReadCapacity => {
                            session.retry_not_before = Some(Instant::now() + MINIMUM_RETRY_BACKOFF);
                            return None;
                        }
                        StoreError::Io(_) => {
                            let prior = session.retry_failures;
                            session.retry_failures += 1;
                            if session.retry_failures < MAXIMUM_CONSECUTIVE_FLUSH_FAILURES {
                                let delay = (MINIMUM_RETRY_BACKOFF * (1_u32 << prior))
                                    .min(MAXIMUM_RETRY_BACKOFF);
                                session.retry_not_before = Some(Instant::now() + delay);
                                return None;
                            }
                            format!(
                                "Store append failed {MAXIMUM_CONSECUTIVE_FLUSH_FAILURES} consecutive times"
                            )
                        }
                        error => error.to_string(),
                    };
                    session.permanent_flush_error = Some(message);
                    session.notify_flush_failure();
                    (false, None)
                }
            }
        };
        if terminal {
            self.inner.settlement_requested.notify_one();
            self.request_ready_scan();
        }
        self.inner.process_pending_changed.notify_waiters();
        next_batch
    }

    pub(super) async fn flush_every_session(&self) -> Result<()> {
        let targets = {
            let state = lock_state(&self.inner);
            state
                .sessions
                .iter()
                .filter(|(_, session)| {
                    !session.pending.is_empty() || session.permanent_flush_error.is_some()
                })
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
        if targets.is_empty() {
            return Ok(());
        }
        self.inner.flush_requested.notify_one();
        let mut failures = Vec::new();
        for (session_id, status, through_seq, permanent_error) in targets {
            if let Some(error) = permanent_error {
                failures.push(format!("{}: {error}", session_id.as_str()));
                continue;
            }
            if let Err(error) =
                wait_on_flush_status(status, through_seq, &self.inner.stop_worker).await
            {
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
        let Some(status) = wait.status else {
            return Ok(wait.through_seq);
        };
        self.inner.flush_requested.notify_one();
        wait_on_flush_status(status, wait.through_seq, &self.inner.stop_worker).await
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

    #[allow(clippy::too_many_lines)] // One root's eligibility scan and atomic claim form one scheduler decision.
    pub(super) async fn activate_ready_root(
        &self,
        root_session_id: &SessionId,
        cancellation: &CancellationToken,
    ) -> TurnResult<ready::RootProgress> {
        use ready::RootProgress;
        if cancellation.is_cancelled() {
            return Ok(RootProgress::Skipped);
        }
        let snapshot = self
            .inner
            .store
            .read_agent_subtree_snapshot(root_session_id)
            .await
            .map_err(turn_store_error)?;
        let mut after = None;
        loop {
            if cancellation.is_cancelled() {
                return Ok(RootProgress::Skipped);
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
                    return Ok(RootProgress::Skipped);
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
                if !crate::ready::eligible(&snapshot, message)
                    || self
                        .inner
                        .submission_admission
                        .lookup(&message.session_id)
                        .is_some_and(|key| key.defer_claim())
                {
                    continue;
                }
                let Some(lane) = self.reserve_tree_lane(root_session_id) else {
                    return Ok(RootProgress::Skipped);
                };
                if cancellation.is_cancelled() {
                    return Ok(RootProgress::Skipped);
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
                let path = header.agent_path().clone();
                let seq = message.control_seq;
                let (prepared, selection) = tokio::select! {
                    biased;
                    () = cancellation.cancelled() => return Ok(RootProgress::Skipped),
                    result = self.prepare_selection(&message.session_id, Some(header), true) => result?,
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
                            activation_id: rsi_agent_session_protocol::ActivationId::message(seq),
                            path,
                            turn_id: TurnId::message(&message.session_id, seq),
                            step_id: rsi_agent_session_protocol::StepId::message(seq),
                        },
                        Some(ReadyClaim {
                            lane,
                            cancellation,
                            selection,
                        }),
                    )
                    .await;
                let accepted = match claimed {
                    Ok(_) => true,
                    Err(TurnError::ContinuationDisarmed | TurnError::StaleClaim) => false,
                    Err(error) => return Err(error),
                };
                return Ok(RootProgress::Activated {
                    exhausted: accepted
                        && after.is_none()
                        && !ready.has_more
                        && ready.messages.len() == 1,
                });
            }
            if !ready.has_more {
                return Ok(RootProgress::Skipped);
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

    pub(super) fn admit_agent_read(
        &self,
        caller: &AgentCallerAuthority,
    ) -> TurnResult<Option<rsi_execution::ExecutionOperation>> {
        self.validate_agent_caller(caller)?;
        execution_admission::admit(caller.header(), caller.execution())
    }

    pub(super) fn validate_agent_caller(&self, caller: &AgentCallerAuthority) -> TurnResult<()> {
        lock_state(&self.inner)
            .validated_agent_turn(caller)
            .map(|_| ())
    }

    pub(super) fn validate_issued_claim(&self, claim: &TurnClaim) -> TurnResult<()> {
        rsi_counters::observe!(Verification, self.inner.claim_issuer.validates(claim))
            .then_some(())
            .ok_or(TurnError::StaleClaim)
    }

    pub(super) fn reserve_fresh_session(
        &self,
        id: &SessionId,
    ) -> TurnResult<FreshReservationGuard> {
        let mut state = lock_state(&self.inner);
        if !state.accepting {
            return Err(TurnError::ShuttingDown);
        }
        state.admit_fresh(id)?;
        state.fresh_reservations.insert(id.clone());
        Ok(FreshReservationGuard {
            inner: Arc::clone(&self.inner),
            session_id: id.clone(),
        })
    }

    pub(super) async fn pin_cold_composition(
        &self,
        header: &SessionHeader,
        page: &rsi_agent_store_protocol::StoreDomainStatePage,
    ) -> TurnResult<AgentCompositionPin> {
        let selection = &page
            .generation
            .as_ref()
            .ok_or_else(|| {
                TurnError::Invalid("Session has no committed executable generation".into())
            })?
            .selection;
        if let Some(pin) = self.retained_cold_composition(header, selection)? {
            return Ok(pin);
        }
        let selected = header
            .for_preset(selection.preset().unwrap_or(header.agent_preset_id()))
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
        let seed = self.generation_seed(page)?;
        Ok(self
            .inner
            .composition
            .pin_session(&selected, Some(&seed))
            .await
            .map_err(turn_composition_error)?
            .for_session_preset(header.agent_preset_id()))
    }

    fn retained_cold_composition(
        &self,
        header: &SessionHeader,
        selection: &rsi_agent_session_protocol::GenerationSelection,
    ) -> TurnResult<Option<AgentCompositionPin>> {
        for lease in self.session_continuations(header.session_id()) {
            let (retained_header, pin) = self.inner.continuation_issuer.inspect(&lease)?;
            if retained_header == header && pin.selection() == selection {
                return Ok(Some(pin.clone()));
            }
        }
        Ok(None)
    }

    fn resume_state(&self, session_id: &SessionId, executable: bool) -> TurnResult<ResumeState> {
        let mut state = lock_state(&self.inner);
        if let Some(session) = state.resume_target(session_id)? {
            if executable {
                auto_review::check_review(session.review.as_deref())?;
            }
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
        Ok(state
            .loading_sessions
            .get(session_id)
            .cloned()
            .map_or(ResumeState::Cold, ResumeState::Loading))
    }

    pub(super) async fn prepare_session(
        &self,
        session_id: &SessionId,
        admitted_header: Option<SessionHeader>,
        executable: bool,
    ) -> TurnResult<PreparedResumeSession> {
        self.prepare_selection(session_id, admitted_header, executable)
            .await
            .map(|(session, _)| session)
    }

    async fn prepare_selection(
        &self,
        session_id: &SessionId,
        mut admitted_header: Option<SessionHeader>,
        executable: bool,
    ) -> TurnResult<(PreparedResumeSession, Option<ColdSelection>)> {
        let scheduled = executable && admitted_header.is_some();
        loop {
            match self.resume_state(session_id, executable)? {
                ResumeState::Resident(prepared) => return Ok((prepared, None)),
                ResumeState::Loading(load) => {
                    load.wait().await?;
                    continue;
                }
                ResumeState::Cold => {}
            }
            let header = match admitted_header.take() {
                Some(header) => header,
                None => read_header_bounded(&self.inner, session_id)
                    .await
                    .map_err(turn_store_error)?,
            };
            let page = observation::read_domain_states_bounded(&self.inner, session_id, None)
                .await
                .map_err(turn_store_error)?;
            let permission = executable
                .then(|| auto_review::page_permission(&header, &page))
                .transpose()?;
            if permission.as_ref().is_some_and(|p| p.review.is_some()) {
                self.ensure_auto_enabled()?;
            }
            let selection = async {
                let composition = self.pin_cold_composition(&header, &page).await?;
                let adoption =
                    generations::prepare_adoption(&header, &composition, &page, None).await?;
                let current = permission
                    .filter(|_| scheduled && adoption.reusable(&composition, &page))
                    .map(|permission| ColdSelection {
                        control_seq: page.durable_control_seq,
                        permission,
                    });
                Ok::<_, TurnError>((composition, current))
            }
            .await;
            match self.resume_state(session_id, executable)? {
                ResumeState::Resident(prepared) => return Ok((prepared, None)),
                ResumeState::Loading(load) => {
                    load.wait().await?;
                }
                ResumeState::Cold => {
                    let (composition, current) = selection?;
                    let prepared = self.inner.resume_issuer.issue(
                        header,
                        composition,
                        Some(page.composition_seq()),
                    )?;
                    return Ok((prepared, current));
                }
            }
        }
    }

    // The caller owns submission admission. A resident resume takes its
    // removal guard here, in the same critical section as the review check.
    async fn reserve_load(
        &self,
        session_id: &SessionId,
        for_submission: bool,
    ) -> TurnResult<Option<SessionLoadGuard>> {
        loop {
            let pending = {
                let mut state = lock_state(&self.inner);
                if let Some(session) = state.resume_target(session_id)? {
                    if for_submission {
                        auto_review::check_review(session.review.as_deref())?;
                        session.admission_reservations += 1;
                    }
                    return Ok(None);
                }
                if let Some(load) = state.loading_sessions.get(session_id) {
                    Arc::clone(load)
                } else {
                    if state.at_session_capacity() {
                        return Err(TurnError::Capacity);
                    }
                    let load = Arc::new(SessionLoad::pending());
                    state
                        .loading_sessions
                        .insert(session_id.clone(), Arc::clone(&load));
                    return Ok(Some(SessionLoadGuard {
                        inner: Arc::clone(&self.inner),
                        session_id: session_id.clone(),
                        load: Some(load),
                    }));
                }
            };
            pending.wait().await?;
        }
    }

    async fn cold_turns(&self, header: &SessionHeader) -> TurnResult<recovery::LoadedTurns> {
        load_control_state(&self.inner.store, Some(&self.inner), header)
            .await
            .map_err(turn_kernel_error)
    }

    async fn install_cold_session(
        &self,
        load_guard: SessionLoadGuard,
        admission: SubmissionAdmissionLease,
        (header, composition): (SessionHeader, AgentCompositionPin),
        commit: Option<AtomicAgentCommit>,
        review: Option<Arc<auto_review::Authority>>,
        turns: Option<recovery::LoadedTurns>,
    ) -> TurnResult<SubmissionAdmissionLease> {
        // A control-only generation commit does not change Turn Facts.
        let loaded = match turns {
            Some(turns) => turns,
            None => self.cold_turns(&header).await?,
        };
        // Job status reads the cached digest under the Kernel lock.
        header.fingerprint();
        let mut session = SessionRuntime::new(
            header,
            composition,
            loaded.fact_seq,
            Arc::clone(admission.key(&load_guard.session_id)),
        );
        session.working_directory = loaded.working_directory.map(Arc::new);
        session.workspace_environment = self
            .workspace_environment(&load_guard.session_id, None)
            .await?;
        session.review = review;
        session.turns = loaded.turns;
        for turn in session.turns.values_mut() {
            turn.review.clone_from(&session.review);
        }
        session.turn_order = loaded.order;

        let publishing = commit.is_some();
        let kernel = self.clone();
        let install = async move {
            let session_id = &load_guard.session_id;
            let queued = !session.turn_order.is_empty();
            let published = match commit {
                Some(commit) => kernel.publish_cold_generation(commit).await,
                None => Ok(()),
            };
            let (load, result) = {
                let mut state = lock_state(&kernel.inner);
                let result = if !state.accepting {
                    Err(TurnError::ShuttingDown)
                } else if let Err(error) = published {
                    Err(error)
                } else {
                    for turn_id in &session.turn_order {
                        enqueue(&mut state, session_id.clone(), turn_id.clone());
                    }
                    state.sessions.insert(session_id.clone(), session);
                    Ok(())
                };
                (load_guard.finish(&mut state), result)
            };
            load.complete(result.clone());
            result?;
            if queued {
                kernel.inner.claim_changed.notify_waiters();
            }
            Ok(admission)
        };
        if publishing {
            self.owned_commit(install).await
        } else {
            install.await
        }
    }

    pub(super) async fn load_for_cancellation(
        &self,
        id: &SessionId,
        admission: SubmissionAdmissionLease,
    ) -> TurnResult<SubmissionAdmissionLease> {
        let Some(load) = self.reserve_load(id, false).await? else {
            return Ok(admission);
        };
        let header = read_header_bounded(&self.inner, id)
            .await
            .map_err(turn_store_error)?;
        let page = observation::read_domain_states_bounded(&self.inner, id, None)
            .await
            .map_err(turn_store_error)?;
        // Cold installation can also wake other queued Turns.
        let review = self.bind_review(auto_review::page_permission(&header, &page)?.review)?;
        let composition = self.pin_cold_composition(&header, &page).await?;
        let commit = self.generation_commit(&header, &composition, &page).await?;
        drop(page);
        self.install_cold_session(load, admission, (header, composition), commit, review, None)
            .await
    }

    pub(super) async fn reserve_resume_submission(
        &self,
        prepared: &PreparedResumeSession,
        mut admission: SubmissionAdmissionLease,
        mut selection: Option<ColdSelection>,
    ) -> TurnResult<(ResumeAdmissionGuard, SubmissionAdmissionLease)> {
        let (header, composition) = self.inner.resume_issuer.inspect(prepared)?;
        let session_id = header.session_id().clone();
        let mut cold_sandbox = None;
        while let Some(load) = self.reserve_load(&session_id, true).await? {
            let mut loaded = None;
            if let Some(current) = &selection {
                let turns = self.cold_turns(header).await?;
                if current.control_seq != turns.control_seq {
                    selection = None;
                }
                loaded = Some(turns);
            }
            let (commit, control_seq, permission) = if let Some(current) = selection.take() {
                (None, current.control_seq, current.permission)
            } else {
                let (commit, page) = self
                    .prepare_cold_generation(header, composition, prepared.composition_seq())
                    .await?;
                (
                    commit,
                    page.durable_control_seq,
                    auto_review::page_permission(header, &page)?,
                )
            };
            let review = self.bind_review(permission.review)?;
            cold_sandbox = Some((control_seq, permission.sandbox));
            admission = self
                .install_cold_session(
                    load,
                    admission,
                    (header.clone(), composition.clone()),
                    commit,
                    review,
                    loaded,
                )
                .await?;
        }
        Ok((
            ResumeAdmissionGuard {
                inner: Arc::clone(&self.inner),
                session_id,
                cold_sandbox,
            },
            admission,
        ))
    }

    pub(super) fn accept_turn(
        &self,
        admission: &SubmissionAdmissionLease,
        session_selection: SubmitSession,
        turn_id: TurnId,
        body: SessionFactBody,
    ) -> TurnResult<(SubmittedTurn, DurabilityWait)> {
        let execution = session_selection.execution().cloned();
        let _execution_admission =
            execution_admission::admit(session_selection.header(), execution.as_ref())?;
        let session_id = session_selection.session_id().clone();
        let mut fresh = if let SubmitSession::Fresh(prepared) = session_selection {
            let controls = initial_controls(&prepared)?;
            prepared.header().fingerprint();
            let review = self.bind_review(auto_review::fresh(&prepared)?)?;
            Some(SessionRuntime::fresh(
                prepared,
                controls,
                review,
                Arc::clone(admission.key(&session_id)),
            ))
        } else {
            None
        };

        let mut state = lock_state(&self.inner);
        if !state.accepting {
            return Err(TurnError::ShuttingDown);
        }
        let session = if let Some(resident) = fresh.as_mut() {
            state.admit_fresh(&session_id)?;
            auto_review::check_review(resident.review.as_deref())?;
            resident
        } else {
            state
                .sessions
                .get_mut(&session_id)
                .ok_or_else(|| TurnError::SessionNotFound(session_id.to_string()))?
        };
        if let Some(error) = &session.permanent_flush_error {
            return Err(TurnError::Flush(error.clone()));
        }
        let resident = session.turns.len();
        if rsi_counters::observe!(
            Budgets,
            resident > MAXIMUM_LIVE_TURNS
                || resident == MAXIMUM_LIVE_TURNS && session.pending_terminal_seq().is_none()
        ) {
            return Err(TurnError::Capacity);
        }
        if session.turns.contains_key(&turn_id) {
            return Err(TurnError::Invariant(
                "duplicate turn identity escaped submission retry handling".into(),
            ));
        }
        let fact = next_fact(&self.inner, session, body).map_err(turn_kernel_error)?;
        push_pending(&self.inner, session, fact.clone()).map_err(turn_kernel_error)?;
        let accepted_seq = fact.seq();
        let mut turn = TurnControl::accepted(&session.header, &fact);
        turn.review.clone_from(&session.review);
        turn.execution = execution;
        session.turns.insert(turn_id.clone(), turn);
        session.turn_order.push(turn_id.clone());
        publish_live_watermarks(session);
        let wait = DurabilityWait::new(session, accepted_seq);
        if let Some(session) = fresh {
            state.sessions.insert(session_id.clone(), session);
        }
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

    async fn existing_submission(
        &self,
        request: &SubmitSession,
        turn_id: &TurnId,
        body: &SessionFactBody,
    ) -> TurnResult<Option<(SubmittedTurn, Option<DurabilityWait>)>> {
        let header = request.header();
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
                    return Ok(Some((
                        SubmittedTurn {
                            session_id: session_id.clone(),
                            turn_id: turn_id.clone(),
                            accepted_seq: turn.accepted_seq,
                        },
                        Some(DurabilityWait::new(session, turn.accepted_seq)),
                    )));
                }
            }
        }

        if matches!(request, SubmitSession::Fresh(_)) {
            let durable_header = match read_header_bounded(&self.inner, session_id).await {
                Ok(header) => header,
                Err(StoreError::NotFound(_)) => return Ok(None),
                Err(error) => return Err(turn_store_error(error)),
            };
            if &durable_header != header {
                return Err(submission_conflict(session_id, turn_id));
            }
        }
        let boundary = match read_turn_boundary_bounded(&self.inner, session_id, turn_id).await {
            Ok(boundary) => boundary,
            Err(StoreError::NotFound(_) | StoreError::TurnNotFound { .. }) => {
                if matches!(request, SubmitSession::Resume(_)) {
                    return Ok(None);
                }
                return Err(TurnError::Invalid(
                    "fresh submission selected an existing session".into(),
                ));
            }
            Err(error) => return Err(turn_store_error(error)),
        };
        let accepted_seq = boundary.accepted_seq();
        let (_, accepted, _, _) = boundary.into_parts();
        if accepted.body() != body {
            return Err(submission_conflict(session_id, turn_id));
        }
        Ok(Some((
            SubmittedTurn {
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                accepted_seq,
            },
            None,
        )))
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
        let existing = self.existing_submission(&session, &turn_id, &body).await?;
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
        if submission_admission
            .key(header.session_id())
            .with_callback(|_| ())
            .is_some()
        {
            return Err(TurnError::SessionBusy);
        }
        let (resume_admission, submission_admission) = match &session {
            SubmitSession::Fresh(_) => (None, submission_admission),
            SubmitSession::Resume(prepared) => {
                let (resume, admission) = self
                    .reserve_resume_submission(prepared, submission_admission, None)
                    .await?;
                (Some(resume), admission)
            }
        };
        let result = self.accept_turn(&submission_admission, session, turn_id, body);
        drop(resume_admission);
        drop(submission_admission);
        let (receipt, wait) = result?;
        self.wait_for_durable(wait)
            .await
            .map_err(turn_kernel_error)?;
        Ok(receipt)
    }
}

pub(super) async fn wait_on_flush_status(
    mut status: watch::Receiver<FlushStatus>,
    through_seq: u64,
    stopping: &CancellationToken,
) -> Result<u64> {
    let deadline = Instant::now() + DURABILITY_WAIT_TIMEOUT;
    loop {
        {
            let current = status.borrow_and_update();
            if current.durable_seq >= through_seq {
                return Ok(current.durable_seq);
            }
            if let Some(error) = &current.permanent_error {
                return Err(KernelError::Flush(error.clone()));
            }
        }
        tokio::select! {
            changed = status.changed() => {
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
