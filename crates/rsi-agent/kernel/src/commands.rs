//! Generation-pinned effect-free commands with canonical receipt reconciliation.

use super::continuation::CommandAuthorization;
use super::*;
use rsi_agent_composition_protocol::{
    CommandOutcomeOwner, SessionCommand, SessionCommandContext, ValidatedDomainProposal,
};
use rsi_agent_composition_protocol::{Publication, PublicationReceipt};
use rsi_agent_session_protocol::SessionCommandsView;
use rsi_agent_session_protocol::{
    CommandRevision, DomainMutationSource, DomainRequestId, DomainStateCommit, DomainStateUpdate,
    DomainStateView, MessageDelivery, SessionCommandInvocation,
};
use rsi_agent_turn_protocol::{DomainMutationReceipt, SessionCommands};

type CommandKey = (SessionId, DomainRequestId);
type CommandResult = TurnResult<DomainMutationReceipt>;

#[derive(Default)]
pub(super) struct CommandRequests(Mutex<BTreeMap<CommandKey, PendingCommand>>);

impl CommandRequests {
    pub(super) fn contains_any(&self, ids: &[SessionId]) -> bool {
        self.0
            .lock()
            .expect("command requests poisoned")
            .keys()
            .any(|(id, _)| ids.binary_search(id).is_ok())
    }
}

struct CommandRequest {
    callback: Arc<dyn SessionCommand>,
    invocation: SessionCommandInvocation,
    authorization: CommandAuthorization,
}

impl CommandRequest {
    fn source(&self) -> DomainMutationSource {
        self.authorization.source(self.invocation.clone())
    }

    fn matches(&self, other: &Self) -> bool {
        self.authorization.same_binding(&other.authorization)
            && self.matches_invocation(&other.invocation)
    }

    fn matches_invocation(&self, other: &SessionCommandInvocation) -> bool {
        // Agent Tools supply an effect-bound operation. The Kernel selects their predecessor.
        self.invocation.command == other.command
            && self.invocation.request_id == other.request_id
            && self.invocation.arguments == other.arguments
            && (matches!(self.authorization, CommandAuthorization::Agent(_))
                || self.invocation.expected_revision == other.expected_revision)
    }
}

struct PendingCommand {
    request: Arc<CommandRequest>,
    receiver: watch::Receiver<Option<CommandResult>>,
}

struct CommandGuard {
    kernel: AgentKernel,
    key: CommandKey,
    sender: watch::Sender<Option<CommandResult>>,
}

impl Drop for CommandGuard {
    fn drop(&mut self) {
        if self.sender.borrow().is_none() {
            self.sender.send_replace(Some(Err(TurnError::Invariant(
                "command task ended without a result".into(),
            ))));
        }
        self.kernel
            .inner
            .commands
            .0
            .lock()
            .expect("command requests poisoned")
            .remove(&self.key);
    }
}

#[async_trait]
impl SessionCommands for AgentKernel {
    async fn select_unstarted_preset(
        &self,
        id: &SessionId,
        preset: rsi_agent_session_protocol::AgentPresetId,
        expected_control_seq: u64,
    ) -> TurnResult<u64> {
        let admission = self.inner.submission_admission.acquire(id).await?;
        let header = read_validated_header_bounded(&self.inner, id)
            .await
            .map_err(turn_store_error)?;
        if header.execution_owner().is_some()
            || header.history_origin().is_some()
            || header.protection().is_some()
        {
            return Err(TurnError::Invalid(
                "Only ordinary Sessions may select a new preset".into(),
            ));
        }
        let page = observation::read_domain_states_bounded(&self.inner, id, None)
            .await
            .map_err(turn_store_error)?;
        if page.durable_fact_seq != 0 {
            return Err(TurnError::SessionBusy);
        }
        if page.durable_control_seq != expected_control_seq {
            return Err(TurnError::CommandRevisionConflict {
                expected: CommandRevision::Durable {
                    control_seq: expected_control_seq,
                },
                actual: CommandRevision::Durable {
                    control_seq: page.durable_control_seq,
                },
            });
        }
        let current = page
            .generation
            .as_ref()
            .and_then(|current| current.selection.preset())
            .unwrap_or(header.agent_preset_id());
        if current == &preset {
            return Ok(page.durable_control_seq);
        }
        let selected = header
            .for_preset(&preset)
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
        let seed = rsi_agent_composition_protocol::AgentGenerationSeed::new(
            page.states
                .iter()
                .map(|state| state.snapshot.clone())
                .collect(),
        )
        .map_err(turn_composition_error)?;
        let pin = self
            .inner
            .composition
            .pin_session(&selected, Some(&seed))
            .await
            .map_err(turn_composition_error)?
            .for_session_preset(header.agent_preset_id());
        if pin.preset_id() != &preset {
            return Err(TurnError::Composition(
                "Composition did not resolve the selected preset".into(),
            ));
        }
        let commit = self
            .generation_commit(&header, &pin, &page)
            .await?
            .ok_or_else(|| {
                TurnError::Invariant("Preset change requires a generation record".into())
            })?;
        let kernel = self.clone();
        let id = id.clone();
        self.owned_commit(async move {
            let _admission = admission;
            kernel.publish_cold_generation(commit).await?;
            if let Some(resident) = lock_state(&kernel.inner).sessions.get_mut(&id) {
                resident.composition = pin;
                resident.generation_attempt = None;
                resident.generation_rejection = None;
            }
            Ok(expected_control_seq + 1)
        })
        .await
    }
    async fn publish_baseline(&self, fresh: PreparedFreshSession) -> TurnResult<u64> {
        let header = fresh.header();
        let id = header.session_id();
        let admission = self.inner.submission_admission.acquire(id).await?;
        match self.inner.store.session_summary(id).await {
            Ok(summary) => {
                if &summary.header != header {
                    return Err(TurnError::Invalid("command baseline header changed".into()));
                }
                if !summary.is_blank() {
                    self.validate_fresh_baseline(&fresh).await?;
                    return Ok(summary.durable_control_seq);
                }
            }
            Err(StoreError::NotFound(_)) => {}
            Err(error) => return Err(turn_store_error(error)),
        }
        if fresh.first_command_task().is_some() {
            return Err(TurnError::Invalid(
                "a waking command requires Turn admission".into(),
            ));
        }
        let append = AtomicSessionAppend {
            session_id: id.clone(),
            expected_fact_seq: 0,
            expected_control_seq: 0,
            header: Some(header.clone()),
            facts: Vec::new(),
            controls: lifecycle::initial_controls(&fresh)?,
        };
        let control_seq = append.controls.len() as u64;
        let kernel = self.clone();
        self.owned_commit(async move {
            let _admission = admission;
            kernel
                .inner
                .commit_agent(AtomicAgentCommit {
                    sessions: vec![append],
                    required_active_activations: Vec::new(),
                    quiescent_descendants_of: None,
                })
                .await
                .map_err(turn_store_error)?;
            Ok(control_seq)
        })
        .await
    }

    async fn list(&self, session: PreparedResumeSession) -> TurnResult<SessionCommandsView> {
        let (header, composition) = self.inner.resume_issuer.inspect(&session)?;
        let control_seq = observation::control_tail(&self.inner, header.session_id()).await?;
        SessionCommandsView::new(
            CommandRevision::Durable { control_seq },
            composition.contributions().command_descriptors(),
        )
        .map_err(|error| TurnError::Invariant(error.to_string()))
    }

    async fn execute(
        &self,
        session: PreparedResumeSession,
        invocation: SessionCommandInvocation,
    ) -> CommandResult {
        self.execute_command_authorized(session, invocation, CommandAuthorization::Ordinary)
            .await
    }

    async fn query(
        &self,
        session_id: &SessionId,
        request_id: &DomainRequestId,
    ) -> TurnResult<Option<DomainMutationReceipt>> {
        let result = self.domain_request(session_id, request_id).await?;
        if result.as_ref().is_some_and(|receipt| {
            !matches!(
                receipt.commit().source(),
                DomainMutationSource::Command { .. }
            ) && receipt.commit().first_command_source().is_none()
        }) {
            return Err(TurnError::DomainRequestConflict {
                request_id: request_id.to_string(),
            });
        }
        Ok(result)
    }
}

struct CommandCandidate {
    session: PreparedResumeSession,
    request: Arc<CommandRequest>,
    proposals: Vec<ValidatedDomainProposal>,
    inputs: Vec<rsi_agent_session_protocol::CommandMessage>,
}

struct PreparedCommandCommit {
    candidate: CommandCandidate,
    _admission: SubmissionAdmissionLease,
    append: AtomicSessionAppend,
    receipt: DomainMutationReceipt,
    execution: Option<execution_admission::Reservation>,
    command_execution: Vec<Option<execution_admission::Reservation>>,
    publications: Vec<Publication>,
}

impl AgentKernel {
    pub(super) async fn execute_command_authorized(
        &self,
        session: PreparedResumeSession,
        invocation: SessionCommandInvocation,
        authorization: CommandAuthorization,
    ) -> CommandResult {
        let (header, composition) = self.inner.resume_issuer.inspect(&session)?;
        let callback = authorization.authorize(self, header, composition, &invocation)?;
        let key = (header.session_id().clone(), invocation.request_id.clone());
        let request = Arc::new(CommandRequest {
            callback,
            invocation,
            authorization,
        });
        let (existing, mut receiver) = {
            // This is admission only; no user callback or Store I/O runs under either lock.
            let state = lock_state(&self.inner);
            if !state.accepting {
                return Err(TurnError::ShuttingDown);
            }
            let mut pending = self
                .inner
                .commands
                .0
                .lock()
                .expect("command requests poisoned");
            if let Some(existing) = pending.get(&key) {
                (Some(existing.request.clone()), existing.receiver.clone())
            } else {
                if pending.len() >= 64 {
                    return Err(TurnError::Capacity);
                }
                // Retirement holds this same key before inspecting Kernel state.
                // Publish the pending command while both admission locks are held.
                let submission = self
                    .inner
                    .submission_admission
                    .register(header.session_id());
                let _registration = submission
                    .mutex
                    .clone()
                    .try_lock_owned()
                    .map_err(|_| TurnError::Capacity)?;
                let (sender, receiver) = watch::channel(None);
                pending.insert(
                    key.clone(),
                    PendingCommand {
                        request: request.clone(),
                        receiver: receiver.clone(),
                    },
                );
                let guard = CommandGuard {
                    kernel: self.clone(),
                    key,
                    sender,
                };
                let kernel = self.clone();
                let request = request.clone();
                self.inner.tasks.spawn(async move {
                    let result = std::panic::AssertUnwindSafe(
                        kernel.execute_session_command(session, request),
                    )
                    .catch_unwind()
                    .await
                    .unwrap_or_else(|_| {
                        Err(TurnError::Invariant("command callback panicked".into()))
                    });
                    guard.sender.send_replace(Some(result));
                    drop(guard);
                });
                (None, receiver)
            }
        };
        if let Some(existing) = existing
            && !existing.matches(&request)
        {
            return Err(request_conflict(&request.invocation));
        }
        loop {
            if let Some(result) = receiver.borrow_and_update().clone() {
                return result;
            }
            receiver
                .changed()
                .await
                .map_err(|_| TurnError::Invariant("command result owner disappeared".into()))?;
        }
    }
}

impl AgentKernel {
    async fn execute_session_command(
        &self,
        session: PreparedResumeSession,
        request: Arc<CommandRequest>,
    ) -> CommandResult {
        let cancellation = self.inner.submission_admission.closed.child_token();
        let _cancel = cancellation.clone().drop_guard();
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut outcome = CommandOutcomeOwner::default();
        let candidate = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(TurnError::ShuttingDown),
            result = tokio::time::timeout_at(deadline, self.prepare_session_command(session, request, cancellation.clone(), &mut outcome)) => {
                result.map_err(|_| TurnError::Invalid("command preparation exceeded its deadline".into()))??
            }
        };
        match candidate {
            Ok(receipt) => Ok(receipt),
            Err(candidate) => self.commit_session_command(candidate, &mut outcome).await,
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "Keep receipt recovery, cold adoption, review fencing and callback preparation in causal order"
    )]
    async fn prepare_session_command(
        &self,
        session: PreparedResumeSession,
        request: Arc<CommandRequest>,
        cancellation: CancellationToken,
        outcome: &mut CommandOutcomeOwner,
    ) -> TurnResult<std::result::Result<DomainMutationReceipt, PreparedCommandCommit>> {
        let CommandRequest {
            callback,
            invocation,
            authorization,
        } = request.as_ref();
        let (header, composition) = self.inner.resume_issuer.inspect(&session)?;
        if let Some(receipt) = self
            .domain_request(header.session_id(), &invocation.request_id)
            .await?
        {
            return matching_receipt(receipt, &request).map(Ok);
        }
        if let CommandAuthorization::Continuation {
            lease,
            reservation: Some(_),
        } = authorization
        {
            self.inner.continuation_issuer.request_round(lease)?;
        }
        if session.domain_control_seq().is_some() {
            let admission = self
                .inner
                .submission_admission
                .acquire(header.session_id())
                .await?;
            let cold = !lock_state(&self.inner)
                .sessions
                .contains_key(header.session_id());
            if cold
                && let Some(commit) = self
                    .prepare_cold_generation(header, composition, session.domain_control_seq())
                    .await?
            {
                let kernel = self.clone();
                self.owned_commit(async move {
                    let _admission = admission;
                    kernel.publish_cold_generation(commit).await
                })
                .await?;
            }
        }
        let page = observation::read_domain_states_bounded(&self.inner, header.session_id(), None)
            .await
            .map_err(turn_store_error)?;
        if matches!(
            authorization,
            CommandAuthorization::Continuation {
                reservation: Some(_),
                ..
            }
        ) && check_revision(invocation, page.durable_control_seq).is_err()
        {
            return Err(TurnError::SessionBusy);
        }
        check_revision(invocation, page.durable_control_seq)?;
        composition
            .domains()
            .validate_complete_states(page.states.iter().map(|state| &state.snapshot))
            .map_err(|error| turn_composition_error(error.into()))?;
        let context = SessionCommandContext {
            outcome: Some(outcome.view()),
            history: Some(rsi_agent_composition_protocol::CapturedFactHistory {
                through_seq: page.durable_fact_seq,
                facts: captured_history::capture(
                    self,
                    header.session_id(),
                    page.durable_fact_seq,
                    cancellation.clone(),
                ),
            }),
            request_id: invocation.request_id.clone(),
            continuation_input: match authorization {
                CommandAuthorization::Continuation { reservation, .. } => reservation.clone(),
                CommandAuthorization::Ordinary | CommandAuthorization::Agent(_) => None,
            },
            header: Arc::new(header.clone()),
            revision: invocation.expected_revision,
            domains: page
                .states
                .into_iter()
                .map(|state| DomainStateView {
                    revision: state.head.revision,
                    snapshot: state.snapshot,
                })
                .collect(),
        };
        let output = callback
            .execute(&context, &invocation.arguments, cancellation)
            .await
            .map_err(|error| {
                let message = match error {
                    rsi_agent_composition_protocol::ContributionError::Invalid(message) => message,
                    other => format!("command {}: {other}", invocation.command),
                };
                TurnError::Invalid(bounded_diagnostic(&message))
            })?;
        self.stage_command_output(session, request, output, outcome)
            .await
    }

    async fn stage_command_output(
        &self,
        session: PreparedResumeSession,
        request: Arc<CommandRequest>,
        mut output: rsi_agent_composition_protocol::SessionCommandOutput,
        outcome: &mut CommandOutcomeOwner,
    ) -> TurnResult<std::result::Result<DomainMutationReceipt, PreparedCommandCommit>> {
        if output.publications.len() > rsi_agent_composition_protocol::MAXIMUM_AGENT_CONTRIBUTIONS {
            return Err(TurnError::Invalid("command publication capacity".into()));
        }
        let inputs = match rsi_agent_composition_protocol::PreparedCommandInput::prepare(
            &request.invocation,
            output.inputs,
        ) {
            Ok(inputs) => inputs
                .into_iter()
                .map(|input| input.into_publication(false))
                .collect(),
            Err(error) => {
                let _ = notify_publications(&mut output.publications, None).await;
                return Err(TurnError::Invalid(error.to_string()));
            }
        };
        let result = self
            .stage_session_command(CommandCandidate {
                session,
                request,
                proposals: output.domains,
                inputs,
            })
            .await;
        match result {
            Ok(Err(mut prepared)) => {
                prepared.publications = output.publications;
                Ok(Err(prepared))
            }
            Ok(Ok(receipt)) => {
                record_outcome(outcome, &receipt);
                notify_publications(&mut output.publications, Some(&receipt)).await?;
                Ok(Ok(receipt))
            }
            Err(error) => {
                let _ = notify_publications(&mut output.publications, None).await;
                Err(error)
            }
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "Keep the frozen candidate, idle admission and atomic control suffix together."
    )]
    async fn stage_session_command(
        &self,
        mut candidate: CommandCandidate,
    ) -> TurnResult<std::result::Result<DomainMutationReceipt, PreparedCommandCommit>> {
        if matches!(
            candidate.request.authorization,
            CommandAuthorization::Agent(_)
        ) && !candidate.inputs.is_empty()
        {
            return Err(TurnError::Invalid(
                "Agent commands can only replace state".into(),
            ));
        }
        if (candidate.proposals.is_empty() && candidate.inputs.is_empty())
            || candidate.proposals.len() > rsi_agent_session_protocol::MAXIMUM_SESSION_DOMAINS
        {
            return Err(TurnError::Invalid(
                "command requires inputs or at most 64 typed domain replacements".into(),
            ));
        }
        let (header, composition) = self.inner.resume_issuer.inspect(&candidate.session)?;
        let session_id = header.session_id().clone();
        let admission = self.inner.submission_admission.acquire(&session_id).await?;
        candidate
            .request
            .authorization
            .check_live(self, &candidate.session)?;
        self.fence_pending_terminal(&session_id).await?;
        if let Some(receipt) = self
            .domain_request(&session_id, &candidate.request.invocation.request_id)
            .await?
        {
            return matching_receipt(receipt, &candidate.request).map(Ok);
        }
        let page = observation::read_domain_states_bounded(&self.inner, &session_id, None)
            .await
            .map_err(turn_store_error)?;
        if let CommandAuthorization::Continuation {
            lease,
            reservation: Some(_),
        } = &candidate.request.authorization
            && (!self.automatic_turn_selected(lease)
                || !self.automatic_session_idle(&session_id).await?
                || check_revision(&candidate.request.invocation, page.durable_control_seq).is_err())
        {
            return Err(TurnError::SessionBusy);
        }
        check_revision(&candidate.request.invocation, page.durable_control_seq)?;
        candidate.proposals.sort_by(|a, b| {
            a.snapshot()
                .identity()
                .id()
                .cmp(b.snapshot().identity().id())
        });
        let updates = candidate
            .proposals
            .iter()
            .map(|proposal| {
                composition
                    .domains()
                    .validate_proposal(proposal)
                    .map_err(|error| turn_composition_error(error.into()))?;
                DomainStateUpdate::new(proposal.expected_revision(), proposal.snapshot().clone())
                    .map_err(|error| TurnError::Invalid(error.to_string()))
            })
            .collect::<TurnResult<Vec<_>>>()?;
        candidate.request.authorization.validate_updates(&updates)?;
        let commit = DomainStateCommit::new_with_command_inputs(
            Some(candidate.request.invocation.request_id.clone()),
            candidate.request.source(),
            updates,
            candidate.inputs.clone(),
        )
        .map_err(|error| TurnError::Invalid(error.to_string()))?;
        let seq = page
            .durable_control_seq
            .checked_add(1)
            .ok_or_else(|| TurnError::Invariant("control sequence exhausted".into()))?;
        rsi_agent_store_protocol::domain_heads_after(
            &page
                .states
                .iter()
                .map(|state| state.head.clone())
                .collect::<Vec<_>>(),
            seq,
            &commit,
        )
        .map_err(turn_store_error)?;
        let control = AgentControlRecord::new(
            seq,
            self.inner.clock.now_ms().max(1),
            AgentControlRecordBody::DomainStateCommitted { commit },
        )
        .map_err(|error| TurnError::Invalid(error.to_string()))?;
        let receipt = DomainMutationReceipt::new(session_id.clone(), control.clone())?;
        let mut execution = None;
        let mut controls = vec![control];
        let mut command_execution = Vec::new();
        if !candidate.inputs.is_empty() {
            let mailbox = self
                .inner
                .store
                .read_agent_mailbox_summary(&session_id)
                .await
                .map_err(turn_store_error)?;
            let reserved = self
                .inner
                .store
                .completion_reservation_count(&session_id)
                .await
                .map_err(turn_store_error)?;
            let active = {
                let state = lock_state(&self.inner);
                state.sessions.get(&session_id).and_then(|session| {
                    session.turns.iter().find_map(|(id, turn)| {
                        (turn.activation_id.is_some()
                            && turn.terminal.is_none()
                            && !turn.cancel_requested)
                            .then(|| id.clone())
                    })
                })
            };
            let wakes = candidate.inputs.iter().any(|input| match input.delivery {
                MessageDelivery::NextTurn => true,
                MessageDelivery::Steer => active.is_none(),
                MessageDelivery::NextStep => false,
            });
            let superseded = if wakes {
                mailbox.pending_continuation_ids
            } else {
                Vec::new()
            };
            if mailbox
                .pending_count
                .saturating_sub(superseded.len())
                .saturating_add(reserved)
                .saturating_add(candidate.inputs.len())
                > MAXIMUM_PENDING_AGENT_MESSAGES
            {
                return Err(TurnError::Capacity);
            }
            for input in &candidate.inputs {
                let bound_turn_id = (input.delivery == MessageDelivery::Steer)
                    .then(|| active.clone())
                    .flatten();
                let target =
                    if input.delivery == MessageDelivery::NextStep || bound_turn_id.is_some() {
                        MessageTarget::NextStep
                    } else {
                        MessageTarget::NextTurn
                    };
                command_execution.push(self.inner.execution_messages.reserve(
                    &session_id,
                    &input.message.message_id,
                    candidate.session.execution(),
                )?);
                controls.push(
                    AgentControlRecord::new(
                        seq.checked_add(controls.len() as u64)
                            .ok_or(TurnError::Capacity)?,
                        self.inner.clock.now_ms().max(1),
                        AgentControlRecordBody::MessageAccepted {
                            message: input.message.clone(),
                            delivery: input.delivery,
                            bound_turn_id,
                            root_session_id: agent_root_and_path(header).0,
                            target,
                            wake_required: target == MessageTarget::NextTurn,
                        },
                    )
                    .map_err(|error| TurnError::Invalid(error.to_string()))?,
                );
            }
            if mailbox.inbox_paused
                && candidate
                    .inputs
                    .iter()
                    .any(|input| input.delivery != MessageDelivery::NextStep)
            {
                inbox::append_resume(&mut controls, self.inner.clock.now_ms().max(1))?;
            }
            for message_id in superseded {
                controls.push(
                    AgentControlRecord::new(
                        seq.checked_add(controls.len() as u64)
                            .ok_or(TurnError::Capacity)?,
                        self.inner.clock.now_ms().max(1),
                        AgentControlRecordBody::MessageDiscarded {
                            message_id,
                            reason: MessageDiscardReason::Superseded,
                        },
                    )
                    .map_err(|error| TurnError::Invalid(error.to_string()))?,
                );
            }
        }
        if let CommandAuthorization::Continuation {
            lease,
            reservation: Some(input),
        } = &candidate.request.authorization
        {
            execution = self.inner.execution_messages.reserve(
                &session_id,
                &input.message_id,
                lease.execution(),
            )?;
            let source = rsi_agent_session_protocol::ContinuationSource {
                domain: lease.binding().domain.clone(),
                owner: input.owner.clone(),
                round: input.round,
                reserved_revision: receipt.commit().updates()[0].revision(),
                provenance: rsi_agent_session_protocol::ContinuationProvenance::Command {
                    request_id: candidate.request.invocation.request_id.clone(),
                },
                text_sha256: input.text_sha256(),
            };
            controls.push(
                AgentControlRecord::new(
                    seq.checked_add(1)
                        .ok_or_else(|| TurnError::Invariant("control sequence exhausted".into()))?,
                    self.inner.clock.now_ms().max(1),
                    AgentControlRecordBody::MessageAccepted {
                        message: AgentMessage {
                            message_id: input.message_id.clone(),
                            source: AgentMessageSource::Continuation { source },
                            content: vec![AgentMessageContent::Text {
                                text: input.text.clone(),
                            }],
                            options: MessageOptions::default(),
                        },
                        delivery: MessageDelivery::NextTurn,
                        bound_turn_id: None,
                        root_session_id: agent_root_and_path(header).0,
                        target: MessageTarget::NextTurn,
                        wake_required: true,
                    },
                )
                .map_err(|error| TurnError::Invalid(error.to_string()))?,
            );
            inbox::append_resume(&mut controls, self.inner.clock.now_ms().max(1))?;
        }
        Ok(Err(PreparedCommandCommit {
            publications: vec![],
            candidate,
            _admission: admission,
            append: AtomicSessionAppend {
                session_id,
                expected_fact_seq: page.durable_fact_seq,
                expected_control_seq: page.durable_control_seq,
                header: None,
                facts: vec![],
                controls,
            },
            receipt,
            execution,
            command_execution,
        }))
    }

    async fn commit_session_command(
        &self,
        mut prepared: PreparedCommandCommit,
        outcome: &mut CommandOutcomeOwner,
    ) -> CommandResult {
        let mut publications = std::mem::take(&mut prepared.publications);
        let canonical_candidate = prepared.receipt.clone();
        let result = self.commit_session_command_inner(prepared, outcome).await;
        match &result {
            Ok(receipt) => notify_publications(&mut publications, Some(receipt)).await?,
            Err(TurnError::DomainOutcomeUnknown { .. }) => {}
            Err(_)
                if matches!(
                    outcome.view().evidence().as_deref(),
                    Some(rsi_agent_composition_protocol::CommandOutcomeEvidence::Durable { .. })
                ) =>
            {
                let _ = notify_publications(&mut publications, Some(&canonical_candidate)).await;
            }
            Err(_) => {
                outcome.rejected();
                let _ = notify_publications(&mut publications, None).await;
            }
        }
        result
    }

    async fn commit_session_command_inner(
        &self,
        prepared: PreparedCommandCommit,
        outcome: &mut CommandOutcomeOwner,
    ) -> CommandResult {
        let PreparedCommandCommit {
            candidate,
            _admission,
            append,
            receipt,
            execution,
            command_execution,
            publications: _,
        } = prepared;
        let session_id = append.session_id.clone();
        candidate
            .request
            .authorization
            .check_live(self, &candidate.session)?;
        let _execution_admission = match &candidate.request.authorization {
            CommandAuthorization::Agent(caller) => {
                execution_admission::admit(caller.header(), caller.execution())?
            }
            CommandAuthorization::Continuation {
                lease,
                reservation: Some(_),
            } => execution_admission::admit(candidate.session.header(), lease.execution())?,
            _ if !candidate.inputs.is_empty() => execution_admission::admit(
                candidate.session.header(),
                candidate.session.execution(),
            )?,
            _ => None,
        };
        let reserves_round = matches!(
            candidate.request.authorization,
            CommandAuthorization::Continuation {
                reservation: Some(_),
                ..
            }
        );
        outcome.begin_publication();
        let result = self
            .commit_agent_with_flush_conflict_retry(AtomicAgentCommit {
                sessions: vec![append],
                required_active_activations: vec![],
                quiescent_descendants_of: reserves_round.then(|| session_id.clone().into()),
            })
            .await;
        if matches!(
            &result,
            Ok(Err(StoreError::ValidationBusy | StoreError::ReadCapacity))
        ) {
            return Err(TurnError::Capacity);
        }
        let result = result.and_then(|result| {
            result.map_err(|error| match error {
                StoreError::SessionNotQuiescent { .. } => TurnError::SessionBusy,
                error => turn_store_error(error),
            })
        });
        // A successful Store commit has already notified observers of the durable change.
        let notify_after_publication =
            result.is_err() || reserves_round || !candidate.inputs.is_empty();
        if let Err(error) = result {
            match self
                .domain_request(&session_id, &candidate.request.invocation.request_id)
                .await
            {
                Ok(Some(stored)) => {
                    if stored != receipt {
                        return Err(request_conflict(&candidate.request.invocation));
                    }
                }
                Ok(None) => return Err(error),
                Err(_) => {
                    return Err(TurnError::DomainOutcomeUnknown {
                        request_id: candidate.request.invocation.request_id.to_string(),
                    });
                }
            }
        }
        record_outcome(outcome, &receipt);
        self.complete_command_continuation(&candidate, &receipt, execution)?;
        for reservation in command_execution {
            self.inner.execution_messages.publish(reservation);
        }
        if !candidate.inputs.is_empty() {
            self.request_ready_scan();
        }
        if notify_after_publication {
            self.inner.session_changes.committed(&session_id);
        }
        Ok(receipt)
    }
    fn complete_command_continuation(
        &self,
        candidate: &CommandCandidate,
        receipt: &DomainMutationReceipt,
        execution: Option<execution_admission::Reservation>,
    ) -> TurnResult<()> {
        if let CommandAuthorization::Continuation {
            lease,
            reservation: Some(input),
        } = &candidate.request.authorization
        {
            self.inner.execution_messages.publish(execution);
            let revision = receipt.commit().updates()[0].revision();
            self.inner
                .continuation_issuer
                .set_revision(lease, revision)?;
            self.inner.continuation_issuer.guard_source(
                lease,
                rsi_agent_session_protocol::ContinuationSource {
                    domain: lease.binding().domain.clone(),
                    owner: input.owner.clone(),
                    round: input.round,
                    reserved_revision: revision,
                    provenance: rsi_agent_session_protocol::ContinuationProvenance::Command {
                        request_id: candidate.request.invocation.request_id.clone(),
                    },
                    text_sha256: input.text_sha256(),
                },
            )?;
            self.inner
                .continuation_issuer
                .admitted_round(lease, receipt.control_seq() + 1)?;
            self.request_ready_scan();
        }
        Ok(())
    }
}

async fn notify_publications(
    publications: &mut [Publication],
    receipt: Option<&DomainMutationReceipt>,
) -> TurnResult<()> {
    if publications.len() > rsi_agent_composition_protocol::MAXIMUM_AGENT_CONTRIBUTIONS {
        return Err(TurnError::Invalid("command publication capacity".into()));
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        for publication in publications {
            match receipt {
                Some(receipt) => {
                    publication
                        .committed(&PublicationReceipt {
                            session_id: receipt.session_id(),
                            facts: &[],
                            domain_commit: Some((receipt.control_seq(), receipt.commit())),
                        })
                        .await
                }
                None => publication.rejected().await,
            }
            .map_err(|error| {
                TurnError::Invalid(format!(
                    "command publication notification failed; query its receipt: {}",
                    bounded_diagnostic(&error.to_string())
                ))
            })?;
        }
        Ok(())
    })
    .await
    .map_err(|_| {
        TurnError::Invalid("command publication notification timed out; query its receipt".into())
    })?
}

fn record_outcome(outcome: &mut CommandOutcomeOwner, receipt: &DomainMutationReceipt) {
    outcome.committed(&PublicationReceipt {
        session_id: receipt.session_id(),
        facts: &[],
        domain_commit: Some((receipt.control_seq(), receipt.commit())),
    });
}

fn request_conflict(invocation: &SessionCommandInvocation) -> TurnError {
    TurnError::DomainRequestConflict {
        request_id: invocation.request_id.to_string(),
    }
}

fn matching_receipt(receipt: DomainMutationReceipt, request: &CommandRequest) -> CommandResult {
    let commit = receipt.commit();
    let matches = match (
        &request.authorization,
        commit.first_command_source(),
        commit.source(),
    ) {
        (CommandAuthorization::Ordinary, Some(first), _) => {
            first.invocation_sha256
                == request
                    .invocation
                    .digest()
                    .map_err(|error| TurnError::Invalid(error.to_string()))?
        }
        (
            CommandAuthorization::Ordinary | CommandAuthorization::Agent(_),
            None,
            DomainMutationSource::Command { invocation },
        ) => request.matches_invocation(invocation),
        (CommandAuthorization::Continuation { .. }, _, source) => *source == request.source(),
        _ => false,
    };
    if !matches {
        let request_id = receipt
            .commit()
            .request_id()
            .ok_or_else(|| TurnError::Invariant("command receipt lacks identity".into()))?;
        return Err(TurnError::DomainRequestConflict {
            request_id: request_id.to_string(),
        });
    }
    Ok(receipt)
}

fn check_revision(invocation: &SessionCommandInvocation, control_seq: u64) -> TurnResult<()> {
    let actual = CommandRevision::Durable { control_seq };
    if invocation.expected_revision != actual {
        return Err(TurnError::CommandRevisionConflict {
            expected: invocation.expected_revision,
            actual,
        });
    }
    Ok(())
}
