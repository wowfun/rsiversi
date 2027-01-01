//! Exact generation adoption at a settled request boundary.
use super::*;
use rsi_agent_composition_protocol::{
    AgentGenerationSeed, ContributionError, ContributionKind, ContributionRegistration,
    GenerationValidator, ToolOutputCatalog,
};
use rsi_agent_session_protocol::{
    DomainIdentity, DomainSnapshot, DomainStateCommit, DomainStateUpdate, DomainStateView,
};
use rsi_agent_turn_protocol::PreparedCompositionUpdate;

pub(super) const PREPARATION_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);

pub(super) struct Attempt {
    selection: rsi_agent_session_protocol::GenerationSelection,
    domain_seq: u64,
    context_sensitive: bool,
    pub(super) turn_id: TurnId,
    pub(super) rejected: bool,
}

pub(super) fn narrow(
    claim: &TurnClaim,
    composition: AgentCompositionPin,
    output: Option<rsi_agent_session_protocol::OutputContract>,
) -> TurnResult<AgentCompositionPin> {
    let composition = composition.for_delegation(claim.header().delegation_policy());
    match output {
        Some(output) => composition
            .with_output_contract(
                &format!("{}:{}", claim.session_id(), claim.turn_id()),
                output,
            )
            .map_err(turn_composition_error),
        None => Ok(composition),
    }
}

struct PreparedGeneration {
    kernel: AgentKernel,
    caller: AgentCallerAuthority,
    lease: mutation::AgentMutationLease,
    previous: AgentCompositionPin,
    composition: AgentCompositionPin,
    claim_composition: AgentCompositionPin,
    append: AtomicSessionAppend,
}

impl fmt::Debug for PreparedGeneration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PreparedGeneration")
            .field("selection", self.composition.selection())
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl PreparedCompositionUpdate for PreparedGeneration {
    fn composition(&self) -> AgentCompositionPin {
        self.claim_composition.clone()
    }

    async fn commit(self: Box<Self>) -> TurnResult<AgentCompositionPin> {
        let kernel = self.kernel.clone();
        kernel
            .owned_commit(async move { self.publish().await })
            .await
    }
}

impl PreparedGeneration {
    async fn publish(self) -> TurnResult<AgentCompositionPin> {
        let Self {
            kernel,
            caller,
            lease,
            previous,
            composition,
            claim_composition,
            append,
        } = self;
        let _admission = kernel
            .inner
            .submission_admission
            .acquire(caller.session_id())
            .await?;
        {
            let state = lease.validated_state(&kernel, &caller)?;
            let turn = state.validate_claim(caller.claim())?;
            settled(turn)?;
            let session = &state.sessions[caller.session_id()];
            if session.live_seq().map_err(turn_kernel_error)? != append.expected_fact_seq
                || !session.composition.same_generation(&previous)
            {
                return Err(TurnError::Composition(
                    "candidate predecessor changed during preparation".into(),
                ));
            }
        }
        let expected_fact_seq = append.expected_fact_seq;
        let commit = AtomicAgentCommit {
            sessions: vec![append],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        };
        if let Err(error) = kernel.inner.commit_agent(commit.clone()).await {
            if matches!(
                error,
                StoreError::ControlConflict { .. } | StoreError::Conflict { .. }
            ) {
                return Err(TurnError::Composition(
                    "candidate predecessor changed during preparation".into(),
                ));
            }
            if !matches!(error, StoreError::Io(_)) {
                return Err(turn_store_error(error));
            }
            match kernel.inner.reconcile_commit(&commit).await {
                Ok(Some(receipt)) => kernel.inner.notify_committed(&receipt),
                Ok(None) => return Err(turn_store_error(error)),
                Err(_) => {
                    let unknown = TurnError::Store("generation publication requires recovery: acknowledgement and proof unavailable".into());
                    lease.fail_session(&unknown);
                    return Err(unknown);
                }
            }
        }
        let result = (|| {
            let mut state = lease.validated_state(&kernel, &caller)?;
            let session = state
                .sessions
                .get_mut(caller.session_id())
                .ok_or(TurnError::StaleClaim)?;
            if session.durable_seq != expected_fact_seq
                || !session.pending.is_empty()
                || !session.composition.same_generation(&previous)
            {
                return Err(TurnError::Invariant(
                    "generation publication changed its resident predecessor".into(),
                ));
            }
            let turn = session
                .turns
                .get_mut(caller.turn_id())
                .ok_or(TurnError::StaleClaim)?;
            turn.claim_composition = Some(claim_composition.clone());
            // Existing request and background owners retain their independent old pins.
            session.composition = composition;
            session.generation_rejection = None;
            session.generation_attempt = None;
            Ok(claim_composition)
        })();
        if let Err(error) = &result {
            lease.fail_session(error);
        } else {
            kernel
                .inner
                .session_changes
                .runtime_changed(caller.session_id());
        }
        result
    }
}

impl AgentKernel {
    pub(super) fn generation_seed(
        &self,
        page: &rsi_agent_store_protocol::StoreDomainStatePage,
    ) -> TurnResult<AgentGenerationSeed> {
        AgentGenerationSeed::from_session(
            page.states.iter().map(|state| &state.snapshot),
            self.inner.composition.seed_domains(),
        )
        .map_err(turn_composition_error)
    }

    pub(super) async fn prepare_cold_generation(
        &self,
        header: &SessionHeader,
        composition: &AgentCompositionPin,
        expected_composition_seq: Option<u64>,
    ) -> TurnResult<(
        Option<AtomicAgentCommit>,
        rsi_agent_store_protocol::StoreDomainStatePage,
    )> {
        let page = observation::read_domain_states_bounded(&self.inner, header.session_id(), None)
            .await
            .map_err(turn_store_error)?;
        if expected_composition_seq.is_some_and(|seq| seq != page.composition_seq()) {
            return Err(TurnError::Composition(
                "Composition changed after resume preparation".into(),
            ));
        }
        // A resident admission may have been unloaded while waiting for the lease.
        if expected_composition_seq.is_none()
            && page
                .generation
                .as_ref()
                .and_then(|current| current.selection.preset())
                != composition.selection().preset()
        {
            return Err(TurnError::Composition(
                "Session preset changed since resume preparation".into(),
            ));
        }
        let commit = self.generation_commit(header, composition, &page).await?;
        Ok((commit, page))
    }

    pub(super) async fn generation_commit(
        &self,
        header: &SessionHeader,
        composition: &AgentCompositionPin,
        page: &rsi_agent_store_protocol::StoreDomainStatePage,
    ) -> TurnResult<Option<AtomicAgentCommit>> {
        let adoption = prepare_adoption(header, composition, page, None).await?;
        if adoption.unchanged(composition, page) {
            return Ok(None);
        }
        let record = adoption.into_control(composition, None, self.inner.clock.now_ms())?;
        let commit = AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: header.session_id().clone(),
                expected_fact_seq: page.durable_fact_seq,
                expected_control_seq: page.durable_control_seq,
                header: None,
                facts: vec![],
                controls: vec![record],
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        };
        Ok(Some(commit))
    }

    // The caller owns submission admission through publication and installation.
    pub(super) async fn publish_cold_generation(
        &self,
        commit: AtomicAgentCommit,
    ) -> TurnResult<()> {
        match self.inner.commit_agent(commit.clone()).await {
            Ok(_) => Ok(()),
            Err(StoreError::ControlConflict { .. } | StoreError::Conflict { .. }) => Err(
                TurnError::Composition("candidate predecessor changed during preparation".into()),
            ),
            Err(StoreError::Io(_)) => match self
                .inner
                .reconcile_commit(&commit)
                .await
                .map_err(turn_store_error)?
            {
                Some(receipt) => {
                    self.inner.notify_committed(&receipt);
                    Ok(())
                }
                None => Err(TurnError::Store(
                    "cold generation publication did not commit".into(),
                )),
            },
            Err(error) => Err(turn_store_error(error)),
        }
    }

    fn confirm_unchanged_generation(
        &self,
        claim: &TurnClaim,
        previous: &AgentCompositionPin,
    ) -> TurnResult<bool> {
        let mut state = lock_state(&self.inner);
        settled(state.validate_claim(claim)?)?;
        let session = state
            .sessions
            .get_mut(claim.session_id())
            .expect("validated Session");
        if !session.composition.same_generation(previous) {
            return Ok(false);
        }
        let cleared = session.generation_rejection.take().is_some();
        session.generation_attempt = None;
        drop(state);
        if cleared {
            self.inner
                .session_changes
                .runtime_changed(claim.session_id());
        }
        Ok(true)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "Keep predecessor capture, detached validation and publication preparation in one ordered adoption flow."
    )]
    pub(super) async fn prepare_generation(
        &self,
        claim: &TurnClaim,
        cancellation: &CancellationToken,
    ) -> TurnResult<Option<Box<dyn PreparedCompositionUpdate>>> {
        let (admission, previous, candidate, live, output) = loop {
            let previous = {
                let state = lock_state(&self.inner);
                settled(state.validate_claim(claim)?)?;
                if state.sessions[claim.session_id()]
                    .generation_deferred_turn
                    .as_ref()
                    == Some(claim.turn_id())
                {
                    return Ok(None);
                }
                state.sessions[claim.session_id()].composition.clone()
            };
            let selected = claim
                .header()
                .for_preset(previous.preset_id())
                .map_err(|error| TurnError::Invalid(error.to_string()))?;
            let candidate = match self
                .inner
                .composition
                .prepare_update(&selected, &previous)
                .await
            {
                Ok(Some(candidate)) => candidate,
                Ok(None) if self.confirm_unchanged_generation(claim, &previous)? => {
                    return Ok(None);
                }
                Ok(None) => continue,
                Err(error) => {
                    let error = candidate_error(error);
                    if matches!(error, TurnError::Composition(_)) {
                        let mut state = lock_state(&self.inner);
                        if state.validate_claim(claim).is_ok() {
                            state
                                .sessions
                                .get_mut(claim.session_id())
                                .expect("validated Session")
                                .generation_deferred_turn = Some(claim.turn_id().clone());
                        }
                    }
                    return Err(error);
                }
            };
            let wait = {
                let state = lock_state(&self.inner);
                settled(state.validate_claim(claim)?)?;
                let session = &state.sessions[claim.session_id()];
                if session.generation_attempt.as_ref().is_some_and(|attempt| {
                    attempt.rejected
                        && attempt.context_sensitive
                        && attempt.turn_id == *claim.turn_id()
                        && &attempt.selection == candidate.selection()
                }) {
                    return Ok(None);
                }
                DurabilityWait::tail(session)?
            };
            let live = wait.through_seq;
            self.wait_for_durable(wait)
                .await
                .map_err(turn_kernel_error)?;
            let admission = self
                .inner
                .submission_admission
                .acquire(claim.session_id())
                .await?;
            let output = {
                let state = lock_state(&self.inner);
                let turn = state.validate_claim(claim)?;
                settled(turn)?;
                let session = &state.sessions[claim.session_id()];
                if !session.composition.same_generation(&previous)
                    || session.live_seq().map_err(turn_kernel_error)? != live
                {
                    continue;
                }
                turn.output_contract.clone()
            };
            break (admission, previous, candidate, live, output);
        };
        let cuts = self
            .inner
            .store
            .read_domain_watermarks(claim.session_id())
            .await
            .map_err(turn_store_error)?;
        {
            let mut state = lock_state(&self.inner);
            let session = state
                .sessions
                .get_mut(claim.session_id())
                .ok_or(TurnError::StaleClaim)?;
            if session.generation_attempt.as_ref().is_some_and(|attempt| {
                attempt.rejected
                    && &attempt.selection == candidate.selection()
                    && (attempt.context_sensitive || attempt.domain_seq == cuts.domain_seq)
                    && &attempt.turn_id == claim.turn_id()
            }) {
                return Ok(None);
            }
            session.generation_attempt = Some(Attempt {
                selection: candidate.selection().clone(),
                domain_seq: cuts.domain_seq,
                context_sensitive: false,
                turn_id: claim.turn_id().clone(),
                rejected: false,
            });
        }
        let page = observation::read_domain_states_bounded(&self.inner, claim.session_id(), None)
            .await
            .map_err(turn_store_error)?;
        drop(admission);
        let seed = self.generation_seed(&page)?;
        let composition = candidate
            .build(&seed)
            .await
            .map_err(candidate_error)?
            .for_session_preset(claim.header().agent_preset_id());
        let adoption =
            prepare_adoption(claim.header(), &composition, &page, Some(cancellation)).await?;
        let claim_composition = narrow(claim, composition.clone(), output)?;
        let control = adoption.into_control(
            &composition,
            Some(claim.turn_id().clone()),
            self.inner.clock.now_ms(),
        )?;
        let caller = self.agent_caller(claim)?;
        let lease = self.admit_agent_mutation(&caller, cancellation)?;
        if let Some(attempt) = lock_state(&self.inner)
            .sessions
            .get_mut(claim.session_id())
            .and_then(|session| session.generation_attempt.as_mut())
        {
            attempt.context_sensitive = true;
        }
        Ok(Some(Box::new(PreparedGeneration {
            kernel: self.clone(),
            caller,
            lease,
            previous,
            composition,
            claim_composition,
            append: AtomicSessionAppend {
                session_id: claim.session_id().clone(),
                expected_fact_seq: live,
                expected_control_seq: page.durable_control_seq,
                header: None,
                facts: vec![],
                controls: vec![control],
            },
        })))
    }
}

fn candidate_error(error: AgentCompositionError) -> TurnError {
    match error {
        AgentCompositionError::ShuttingDown => TurnError::ShuttingDown,
        AgentCompositionError::Capacity => TurnError::Capacity,
        other => TurnError::Composition(bounded_diagnostic(&other.to_string())),
    }
}

fn generation_validator(entry: &ContributionRegistration) -> Option<&dyn GenerationValidator> {
    match entry.kind() {
        ContributionKind::GenerationValidation(validator) => Some(validator.as_ref()),
        _ => None,
    }
}

pub(super) async fn prepare_adoption(
    header: &SessionHeader,
    composition: &AgentCompositionPin,
    page: &rsi_agent_store_protocol::StoreDomainStatePage,
    claim: Option<&CancellationToken>,
) -> TurnResult<Adoption> {
    let mut validators = composition
        .contributions()
        .entries()
        .iter()
        .filter_map(generation_validator)
        .peekable();
    let adoption = adoption_states(composition, page, validators.peek().is_some())?;
    let Some(states) = &adoption.states else {
        return Ok(adoption);
    };
    let validate = async |cancellation: &CancellationToken| {
        for validator in validators {
            tokio::select! {
                biased;
                () = cancellation.cancelled() => return Err(TurnError::Cancelled),
                result = validator.validate(header, states, cancellation.clone()) => {
                    result.map_err(|error| match error {
                        ContributionError::Closed | ContributionError::RegistrationUnavailable => TurnError::ExecutionUnavailable,
                        ContributionError::Capacity => TurnError::Capacity,
                        other => TurnError::Composition(bounded_diagnostic(&other.to_string())),
                    })?;
                }
            }
        }
        Ok(())
    };
    if let Some(cancellation) = claim {
        validate(cancellation).await?;
    } else {
        let cancellation = CancellationToken::new();
        let _cancel = cancellation.clone().drop_guard();
        tokio::time::timeout(PREPARATION_BUDGET, validate(&cancellation))
            .await
            .map_err(|_| {
                TurnError::Composition("current plugin validation exceeded 30 seconds".into())
            })??;
    }
    Ok(adoption)
}

fn settled(turn: &TurnControl) -> TurnResult<()> {
    if turn.terminal_seq.is_some()
        || turn.conclusion.is_some()
        || turn.cancellation().is_cancelled()
    {
        return Err(TurnError::Cancelled);
    }
    turn_state::ensure_no_active_effect(turn)?;
    if turn
        .tool_source
        .as_ref()
        .is_some_and(|source| source.pending_source().is_some())
    {
        return Err(TurnError::Invalid(
            "generation replacement precedes outstanding Tool call settlement".into(),
        ));
    }
    Ok(())
}

pub(super) struct Adoption {
    control_seq: u64,
    states: Option<Vec<DomainStateView>>,
    updates: Vec<DomainStateUpdate>,
    removed: Vec<DomainIdentity>,
}

impl Adoption {
    fn unchanged(
        &self,
        composition: &AgentCompositionPin,
        page: &rsi_agent_store_protocol::StoreDomainStatePage,
    ) -> bool {
        self.updates.is_empty()
            && self.removed.is_empty()
            && page
                .generation
                .as_ref()
                .is_some_and(|selected| &selected.selection == composition.selection())
    }

    pub(super) fn reusable(
        &self,
        composition: &AgentCompositionPin,
        page: &rsi_agent_store_protocol::StoreDomainStatePage,
    ) -> bool {
        // Validators may have to rebuild private state even for identical revisions.
        self.states.is_none() && self.unchanged(composition, page)
    }

    fn into_control(
        self,
        composition: &AgentCompositionPin,
        turn_id: Option<TurnId>,
        timestamp_ms: u64,
    ) -> TurnResult<AgentControlRecord> {
        let commit = DomainStateCommit::adopt_generation(
            composition.selection().clone(),
            turn_id,
            self.updates,
            self.removed,
        )
        .map_err(|error| TurnError::Composition(error.to_string()))?;
        AgentControlRecord::new(
            self.control_seq,
            timestamp_ms.max(1),
            AgentControlRecordBody::DomainStateCommitted { commit },
        )
        .map_err(|error| TurnError::Composition(error.to_string()))
    }

    fn apply(
        &mut self,
        update: rsi_agent_session_protocol::Result<DomainStateUpdate>,
    ) -> TurnResult<()> {
        let update = update.map_err(|error| TurnError::Composition(error.to_string()))?;
        if let Some(states) = &mut self.states {
            states.push(DomainStateView {
                revision: update.revision(),
                snapshot: update.snapshot().clone(),
            });
        }
        self.updates.push(update);
        Ok(())
    }
}

fn adoption_states(
    composition: &AgentCompositionPin,
    page: &rsi_agent_store_protocol::StoreDomainStatePage,
    collect_states: bool,
) -> TurnResult<Adoption> {
    let control_seq = page
        .durable_control_seq
        .checked_add(1)
        .ok_or_else(|| TurnError::Invariant("control sequence exhausted".into()))?;
    let domains = composition.domains();
    let baseline = domains.baseline();
    let mut adoption = Adoption {
        control_seq,
        states: collect_states.then(|| Vec::with_capacity(baseline.len() + 1)),
        updates: Vec::new(),
        removed: Vec::new(),
    };
    let mut pending = baseline.iter().peekable();
    let introduce =
        |initial: &DomainSnapshot| DomainStateUpdate::introduced(control_seq, initial.clone());
    for state in &page.states {
        let identity = state.snapshot.identity();
        while let Some(initial) = pending.next_if(|initial| initial.identity().id() < identity.id())
        {
            adoption.apply(introduce(initial))?;
        }
        let initial = pending.next_if(|initial| initial.identity().id() == identity.id());
        if initial.is_none()
            && identity != &DomainIdentity::PLUGIN_RECORDS
            && identity != &DomainIdentity::AUTO_REVIEW
        {
            adoption.removed.push(identity.clone());
            continue;
        }
        domains
            .validate_snapshot(&state.snapshot)
            .map_err(|error| turn_composition_error(error.into()))?;
        if let Some(initial) = initial
            && identity.id() == ToolOutputCatalog::DOMAIN
            && state.snapshot != *initial
        {
            adoption.apply(DomainStateUpdate::new(state.head.revision, initial.clone()))?;
        } else if let Some(states) = &mut adoption.states {
            states.push(DomainStateView {
                revision: state.head.revision,
                snapshot: state.snapshot.clone(),
            });
        }
    }
    for initial in pending {
        adoption.apply(introduce(initial))?;
    }
    Ok(adoption)
}

#[cfg(test)]
mod tests {
    #[test]
    fn composition_capacity_is_not_a_memoized_candidate_rejection() {
        assert!(matches!(
            super::candidate_error(super::AgentCompositionError::Capacity),
            super::TurnError::Capacity
        ));
    }
}
