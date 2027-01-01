use super::*;
use rsi_agent_session_protocol::{ApprovalPromptPolicy, SessionPermission};

pub(super) struct ClaimFactRead {
    after_seq: u64,
    limit: usize,
    durable_seq: u64,
    live_seq: u64,
    hidden_turns: BTreeSet<TurnId>,
    pending: Vec<Arc<SessionFact>>,
}

fn visible_to_claim(fact: &SessionFact, hidden: &BTreeSet<TurnId>) -> bool {
    fact.body()
        .turn_id()
        .is_none_or(|turn| !hidden.contains(turn))
}

impl ClaimFactRead {
    pub(super) fn capture(
        kernel: &AgentKernel,
        claim: &TurnClaim,
        after_seq: u64,
        limit: usize,
    ) -> TurnResult<Self> {
        if rsi_counters::observe!(Budgets, limit == 0 || limit > MAXIMUM_FACTS_PER_READ) {
            return Err(TurnError::Invalid(
                "Fact read limit is out of bounds".into(),
            ));
        }
        let state = lock_state(&kernel.inner);
        let (session, _) = state.validate_claim_with_session(claim)?;
        let claimed_index = session
            .turn_order
            .iter()
            .position(|turn_id| turn_id == claim.turn_id())
            .ok_or_else(|| TurnError::Invariant("claimed turn is missing from order".into()))?;
        let live_seq = session.live_seq().map_err(turn_kernel_error)?;
        if rsi_counters::observe!(Verification, after_seq > live_seq) {
            return Err(TurnError::Invalid("Fact cursor exceeds live tail".into()));
        }
        let durable_count =
            usize::try_from(session.durable_seq.saturating_sub(after_seq)).unwrap_or(limit);
        let pending_limit = limit.saturating_sub(durable_count);
        let pending_offset = usize::try_from(after_seq.saturating_sub(session.durable_seq))
            .expect("a live pending cursor fits the resident suffix");
        Ok(Self {
            after_seq,
            limit,
            durable_seq: session.durable_seq,
            live_seq,
            hidden_turns: session.turn_order[claimed_index + 1..]
                .iter()
                .cloned()
                .collect(),
            pending: session
                .pending
                .iter()
                .skip(pending_offset)
                .take(pending_limit)
                .cloned()
                .collect(),
        })
    }

    pub(super) async fn read(
        self,
        kernel: &AgentKernel,
        claim: &TurnClaim,
    ) -> TurnResult<ClaimFactPage> {
        let Self {
            after_seq,
            limit,
            durable_seq,
            live_seq,
            hidden_turns,
            mut pending,
        } = self;
        let visible = |fact: &SessionFact| visible_to_claim(fact, &hidden_turns);
        if after_seq >= durable_seq {
            let through_seq = pending.last().map_or(after_seq, |fact| fact.seq());
            if !hidden_turns.is_empty() {
                pending.retain(|fact| visible(fact));
            }
            return Ok(ClaimFactPage {
                facts: pending,
                through_seq,
            });
        }

        let (page, limit) = read_facts_bounded(&kernel.inner, claim.session_id(), after_seq, limit)
            .await
            .map_err(turn_store_error)?;
        lock_state(&kernel.inner).validate_claim(claim)?;
        let scanned = page.facts.len();
        let mut through_seq = page
            .facts
            .last()
            .map_or(after_seq, SessionFact::seq)
            .min(live_seq);
        let mut facts = Vec::with_capacity(scanned);
        facts.extend(
            page.facts.into_iter().filter_map(|fact| {
                (fact.seq() <= live_seq && visible(&fact)).then(|| Arc::new(fact))
            }),
        );
        if scanned < limit && through_seq >= durable_seq && through_seq < live_seq {
            let pending_after = through_seq;
            for fact in pending
                .into_iter()
                .filter(|fact| fact.seq() > pending_after)
                .take(limit - scanned)
            {
                through_seq = fact.seq();
                if visible(&fact) {
                    facts.push(fact);
                }
            }
        }
        Ok(ClaimFactPage { facts, through_seq })
    }
}

impl AgentKernel {
    fn stable_checkpoint_tail(&self, session_id: &SessionId, target: u64) -> bool {
        let state = lock_state(&self.inner);
        state.sessions.get(session_id).is_none_or(|session| {
            session.durable_seq == target
                && session.pending.is_empty()
                && session
                    .turn_order
                    .first()
                    .is_none_or(|id| session.turns[id].claim.is_none())
        })
    }

    /// Return the captured tail even if later publications also became durable.
    pub(super) async fn flush_claim_tail(&self, claim: &TurnClaim) -> TurnResult<u64> {
        let wait = {
            let state = lock_state(&self.inner);
            let (session, _) = state.validate_claim_with_session(claim)?;
            DurabilityWait::tail(session)?
        };
        let live = wait.through_seq;
        self.wait_for_durable(wait)
            .await
            .map_err(turn_kernel_error)?;
        Ok(live)
    }

    fn started_tool_authorities(
        &self,
        claim: &TurnClaim,
        effect_id: &EffectId,
        for_start: bool,
    ) -> TurnResult<rsi_agent_turn_protocol::ToolStartAuthorities> {
        let state = lock_state(&self.inner);
        let (session, turn) = state.validate_claim_with_session(claim)?;
        if for_start {
            Self::guard_start(claim, turn)?;
        }
        let Some(ActiveEffect::Tool {
            started: true,
            source_selection,
            source_tools,
            identity,
            program_role,
            ..
        }) = turn.effects.get(effect_id)
        else {
            return Err(TurnError::Invalid(
                "Tool caller requires an exact started Tool effect".into(),
            ));
        };
        let caller = self.inner.claim_issuer.tool_caller(
            claim,
            effect_id.clone(),
            identity.clone(),
            Arc::clone(source_selection),
            source_tools.clone(),
            turn.tool_source
                .as_ref()
                .expect("started Tool retains its model source")
                .model_intent_seq,
        )?;
        // A started Program effect already pins a still-started Coordinator.
        // The turn state machine forbids parent settlement until it closes.
        let background = if for_start {
            let owner = turn.claim.as_ref().expect("validated claim has an owner");
            Some(
                owner
                    .background
                    .get_or_init(|| self.background_jobs(claim).map(Arc::new))
                    .clone()?,
            )
        } else {
            None
        };
        let program = (for_start
            && *program_role == rsi_tools_protocol::ToolProgramRole::Coordinator)
            .then(|| Arc::clone(session.program_scope.get_or_init(Default::default)));
        Ok(rsi_agent_turn_protocol::ToolStartAuthorities {
            caller,
            background,
            program,
        })
    }
}

#[async_trait]
impl TurnExecution for AgentKernel {
    fn response_policy(
        &self,
        claim: &TurnClaim,
    ) -> TurnResult<Option<rsi_agent_turn_protocol::ResponsePolicy>> {
        self.review_policy(claim)
    }

    async fn begin_review(
        &self,
        claim: &TurnClaim,
        source: &EffectId,
        reviewer: Option<rsi_agent_session_protocol::ModelSelection>,
    ) -> TurnResult<rsi_agent_session_protocol::auto_review::Checkpoint> {
        self.commit_review(claim, source, auto_review::Action::Begin(reviewer))
            .await
    }

    async fn read_review_facts(
        &self,
        claim: &TurnClaim,
        after_seq: u64,
        fact_anchor: u64,
    ) -> TurnResult<rsi_agent_session_protocol::auto_review::TranscriptPage> {
        let remaining = fact_anchor.saturating_sub(after_seq);
        let limit = usize::try_from(remaining)
            .unwrap_or(usize::MAX)
            .min(MAXIMUM_FACTS_PER_READ);
        let cut = ClaimFactRead::capture(self, claim, after_seq, limit)?;
        if fact_anchor > cut.durable_seq {
            return Err(TurnError::StaleClaim);
        }
        let ((mut page, count), _permit, _lease) = store_reads::page(
            &self.inner,
            claim.session_id(),
            limit,
            move |store, id, limit, bytes| async move {
                store.read_review_facts(&id, after_seq, limit, bytes).await
            },
        )
        .await
        .map_err(turn_store_error)?;
        lock_state(&self.inner).validate_claim(claim)?;
        if page.through_seq <= after_seq || page.through_seq - after_seq > count as u64 {
            return Err(TurnError::Invariant(
                "review page outside its requested interval".into(),
            ));
        }
        if !cut.hidden_turns.is_empty() {
            page.facts
                .retain(|fact| visible_to_claim(fact, &cut.hidden_turns));
        }
        Ok(page)
    }

    async fn finish_review(
        &self,
        claim: &TurnClaim,
        source: &EffectId,
        resolution: rsi_agent_turn_protocol::ResponseResolution,
    ) -> TurnResult<()> {
        self.commit_review(claim, source, auto_review::Action::Finish(resolution))
            .await?;
        Ok(())
    }

    async fn approval_policy(
        &self,
        claim: &TurnClaim,
        _origin: &rsi_agent_session_protocol::ToolOrigin,
    ) -> TurnResult<rsi_agent_turn_protocol::ToolApprovalPolicy> {
        use rsi_agent_session_protocol::PermissionState;
        use rsi_agent_turn_protocol::{ApprovalMode, ToolApprovalPolicy};

        if !self
            .composition(claim)?
            .domains()
            .contains(SessionPermission::DOMAIN)
        {
            return Ok(ToolApprovalPolicy::configured(claim.header()));
        }
        let state = self
            .domain_state(claim.session_id(), SessionPermission::DOMAIN)
            .await?
            .map(|(_, view)| PermissionState::from_snapshot(&view.snapshot))
            .transpose()
            .map_err(|error| TurnError::Invalid(error.to_string()))?
            .unwrap_or_default();
        lock_state(&self.inner).validate_claim(claim)?;
        let prompt = state.selection.map_or_else(
            || SessionPermission::initial_approval(claim.header()),
            |selection| selection.approval,
        );
        let mode = match prompt {
            ApprovalPromptPolicy::Never => ApprovalMode::Never,
            ApprovalPromptPolicy::Ask => ApprovalMode::Ask,
        };
        Ok(ToolApprovalPolicy {
            mode,
            rules: state.rules,
        })
    }

    async fn tool_working_directory(
        &self,
        caller: &AgentCallerAuthority,
        path: Option<&str>,
    ) -> TurnResult<rsi_agent_session_protocol::ExecutionCoordinates> {
        if caller.tool_effect_id().is_none() {
            return Err(TurnError::StaleClaim);
        }
        self.change_working_directory(caller.header(), path, Some(caller))
            .await
    }

    async fn refresh_working_directory(&self, claim: &mut TurnClaim) -> TurnResult<()> {
        let directory = {
            let state = lock_state(&self.inner);
            let (session, _) = state.validate_claim_with_session(claim)?;
            session.working_directory.clone()
        };
        let effective = self.ensure_coordinates(claim.header(), directory).await?;
        self.inner
            .claim_issuer
            .set_working_directory(claim, effective)
    }
    fn open_model_attempt(
        &self,
        claim: &TurnClaim,
        effect_id: EffectId,
        purpose: rsi_agent_session_protocol::ModelEventPurpose,
    ) -> TurnResult<Box<dyn rsi_agent_turn_protocol::ModelAttemptLease>> {
        model_live::open(self, claim, effect_id, purpose)
    }

    fn publish_controlled_work(
        &self,
        claim: &TurnClaim,
        source: rsi_agent_turn_protocol::ControlledWork,
    ) -> TurnResult<()> {
        let mut state = lock_state(&self.inner);
        state.validate_claim(claim)?;
        state.controlled_work.publish(claim, source)
    }
    fn publish_job_status(
        &self,
        claim: &TurnClaim,
        source: Weak<dyn rsi_agent_turn_protocol::TurnJobStatusSource>,
    ) -> TurnResult<()> {
        let mut state = lock_state(&self.inner);
        state.validate_claim(claim)?;
        let owner = state
            .sessions
            .get_mut(claim.session_id())
            .and_then(|session| session.turns.get_mut(claim.turn_id()))
            .and_then(|turn| turn.claim.as_mut())
            .ok_or(TurnError::StaleClaim)?;
        if owner.jobs.is_some() {
            return Err(TurnError::Invalid(
                "Jobs status source already published for claim".into(),
            ));
        }
        owner.jobs = Some(source);
        Ok(())
    }
    async fn request_step(
        &self,
        claim: &TurnClaim,
        domain: Option<&str>,
        pending: Vec<rsi_agent_session_protocol::SettledToolContext>,
        cancellation: CancellationToken,
    ) -> TurnResult<(
        rsi_agent_session_protocol::StepId,
        Option<rsi_agent_session_protocol::DomainStateView>,
    )> {
        self.capture_request_step(claim, domain, pending, cancellation)
            .await
    }
    async fn contribution_context(
        &self,
        claim: &TurnClaim,
        pending: Vec<rsi_agent_session_protocol::SettledToolContext>,
        cancellation: CancellationToken,
    ) -> TurnResult<rsi_agent_composition_protocol::ContributionContext> {
        self.capture_contribution_context(claim, pending, cancellation, None)
            .await
    }
    async fn tool_history(
        &self,
        caller: &AgentCallerAuthority,
        cancellation: CancellationToken,
    ) -> TurnResult<rsi_agent_composition_protocol::CapturedFactHistory> {
        if caller.tool_effect_id().is_none() || cancellation.is_cancelled() {
            return Err(TurnError::StaleClaim);
        }
        self.validate_agent_caller(caller)?;
        let marks = self
            .inner
            .store
            .read_watermarks(caller.session_id())
            .await
            .map_err(turn_store_error)?;
        self.validate_agent_caller(caller)?;
        if cancellation.is_cancelled() {
            return Err(TurnError::StaleClaim);
        }
        let through = marks.durable_fact_seq;
        Ok(rsi_agent_composition_protocol::CapturedFactHistory {
            through_seq: through,
            facts: captured_history::capture(self, caller.session_id(), through, cancellation),
        })
    }
    async fn tool_policy_context(
        &self,
        claim: &TurnClaim,
        origin: &rsi_agent_session_protocol::ToolOrigin,
        cancellation: CancellationToken,
    ) -> TurnResult<rsi_agent_composition_protocol::ContributionContext> {
        self.capture_contribution_context(claim, Vec::new(), cancellation, Some(origin))
            .await
    }
    async fn park_human_wait(
        &self,
        claim: &TurnClaim,
        executor: rsi_tools_protocol::ToolLaneParkingAuthority,
    ) -> TurnResult<Box<dyn rsi_agent_turn_protocol::HumanWait>> {
        self.park_human(claim, executor).await
    }
    fn register(&self, executor_id: String) -> TurnResult<ExecutorLease> {
        self.register_executor_internal(executor_id, None)
    }

    fn register_with_lanes(
        &self,
        executor_id: String,
        maximum_active_turns: usize,
    ) -> TurnResult<ExecutorLease> {
        if maximum_active_turns == 0 {
            return Err(TurnError::Invalid(
                "maximum_active_turns must be at least 1".into(),
            ));
        }
        self.register_executor_internal(executor_id, Some(maximum_active_turns))
    }

    #[allow(clippy::too_many_lines)] // Select and seal the exact Turn, executor lane and execution tuple under one state cut.
    async fn claim(
        &self,
        executor_id: &str,
        cancellation: CancellationToken,
    ) -> TurnResult<Option<TurnClaim>> {
        loop {
            // Create the waiter before inspecting the queue so a notification
            // between the empty-queue check and `select!` is still observed.
            let claim_changed = self.inner.claim_changed.notified();
            {
                let mut state = lock_state(&self.inner);
                let registration_id = state
                    .executors
                    .get(executor_id)
                    .copied()
                    .ok_or(TurnError::StaleClaim)?;
                let candidates = state.claim_queue.len();
                for _ in 0..candidates {
                    let Some((session_id, turn_id)) = state.claim_queue.front().cloned() else {
                        break;
                    };
                    let claimable = state.sessions.get(&session_id).is_some_and(|session| {
                        session.permanent_flush_error.is_none()
                            && session.oldest_claimable() == Some(&turn_id)
                            && session
                                .turns
                                .get(&turn_id)
                                .is_some_and(|turn| turn.claim.is_none())
                    });
                    if !claimable {
                        state.claim_queue.pop_front();
                        state.queued.remove(&(session_id, turn_id));
                        continue;
                    }
                    let claim_id = state
                        .next_claim
                        .checked_add(1)
                        .ok_or_else(|| TurnError::Invariant("claim identity exhausted".into()))?;
                    let session = &state.sessions[&session_id];
                    let live_seq = session.live_seq().map_err(turn_kernel_error)?;
                    let turn = &session.turns[&turn_id];
                    let claim = self.inner.claim_issuer.issue(
                        executor_id.into(),
                        claim_id,
                        session_id.clone(),
                        turn_id.clone(),
                        session.header.clone(),
                        turn.accepted_at_ms,
                        turn.accepted_seq,
                        live_seq,
                    );
                    let claim = rsi_counters::observe!(
                        Verification,
                        self.inner.claim_issuer.bind_execution(
                            claim,
                            turn.execution.as_ref(),
                            session.workspace_environment.clone(),
                            // A mailbox wake commits Step start and all claims atomically.
                            turn.activation_id.is_some()
                                && turn.accepted_seq.checked_add(2) == Some(live_seq),
                        )
                    );
                    let claim = match claim {
                        Ok(claim) => claim,
                        Err(error) => {
                            // A broken binding is a Session failure, not an executor failure.
                            let session = state.sessions.get_mut(&session_id).unwrap();
                            session.permanent_flush_error =
                                Some(format!("claim issuance quarantined Session: {error}"));
                            session.flush_status.send_replace(FlushStatus {
                                durable_seq: session.durable_seq,
                                permanent_error: session.permanent_flush_error.clone(),
                            });
                            for turn in session.turns.values_mut() {
                                turn.prepared_lane.take();
                            }
                            state.claim_queue.pop_front();
                            state.queued.remove(&(session_id, turn_id));
                            continue;
                        }
                    };
                    let prepared_lane = state
                        .sessions
                        .get_mut(&session_id)
                        .unwrap()
                        .turns
                        .get_mut(&turn_id)
                        .unwrap()
                        .prepared_lane
                        .take();
                    let tree_lane = if let Some(lane) = prepared_lane {
                        lane
                    } else {
                        let root = state.sessions[&session_id].header.agent_root_id().clone();
                        let pool = ready::tree_pool(&mut state, &root);
                        rsi_counters::observe!(Budgets);
                        let Ok(permit) = Arc::clone(&pool).try_acquire_owned() else {
                            state.claim_queue.pop_front();
                            state.claim_queue.push_back((session_id, turn_id));
                            continue;
                        };
                        Arc::new(TreeClaimLane {
                            pool,
                            permit: Mutex::new(Some(permit)),
                        })
                    };
                    state.claim_queue.pop_front();
                    state.queued.remove(&(session_id.clone(), turn_id.clone()));
                    state.next_claim = claim_id;
                    let session = state
                        .sessions
                        .get_mut(&session_id)
                        .expect("claimable session was observed");
                    let turn = session
                        .turns
                        .get_mut(&turn_id)
                        .expect("claimable turn was observed");
                    turn.claim = Some(ClaimOwner {
                        background: std::sync::OnceLock::default(),
                        jobs: None,
                        mutations: Arc::default(),
                        identity: claim.identity().clone(),
                        registration: registration_id,
                        tree_lane,
                    });
                    return Ok(Some(claim));
                }
                if !state.accepting {
                    return Ok(None);
                }
                self.activate_one_ready_message(&cancellation)?;
            }
            tokio::select! {
                () = claim_changed => {}
                () = tokio::time::sleep(READY_SCHEDULER_FALLBACK_INTERVAL) => {}
                () = cancellation.cancelled() => return Ok(None),
                () = self.inner.stop_worker.cancelled() => return Ok(None),
            }
        }
    }

    async fn prepare_composition(
        &self,
        claim: &TurnClaim,
    ) -> TurnResult<Option<Box<dyn rsi_agent_turn_protocol::PreparedCompositionUpdate>>> {
        let cancellation = self.cancellation(claim)?.child_token();
        let _cancel = cancellation.clone().drop_guard();
        let result = tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(TurnError::Cancelled),
            result = tokio::time::timeout(generations::PREPARATION_BUDGET, self.prepare_generation(claim, &cancellation)) => {
                if let Ok(result) = result {
                    result
                } else {
                    let mut state = lock_state(&self.inner);
                    state.validate_claim(claim)?;
                    state.sessions.get_mut(claim.session_id()).expect("validated Session")
                        .generation_deferred_turn = Some(claim.turn_id().clone());
                    Err(TurnError::Composition("plugin preparation exceeded 30 seconds; retrying next Turn".into()))
                }
            }
        };
        if let Err(TurnError::Composition(reason)) = &result {
            // Retirement can invalidate diagnostic publication after preparation
            // settles. Preserve the original candidate rejection.
            let _ = self.reject_composition(claim, reason);
        }
        result
    }

    fn set_composition_rebuilding(&self, claim: &TurnClaim, rebuilding: bool) -> TurnResult<()> {
        let mut state = lock_state(&self.inner);
        state.validate_claim(claim)?;
        let session = state
            .sessions
            .get_mut(claim.session_id())
            .expect("validated Session");
        if session.generation_rebuilding == rebuilding {
            return Ok(());
        }
        session.generation_rebuilding = rebuilding;
        drop(state);
        self.inner
            .session_changes
            .runtime_changed(claim.session_id());
        Ok(())
    }
    fn reject_composition(&self, claim: &TurnClaim, reason: &str) -> TurnResult<()> {
        let mut state = lock_state(&self.inner);
        state.validate_claim(claim)?;
        let session = state
            .sessions
            .get_mut(claim.session_id())
            .expect("validated Session");
        if let Some(attempt) = &mut session.generation_attempt
            && attempt.turn_id == *claim.turn_id()
        {
            attempt.rejected = true;
        }
        let rejection = &mut session.generation_rejection;
        let reason = bounded_diagnostic(reason);
        if rejection.as_ref() == Some(&reason) {
            return Ok(());
        }
        *rejection = Some(reason);
        drop(state);
        self.inner
            .session_changes
            .runtime_changed(claim.session_id());
        Ok(())
    }

    fn composition(&self, claim: &TurnClaim) -> TurnResult<AgentCompositionPin> {
        let (composition, output) = {
            let state = lock_state(&self.inner);
            let (session, turn) = state.validate_claim_with_session(claim)?;
            if let Some(composition) = &turn.claim_composition {
                return Ok(composition.clone());
            }
            (session.composition.clone(), turn.output_contract.clone())
        };
        // Provider catalog callbacks and schema construction must not hold the global lock.
        let composition = super::generations::narrow(claim, composition, output)?;
        let mut state = lock_state(&self.inner);
        state.validate_claim(claim)?;
        let turn = state
            .sessions
            .get_mut(claim.session_id())
            .and_then(|session| session.turns.get_mut(claim.turn_id()))
            .ok_or(TurnError::StaleClaim)?;
        // A concurrent reader may have installed the one retained reporting runtime.
        Ok(turn.claim_composition.get_or_insert(composition).clone())
    }

    fn agent_caller(&self, claim: &TurnClaim) -> TurnResult<AgentCallerAuthority> {
        let state = lock_state(&self.inner);
        state.validate_claim(claim)?;
        self.inner.claim_issuer.agent_caller(claim)
    }

    fn tool_caller(
        &self,
        claim: &TurnClaim,
        effect_id: &EffectId,
    ) -> TurnResult<AgentCallerAuthority> {
        self.started_tool_authorities(claim, effect_id, false)
            .map(|authorities| authorities.caller)
    }

    fn tool_start_authorities(
        &self,
        claim: &TurnClaim,
        effect_id: &EffectId,
    ) -> TurnResult<rsi_agent_turn_protocol::ToolStartAuthorities> {
        self.started_tool_authorities(claim, effect_id, true)
    }

    async fn tool_settlement_domains(
        &self,
        claim: &TurnClaim,
        effect_id: &EffectId,
    ) -> TurnResult<Vec<rsi_agent_session_protocol::DomainStateView>> {
        self.tool_caller(claim, effect_id)?;
        let domains = self.domain_states(claim.session_id()).await?;
        self.tool_caller(claim, effect_id)?;
        Ok(domains)
    }

    async fn open_fork_history(
        &self,
        claim: &TurnClaim,
    ) -> TurnResult<Arc<dyn rsi_agent_turn_protocol::ForkHistoryReader>> {
        fork_history::open(self, claim, false)
            .await?
            .ok_or(TurnError::StaleClaim)
    }

    #[allow(clippy::too_many_lines)] // Safe-boundary entry atomically binds ordered messages, context, and one new Step.
    async fn claim_pending_step_messages(&self, claim: &TurnClaim) -> TurnResult<usize> {
        let key = {
            let state = lock_state(&self.inner);
            let (session, turn) = state.validate_claim_with_session(claim)?;
            if turn.activation_id.is_none() {
                return Ok(0);
            }
            Arc::clone(&session.submission_key)
        };
        let mut admission = self
            .inner
            .submission_admission
            .acquire_resident(key)
            .await?;
        let drained = admission.steps_drained(claim.session_id());
        if *drained {
            return Ok(0);
        }
        let scan =
            read_mailbox_selection(&self.inner, claim.session_id(), MailboxSelection::Step).await?;
        let pending = scan.pending;
        if pending.is_empty() {
            *drained = true;
            return Ok(0);
        }
        self.flush_claim_tail(claim).await?;
        let (expected_fact_seq, activation_id, current_step, original) = {
            let state = lock_state(&self.inner);
            let (session, turn) = state.validate_claim_with_session(claim)?;
            if turn_is_ending(turn) || turn.cancel_requested {
                return Ok(0);
            }
            (
                session.durable_seq,
                turn.activation_id.clone().ok_or_else(|| {
                    TurnError::Invalid(
                        "next-Step Agent message requires an activation-owned Turn".into(),
                    )
                })?,
                turn.current_step.clone().ok_or_else(|| {
                    TurnError::Invariant(
                        "activation-owned Turn has no open Step at a safe boundary".into(),
                    )
                })?,
                clone_turn_control(turn),
            )
        };
        let next_step =
            rsi_agent_session_protocol::StepId::message(pending[0].accepted_control_seq);
        let mut bodies = Vec::new();
        if let Some(source) = original
            .tool_source
            .as_ref()
            .and_then(|source| source.pending_source())
        {
            bodies.push(SessionFactBody::ToolCallsSuperseded {
                turn_id: claim.turn_id().clone(),
                source_model_effect_id: source.clone(),
            });
        }
        bodies.extend([
            SessionFactBody::StepEnded {
                turn_id: claim.turn_id().clone(),
                step_id: current_step,
                outcome: StepOutcome::Completed,
            },
            SessionFactBody::StepStarted {
                turn_id: claim.turn_id().clone(),
                step_id: next_step.clone(),
            },
        ]);
        let input_fact_offset = bodies.len();
        let timestamp_ms = self.inner.clock.now_ms().max(1);
        let facts = bodies
            .into_iter()
            .enumerate()
            .map(|(offset, body)| {
                SessionFact::new(
                    expected_fact_seq
                        .checked_add(
                            u64::try_from(offset)
                                .map_err(|_| {
                                    TurnError::Invariant("Fact offset exceeds u64".into())
                                })?
                                .checked_add(1)
                                .ok_or_else(|| {
                                    TurnError::Invariant("Fact offset exhausted".into())
                                })?,
                        )
                        .ok_or_else(|| TurnError::Invariant("Fact sequence exhausted".into()))?,
                    timestamp_ms,
                    body,
                )
                .map_err(|error| TurnError::Invalid(error.to_string()))
            })
            .collect::<TurnResult<Vec<_>>>()?;
        let mut staged = original;
        for fact in &facts {
            apply_executor_body(&mut staged, fact.body(), fact.seq())?;
        }
        let first_input_seq = expected_fact_seq
            .checked_add(input_fact_offset as u64 + 1)
            .ok_or_else(|| TurnError::Invariant("Fact sequence exhausted".into()))?;
        let final_fact_seq = first_input_seq
            .checked_add(pending.len() as u64 - 1)
            .ok_or_else(|| TurnError::Invariant("Fact sequence exhausted".into()))?;
        for (seq, input) in (first_input_seq..=final_fact_seq).zip(&pending) {
            super::turn_state::apply_claimed_input(
                &mut staged,
                &next_step,
                seq,
                input.source_kind == rsi_agent_session_protocol::AgentMessageSourceKind::Human,
            )?;
        }
        let controls = pending
            .iter()
            .enumerate()
            .map(|(offset, entry)| {
                let control_offset = u64::try_from(offset)
                    .map_err(|_| TurnError::Invariant("control offset exceeds u64".into()))?;
                let control_offset = control_offset
                    .checked_add(1)
                    .ok_or_else(|| TurnError::Invariant("control offset exhausted".into()))?;
                AgentControlRecord::new(
                    scan.durable_control_seq
                        .checked_add(control_offset)
                        .ok_or_else(|| TurnError::Invariant("control sequence exhausted".into()))?,
                    timestamp_ms,
                    AgentControlRecordBody::MessageClaimed {
                        message_id: entry.message_id.clone(),
                        activation_id: activation_id.clone(),
                        turn_id: claim.turn_id().clone(),
                        step_id: next_step.clone(),
                        claimed_fact_seq: first_input_seq + offset as u64,
                    },
                )
                .map_err(|error| TurnError::Invalid(error.to_string()))
            })
            .collect::<TurnResult<Vec<_>>>()?;
        let facts = facts.into_iter().map(Arc::new).collect::<Vec<_>>();
        self.inner
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: claim.session_id().clone(),
                    expected_fact_seq,
                    expected_control_seq: scan.durable_control_seq,
                    header: None,
                    facts: facts.clone(),
                    controls,
                }],
                required_active_activations: Vec::new(),
                quiescent_descendants_of: None,
            })
            .await
            .map_err(turn_store_error)?;
        {
            let mut state = lock_state(&self.inner);
            state.validate_claim(claim)?;
            let session = state
                .sessions
                .get_mut(claim.session_id())
                .expect("validated claim session exists");
            if session.durable_seq != expected_fact_seq || !session.pending.is_empty() {
                return Err(TurnError::Invariant(
                    "resident session changed across next-Step message commit".into(),
                ));
            }
            let turn = session
                .turns
                .get_mut(claim.turn_id())
                .expect("validated claim turn exists");
            install_staged_turn(turn, staged);
            session.durable_seq = final_fact_seq;
            session.flush_status.send_replace(FlushStatus {
                durable_seq: session.durable_seq,
                permanent_error: session.permanent_flush_error.clone(),
            });
            publish_live_watermarks(session);
        }
        *drained = true;
        Ok(pending.len())
    }

    async fn close_current_step(&self, claim: &TurnClaim, outcome: &TurnOutcome) -> TurnResult<()> {
        let step_id = {
            let state = lock_state(&self.inner);
            state.validate_claim(claim)?.current_step.clone()
        };
        let Some(step_id) = step_id else {
            return Ok(());
        };
        let step_outcome = if matches!(outcome, TurnOutcome::Completed) {
            StepOutcome::Completed
        } else {
            StepOutcome::Stopped {
                reason: bounded_diagnostic(&format!("Turn ended with {outcome:?}")),
            }
        };
        let mut bodies = vec![SessionFactBody::StepEnded {
            turn_id: claim.turn_id().clone(),
            step_id,
            outcome: step_outcome,
        }];
        loop {
            match self.publish(claim, bodies).await? {
                PublishAttempt::Published(_) => return Ok(()),
                PublishAttempt::FlushRequired { unpublished } => {
                    self.flush_claim_tail(claim).await?;
                    bodies = unpublished;
                }
            }
        }
    }

    async fn finish_turn(
        &self,
        claim: &TurnClaim,
        outcome: &TurnOutcome,
    ) -> TurnResult<rsi_agent_turn_protocol::TurnEnding> {
        if let Some(ending) = self.finish_activation_claim(claim, outcome).await? {
            return Ok(ending);
        }
        self.finish_direct_claim(claim, outcome).await
    }

    async fn read_facts(
        &self,
        claim: &TurnClaim,
        after_seq: u64,
        limit: usize,
    ) -> TurnResult<ClaimFactPage> {
        ClaimFactRead::capture(self, claim, after_seq, limit)?
            .read(self, claim)
            .await
    }

    async fn checkpoint_target<'a>(
        &'a self,
        claim: &'a TurnClaim,
        after_seq: u64,
        minimum: rsi_agent_turn_protocol::CheckpointMinimum,
    ) -> TurnResult<Option<rsi_agent_turn_protocol::CheckpointTarget<'a>>> {
        self.validate_issued_claim(claim)?;
        let Some(target) = self
            .inner
            .store
            .checkpoint_target(
                claim.session_id(),
                claim.turn_id(),
                after_seq,
                minimum.facts,
                minimum.bytes,
            )
            .await
            .map_err(turn_store_error)?
        else {
            return Ok(None);
        };
        if !self.stable_checkpoint_tail(claim.session_id(), target) {
            return Ok(None);
        }
        Ok(Some(
            self.inner
                .claim_issuer
                .checkpoint_target(claim.session_id(), target),
        ))
    }

    async fn read_checkpoint_facts(
        &self,
        target: &rsi_agent_turn_protocol::CheckpointTarget<'_>,
        after_seq: u64,
    ) -> TurnResult<Option<Vec<Arc<SessionFact>>>> {
        let id = rsi_counters::observe!(
            Verification,
            self.inner.claim_issuer.checkpoint_session(target)
        )?;
        if after_seq >= target.durable_seq()
            || !self.stable_checkpoint_tail(id, target.durable_seq())
        {
            return Ok(None);
        }
        let (page, _) = read_facts_bounded(&self.inner, id, after_seq, MAXIMUM_FACTS_PER_READ)
            .await
            .map_err(turn_store_error)?;
        if page.durable_seq != target.durable_seq() {
            return Ok(None);
        }
        Ok(Some(page.facts.into_iter().map(Arc::new).collect()))
    }

    async fn open_checkpoint_fork_history(
        &self,
        claim: &TurnClaim,
    ) -> TurnResult<Option<Arc<dyn rsi_agent_turn_protocol::ForkHistoryReader>>> {
        fork_history::open(self, claim, true).await
    }

    async fn read_context_checkpoint(
        &self,
        session_id: &SessionId,
        reservation: rsi_api_protocol::ByteAdmission,
    ) -> TurnResult<Option<ContextCheckpoint>> {
        use rsi_api_protocol::ApiError;
        use tokio::sync::TryAcquireError;

        let store = self.inner.store.clone();
        let lease = match store.prepare_session(session_id).await {
            Ok(lease) => lease,
            Err(StoreError::NotFound(_)) => return Ok(None),
            Err(error) => return Err(turn_store_error(error)),
        };
        let id = session_id.clone();
        let global = self.inner.store_read_admission.clone();
        let checkpoint = tokio::spawn(async move {
            let _lease = lease;
            // ByteAdmission is FnOnce. Keep its single permit or refusal here
            // until the Store finishes, independently of the waiting caller.
            let outcome = Arc::new(std::sync::OnceLock::new());
            let worker = Arc::clone(&outcome);
            let admission = rsi_api_protocol::ByteAdmission::new(move |bytes| {
                let permits = u32::try_from(bytes).expect("bounded checkpoint bytes");
                rsi_counters::observe!(Budgets);
                match worker.get_or_init(|| global.try_acquire_many_owned(permits)) {
                    Ok(_) => reservation.reserve(bytes),
                    Err(TryAcquireError::Closed) => Err(ApiError::Unavailable),
                    Err(TryAcquireError::NoPermits) => Err(ApiError::Capacity),
                }
            });
            let result = store.read_context_checkpoint(&id, admission).await;
            match (result, outcome.get()) {
                (Ok(checkpoint), _) => Ok(checkpoint),
                (Err(_), Some(Err(TryAcquireError::Closed))) => Err(TurnError::Store(
                    "Kernel Store-read admission closed".into(),
                )),
                (Err(StoreError::NotFound(_)), _)
                | (Err(StoreError::ReadCapacity), Some(Err(TryAcquireError::NoPermits))) => {
                    Ok(None)
                }
                (Err(error), _) => Err(turn_store_error(error)),
            }
        })
        .await
        .map_err(|error| {
            TurnError::Invariant(format!("checkpoint read worker failed: {error}"))
        })??;
        Ok(checkpoint.map(|checkpoint| ContextCheckpoint {
            header_fingerprint: checkpoint.header_fingerprint,
            through_seq: checkpoint.through_seq,
            bytes: checkpoint.bytes,
        }))
    }

    async fn write_context_checkpoint(
        &self,
        claim: &TurnClaim,
        checkpoint: ContextCheckpoint,
    ) -> TurnResult<bool> {
        self.validate_issued_claim(claim)?;
        let expected_fingerprint = claim.header().fingerprint();
        if rsi_counters::observe!(
            Verification,
            checkpoint.header_fingerprint != expected_fingerprint
        ) {
            return Err(TurnError::Invalid(
                "checkpoint header fingerprint changed session identity".into(),
            ));
        }
        if rsi_counters::observe!(
            Budgets,
            checkpoint.bytes.len() > self.inner.limits.maximum_store_read_bytes
        ) {
            return Ok(false);
        }
        {
            let state = lock_state(&self.inner);
            if let Some(session) = state.sessions.get(claim.session_id())
                && (!rsi_counters::observe!(Verification, claim.shares_header(&session.header))
                    || session.durable_seq != checkpoint.through_seq
                    || session.live_seq().map_err(turn_kernel_error)? != checkpoint.through_seq)
            {
                return Ok(false);
            }
        }
        if read_stored_outcome(&self.inner, claim.session_id(), claim.turn_id())
            .await?
            .is_none()
        {
            return Ok(false);
        }
        let write = WriteContextCheckpoint {
            session_id: claim.session_id().clone(),
            expected_durable_seq: checkpoint.through_seq,
            checkpoint: StoredContextCheckpoint {
                header_fingerprint: checkpoint.header_fingerprint,
                through_seq: checkpoint.through_seq,
                bytes: checkpoint.bytes,
            },
        };
        match self.inner.store.write_context_checkpoint(write).await {
            Ok(()) => Ok(true),
            Err(StoreError::Conflict { .. }) => Ok(false),
            Err(error) => Err(turn_store_error(error)),
        }
    }

    async fn commit_domains(
        &self,
        claim: &TurnClaim,
        mutation: rsi_agent_turn_protocol::DomainMutation,
    ) -> TurnResult<rsi_agent_turn_protocol::DomainPublication> {
        self.commit_turn_domains(claim, mutation, None).await
    }

    async fn commit_tool_domains(
        &self,
        caller: &AgentCallerAuthority,
        mutation: rsi_agent_turn_protocol::DomainMutation,
    ) -> TurnResult<rsi_agent_turn_protocol::DomainMutationReceipt> {
        if !mutation.facts.is_empty() {
            return Err(TurnError::Invalid(
                "started-Tool domain mutations cannot append executor Facts".into(),
            ));
        }
        self.commit_turn_domains(caller.claim(), mutation, Some(caller))
            .await
            .map(|publication| publication.receipt)
    }

    async fn publish(
        &self,
        claim: &TurnClaim,
        mut bodies: Vec<SessionFactBody>,
    ) -> TurnResult<PublishAttempt> {
        rsi_counters::observe!(Budgets);
        if bodies.is_empty() || bodies.len() > MAXIMUM_STORE_BATCH_FACTS {
            return Err(TurnError::Invalid(
                "Fact publication batch is empty or too large".into(),
            ));
        }
        let terminal_publication = bodies
            .iter()
            .any(|body| matches!(body, SessionFactBody::TurnTerminal { .. }));
        let key = {
            let state = lock_state(&self.inner);
            let (session, turn) = state.validate_claim_with_session(claim)?;
            validate_publication_gate(turn, terminal_publication)?;
            if terminal_publication && turn.activation_id.is_some() {
                return Err(TurnError::Invalid(
                    "activation terminal requires finish_turn".into(),
                ));
            }
            Arc::clone(&session.submission_key)
        };
        validate_executor_fact_ownership(&bodies)?;
        for body in &bodies {
            evidence::validate_references(
                self.inner.store.as_ref(),
                &self.inner.evidence_cache,
                claim.session_id(),
                body,
            )
            .await?;
        }
        let _terminal_drain = if terminal_publication {
            Some(self.drain_agent_mutations(claim).await?)
        } else {
            None
        };
        let deadline = Instant::now() + DURABILITY_WAIT_TIMEOUT;
        loop {
            // notify_waiters observes creation even if the first poll follows a flush.
            let process_capacity_changed = self.inner.process_pending_changed.notified();
            let admission = self
                .inner
                .submission_admission
                .acquire_resident(Arc::clone(&key))
                .await?;
            validate_model_identities(self, claim, &bodies).await?;
            let attempted = try_publish_once(self, claim, bodies, terminal_publication)?;
            drop(admission);
            match attempted {
                PublishAdmission::Complete(result) => return Ok(result),
                PublishAdmission::ProcessPressure(unpublished) => {
                    bodies = unpublished;
                    self.inner.flush_requested.notify_one();
                    tokio::select! {
                        () = process_capacity_changed => {}
                        () = self.inner.stop_worker.cancelled() => {
                            return Err(TurnError::ShuttingDown);
                        }
                        () = tokio::time::sleep_until(deadline) => {
                            return Err(TurnError::Capacity);
                        }
                    }
                }
            }
        }
    }

    async fn flush(&self, claim: &TurnClaim, through_seq: u64) -> TurnResult<u64> {
        let wait = {
            let state = lock_state(&self.inner);
            let (session, _) = state.validate_claim_with_session(claim)?;
            let live_seq = session.live_seq().map_err(turn_kernel_error)?;
            if rsi_counters::observe!(Verification, through_seq == 0 || through_seq > live_seq) {
                return Err(TurnError::Invalid(
                    "flush target is zero or exceeds the live tail".into(),
                ));
            }
            DurabilityWait::new(session, through_seq)
        };
        self.wait_for_durable(wait).await.map_err(turn_kernel_error)
    }

    fn cancellation(&self, claim: &TurnClaim) -> TurnResult<CancellationToken> {
        let state = lock_state(&self.inner);
        let turn = state.validate_claim(claim)?;
        Ok(turn.cancellation().clone())
    }

    fn release(&self, claim: &TurnClaim) -> TurnResult<()> {
        let mut state = lock_state(&self.inner);
        state.validate_claim(claim)?;
        let turn = state
            .sessions
            .get_mut(claim.session_id())
            .expect("validated claim session exists")
            .turns
            .get_mut(claim.turn_id())
            .expect("validated claim turn exists");
        if super::turn_state::retire_claim(turn) {
            enqueue(
                &mut state,
                claim.session_id().clone(),
                claim.turn_id().clone(),
            );
        }
        drop(state);
        self.inner.claim_changed.notify_waiters();
        Ok(())
    }
}

fn turn_is_ending(turn: &TurnControl) -> bool {
    turn.claim
        .as_ref()
        .is_some_and(|claim| claim.mutations.is_ending())
}

fn validate_publication_gate(turn: &TurnControl, terminal_publication: bool) -> TurnResult<()> {
    if !terminal_publication && turn_is_ending(turn) {
        return Err(TurnError::Invalid("Turn is finishing".into()));
    }
    Ok(())
}

pub(super) enum PublishAdmission {
    Complete(PublishAttempt),
    ProcessPressure(Vec<SessionFactBody>),
}

pub(super) struct StagedExecutionFacts {
    pub(super) turn: TurnControl,
    pub(super) facts: Vec<SessionFact>,
    pub(super) bytes: usize,
}

pub(super) fn stage_execution_facts(
    kernel: &AgentKernel,
    claim: &TurnClaim,
    mut turn: TurnControl,
    base_seq: u64,
    bodies: Vec<SessionFactBody>,
) -> TurnResult<StagedExecutionFacts> {
    let mut facts = Vec::with_capacity(bodies.len());
    let mut bytes = 0_usize;
    let mut next_seq = base_seq;
    for body in bodies {
        if body.turn_id() != Some(claim.turn_id()) {
            return Err(TurnError::Invalid(
                "executor Fact changed the claimed turn identity".into(),
            ));
        }
        let body = canonicalize_terminal(body, turn.cancel_requested);
        let fact = stage_next_fact(kernel, claim, &mut turn, next_seq, body)?;
        next_seq = fact.seq();
        bytes = bytes
            .checked_add(fact.encoded_len())
            .ok_or_else(|| TurnError::Invalid("Fact bytes overflowed".into()))?;
        facts.push(fact);
    }
    Ok(StagedExecutionFacts { turn, facts, bytes })
}

pub(super) fn stage_next_fact(
    kernel: &AgentKernel,
    claim: &TurnClaim,
    turn: &mut TurnControl,
    after: u64,
    body: SessionFactBody,
) -> TurnResult<SessionFact> {
    let seq = after
        .checked_add(1)
        .ok_or_else(|| TurnError::Invariant("Fact sequence exhausted".into()))?;
    stage_executor_body(kernel, claim, turn, &body, seq)?;
    SessionFact::new(seq, kernel.inner.clock.now_ms().max(1), body)
        .map_err(|error| TurnError::Invalid(error.to_string()))
}

pub(super) fn stage_executor_body(
    kernel: &AgentKernel,
    claim: &TurnClaim,
    turn: &mut TurnControl,
    body: &SessionFactBody,
    seq: u64,
) -> TurnResult<()> {
    validate_intent_price(claim.header(), body)?;
    if matches!(
        body,
        SessionFactBody::ToolIntent { .. } | SessionFactBody::ToolStarted { .. }
    ) {
        AgentKernel::guard_start(claim, turn)?;
    }
    if turn.claim_composition.is_none()
        && matches!(
            body,
            SessionFactBody::ToolIntent { .. } | SessionFactBody::ToolRejected { .. }
        )
    {
        turn.claim_composition = Some(kernel.composition(claim)?);
    }
    validate_tool_admission(claim.header(), turn, body, turn.claim_composition.as_ref())?;
    super::structured::validate_conclusion(claim.header(), turn, body)?;
    apply_executor_body(turn, body, seq)?;
    if let SessionFactBody::ToolResult {
        conclusion: Some(conclusion),
        ..
    } = body
    {
        turn.conclusion = Some((seq, conclusion.clone()));
    }
    Ok(())
}

pub(super) fn validate_executor_fact_ownership(bodies: &[SessionFactBody]) -> TurnResult<()> {
    if bodies
        .iter()
        .any(|body| matches!(body, SessionFactBody::ToolCallsSuperseded { .. }))
    {
        return Err(TurnError::Invalid(
            "Tool supersession is owned by Kernel message entry".into(),
        ));
    }
    Ok(())
}

// The caller holds Session submission admission through validation and publication.
// Pending intents stay resident until their Store commit, so checking them before
// the durable index covers a concurrent flush without retaining the Turn history.
async fn validate_model_identities(
    kernel: &AgentKernel,
    claim: &TurnClaim,
    bodies: &[SessionFactBody],
) -> TurnResult<()> {
    let reused = || TurnError::Invalid("model effect identity was reused within a Turn".into());
    let mut intents = bodies.iter().filter_map(|body| match body {
        SessionFactBody::ModelIntent { effect_id, .. } => Some(effect_id),
        _ => None,
    });
    let Some(first) = intents.next() else {
        return Ok(());
    };
    let mut rest = BTreeSet::new();
    if intents.any(|id| id == first || !rest.insert(id)) {
        return Err(reused());
    }
    {
        let state = lock_state(&kernel.inner);
        let (session, turn) = state.validate_claim_with_session(claim)?;
        let Some(first_seq) = turn.first_model_intent_seq else {
            return Ok(());
        };
        if session.pending.iter().any(|fact| {
            matches!(fact.body(), SessionFactBody::ModelIntent { turn_id, effect_id, .. }
            if turn_id == claim.turn_id() && (effect_id == first || rest.contains(effect_id)))
        }) {
            return Err(reused());
        }
        if first_seq > session.durable_seq {
            return Ok(());
        }
    }
    for effect in std::iter::once(first).chain(rest) {
        if kernel
            .inner
            .store
            .contains_model_intent(claim.session_id(), claim.turn_id(), effect)
            .await
            .map_err(turn_store_error)?
        {
            return Err(reused());
        }
    }
    Ok(())
}

fn try_publish_once(
    kernel: &AgentKernel,
    claim: &TurnClaim,
    bodies: Vec<SessionFactBody>,
    terminal_publication: bool,
) -> TurnResult<PublishAdmission> {
    let (original, base_seq) = {
        let state = lock_state(&kernel.inner);
        let (session, original) = state.validate_claim_with_session(claim)?;
        validate_publication_gate(original, terminal_publication)?;
        if !state.accepting {
            return Err(TurnError::ShuttingDown);
        }
        if let Some(error) = &session.permanent_flush_error {
            return Err(TurnError::Flush(error.clone()));
        }
        (
            clone_turn_control(original),
            session.live_seq().map_err(turn_kernel_error)?,
        )
    };
    let StagedExecutionFacts {
        turn: staged,
        facts,
        bytes: added_bytes,
    } = stage_execution_facts(kernel, claim, original, base_seq, bodies)?;
    let mut state = lock_state(&kernel.inner);
    let turn = state.validate_claim(claim)?;
    validate_publication_gate(turn, terminal_publication)?;
    if !state.accepting {
        return Err(TurnError::ShuttingDown);
    }
    let session = state
        .sessions
        .get_mut(claim.session_id())
        .expect("validated claim session exists");
    if let Some(error) = &session.permanent_flush_error {
        return Err(TurnError::Flush(error.clone()));
    }
    if session.live_seq().map_err(turn_kernel_error)? != base_seq {
        return Err(TurnError::Invariant(
            "publication tail changed while Session admission was held".into(),
        ));
    }
    let projected_pending_bytes = session
        .pending_bytes
        .checked_add(added_bytes)
        .ok_or_else(|| TurnError::Invariant("pending Fact bytes overflowed".into()))?;
    let pending_limit =
        MAXIMUM_PENDING_FACT_BYTES.min(kernel.inner.limits.maximum_process_pending_fact_bytes);
    if rsi_counters::observe!(Budgets, added_bytes > pending_limit) {
        return Err(TurnError::Invalid(
            "Fact publication batch exceeds an empty pending-byte budget".into(),
        ));
    }
    if rsi_counters::observe!(Budgets, projected_pending_bytes > pending_limit) {
        return Ok(PublishAdmission::Complete(PublishAttempt::FlushRequired {
            unpublished: facts.into_iter().map(SessionFact::into_body).collect(),
        }));
    }
    if !reserve_pending(&kernel.inner, added_bytes) {
        return Ok(PublishAdmission::ProcessPressure(
            facts.into_iter().map(SessionFact::into_body).collect(),
        ));
    }
    rsi_counters::observe!(Verification);
    let receipt = kernel
        .inner
        .claim_issuer
        .published(claim, facts.into_iter().map(Arc::new).collect())
        .expect("this Kernel owns the validated issuance");
    let facts = receipt.facts();
    install_staged_turn(
        session
            .turns
            .get_mut(claim.turn_id())
            .expect("validated claim turn exists"),
        staged,
    );
    session.pending_bytes = projected_pending_bytes;
    session.pending.extend(facts.iter().cloned());
    publish_live_watermarks(session);
    Ok(PublishAdmission::Complete(PublishAttempt::Published(
        receipt,
    )))
}

pub(super) fn validate_intent_price(
    header: &SessionHeader,
    body: &SessionFactBody,
) -> TurnResult<()> {
    if let SessionFactBody::ModelIntent {
        snapshot,
        price_quote,
        ..
    } = body
        && rsi_counters::observe!(
            Verification,
            price_quote.as_ref() != header.settings().pricing().resolve(snapshot)
        )
    {
        return Err(TurnError::Invalid(
            "model price quote differs from frozen Session pricing".into(),
        ));
    }
    Ok(())
}

/// Frozen Tool restrictions are authoritative at publication and durable replay,
/// independently of the Executor's filtered catalog. Only a live claim supplies
/// Local program roles. Captured application registrations survive replay.
/// The initial report helper
/// is installed by Kernel outside that ordinary catalog for its exact activation.
pub(super) fn validate_tool_admission(
    header: &SessionHeader,
    turn: &TurnControl,
    body: &SessionFactBody,
    local: Option<&AgentCompositionPin>,
) -> TurnResult<()> {
    if let SessionFactBody::ToolResult {
        effect_id, result, ..
    } = body
        && !result.additional_contexts.is_empty()
        && !matches!(
            turn.effects.get(effect_id),
            Some(ActiveEffect::Tool {
                started: true,
                origin: rsi_agent_session_protocol::ToolOrigin::Model { .. },
                ..
            })
        )
    {
        return Err(TurnError::Invalid(
            "deferred tool context requires a started model-origin tool".into(),
        ));
    }
    let registration = match body {
        SessionFactBody::ToolIntent {
            name,
            identity,
            origin,
            program_role,
            ..
        }
        | SessionFactBody::ToolRejected {
            name,
            identity,
            origin,
            program_role,
            ..
        } => Some((name, identity, origin, program_role)),
        _ => None,
    };
    if let Some((name, id, origin, role)) = registration {
        if let Some(binding) = turn.application_binding(name) {
            if binding.owner != id.owner_id()
                || *role != rsi_tools_protocol::ToolProgramRole::Unavailable
                || !matches!(origin, rsi_agent_session_protocol::ToolOrigin::Model { .. })
            {
                return Err(TurnError::Invalid(
                    "application Tool differs from its captured request registration".into(),
                ));
            }
        } else if turn
            .application
            .as_deref()
            .is_some_and(|rows| rows.iter().any(|binding| binding.owner == id.owner_id()))
        {
            return Err(TurnError::Invalid(
                "application Tool owner belongs to another name".into(),
            ));
        } else if let Some(pin) = local {
            if pin.tools().program_role(name).unwrap_or_default() != *role {
                return Err(TurnError::Invalid(
                    "Tool program role disagrees with the frozen Local catalog".into(),
                ));
            }
            if *role == rsi_tools_protocol::ToolProgramRole::Callable
                && pin.uses_sdk_bindings(
                    turn.tool_source
                        .as_ref()
                        .and_then(|s| s.tools())
                        .map(AsRef::as_ref),
                )
                && matches!(origin, rsi_agent_session_protocol::ToolOrigin::Model { .. })
                && matches!(body, SessionFactBody::ToolIntent { .. })
            {
                return Err(TurnError::Invalid(
                    "SDK binding requires a started program coordinator".into(),
                ));
            }
        }
    }
    if let SessionFactBody::ToolIntent { name, .. } = body
        && header
            .delegation_policy()
            .is_some_and(|policy| !policy.tools().contains(name))
        && !(name == rsi_agent_session_protocol::REPORT_RESULT_TOOL
            && turn.output_contract.is_some())
    {
        return Err(TurnError::Invalid(
            "ToolIntent is outside the frozen delegation policy".into(),
        ));
    }
    Ok(())
}
