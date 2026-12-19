//! Live Host continuation admission over ordinary command and mailbox transactions.

use super::*;

mod initial;
use rsi_agent_composition_protocol::{ContinuationCommand, ContributionKind, SessionCommand};
use rsi_agent_session_protocol::MessageDelivery;
use rsi_agent_session_protocol::{
    CommandRevision, ContinuationInput, ContinuationProvenance, ContinuationSource, ContributionId,
    DomainMutationSource, DomainRevision, DomainSnapshot, DomainStateUpdate,
    SessionCommandInvocation,
};
use rsi_agent_turn_protocol::{
    ContinuationAction, ContinuationBinding, ContinuationLease, DomainMutationReceipt,
    SessionContinuations,
};

pub(super) enum ContinuationClaim {
    Ready,
    AwaitingOwner,
    Disarmed,
}

#[derive(Clone, Debug)]
pub(super) enum CommandAuthorization {
    Ordinary(CommandRevision),
    Agent(Arc<AgentCallerAuthority>),
    Continuation {
        expected: CommandRevision,
        lease: ContinuationLease,
        reservation: ContinuationAction,
    },
}

impl CommandAuthorization {
    pub(super) fn source(&self, invocation: SessionCommandInvocation) -> DomainMutationSource {
        match self {
            Self::Ordinary(_) | Self::Agent(_) => DomainMutationSource::Command { invocation },
            Self::Continuation {
                lease, reservation, ..
            } => DomainMutationSource::Continuation {
                invocation,
                domain: lease.binding().domain.clone(),
                owner: lease.binding().owner.clone(),
                reservation: reservation.input().cloned(),
            },
        }
    }

    pub(super) fn same_binding(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Ordinary(a), Self::Ordinary(b)) => a == b,
            (Self::Agent(_), Self::Agent(_)) => true,
            (
                Self::Continuation {
                    expected: left,
                    lease: a,
                    reservation: first,
                },
                Self::Continuation {
                    expected: right,
                    lease: b,
                    reservation: second,
                },
            ) => {
                left == right
                    && a.binding().domain == b.binding().domain
                    && a.binding().owner == b.binding().owner
                    && first == second
            }
            _ => false,
        }
    }

    pub(super) fn authorize(
        &self,
        kernel: &AgentKernel,
        header: &SessionHeader,
        composition: &AgentCompositionPin,
        id: &ContributionId,
    ) -> TurnResult<Arc<dyn SessionCommand>> {
        let command = composition
            .contributions()
            .entries()
            .iter()
            .find_map(|entry| match entry.kind() {
                ContributionKind::Command(command) if entry.id() == id => Some(command),
                _ => None,
            })
            .ok_or_else(|| {
                TurnError::Invalid("command is unavailable in this generation".into())
            })?;
        match self {
            Self::Ordinary(_) if command.is_application() => Ok(()),
            Self::Agent(caller) if command.is_agent_only() => kernel.validate_agent_caller(caller),
            Self::Continuation {
                lease, reservation, ..
            } => {
                kernel.validate_continuation(
                    lease,
                    header,
                    composition,
                    reservation.reserves_round(),
                )?;
                match (command.continuation_kind(), reservation) {
                    (
                        Some(
                            ContinuationCommand::Reserve | ContinuationCommand::RecoverableReserve,
                        ),
                        ContinuationAction::Reserve(input),
                    ) if input.owner == lease.binding().owner => input
                        .validate()
                        .map_err(|error| TurnError::Invalid(error.to_string())),
                    (Some(ContinuationCommand::Dispatch), ContinuationAction::Dispatch)
                    | (Some(ContinuationCommand::Settle), ContinuationAction::Settle) => Ok(()),
                    _ => Err(TurnError::Invalid(
                        "internal command reservation contract differs".into(),
                    )),
                }
            }
            Self::Ordinary(_) | Self::Agent(_) => Err(TurnError::Invalid(
                "command does not accept this caller".into(),
            )),
        }?;
        Ok(command.callback().clone())
    }

    pub(super) fn check_revision(&self, control_seq: u64) -> TurnResult<CommandRevision> {
        let actual = CommandRevision::Durable { control_seq };
        match self {
            Self::Continuation {
                expected,
                reservation,
                ..
            } if reservation.reserves_round() && *expected != actual => Err(TurnError::SessionBusy),
            Self::Ordinary(expected) | Self::Continuation { expected, .. }
                if *expected != actual =>
            {
                Err(TurnError::CommandRevisionConflict {
                    expected: *expected,
                    actual,
                })
            }
            // An Agent tool pins the domain revisions it proposes, not the root inbox.
            _ => Ok(actual),
        }
    }

    pub(super) fn check_live(
        &self,
        kernel: &AgentKernel,
        session: &PreparedResumeSession,
    ) -> TurnResult<()> {
        match self {
            Self::Ordinary(_) => Ok(()),
            Self::Agent(caller) => kernel.validate_agent_caller(caller),
            Self::Continuation {
                lease, reservation, ..
            } => {
                let (header, composition) = kernel.inner.resume_issuer.inspect(session)?;
                kernel.validate_continuation(
                    lease,
                    header,
                    composition,
                    reservation.reserves_round(),
                )
            }
        }
    }

    pub(super) fn validate_updates(&self, updates: &[DomainStateUpdate]) -> TurnResult<()> {
        if let Self::Continuation { lease, .. } = self
            && (updates.len() != 1 || updates[0].snapshot().identity() != &lease.binding().domain)
        {
            return Err(TurnError::Invalid(
                "continuation command must replace only its bound domain".into(),
            ));
        }
        Ok(())
    }
}

#[async_trait]
impl SessionContinuations for AgentKernel {
    async fn arm(
        &self,
        session: SubmitSession,
        binding: ContinuationBinding,
    ) -> TurnResult<ContinuationLease> {
        self.create_continuation_lease(session, binding, true).await
    }

    async fn retain_for_settlement(
        &self,
        session: SubmitSession,
        binding: ContinuationBinding,
    ) -> TurnResult<ContinuationLease> {
        self.create_continuation_lease(session, binding, false)
            .await
    }

    async fn arm_for_recovery(
        &self,
        session: SubmitSession,
        binding: ContinuationBinding,
    ) -> TurnResult<ContinuationLease> {
        let lease = self.arm(session, binding).await?;
        self.request_ready_scan();
        Ok(lease)
    }

    async fn reserve_initial(
        &self,
        lease: &ContinuationLease,
        session: PreparedFreshSession,
        invocation: SessionCommandInvocation,
        input: ContinuationInput,
    ) -> TurnResult<MessageReceipt> {
        let result = self
            .reserve_initial_continuation(lease, session, invocation, input)
            .await;
        if result
            .as_ref()
            .is_err_and(|error| !error.is_continuation_contention())
        {
            lease.revoke();
        }
        result
    }

    async fn wait_idle(
        &self,
        lease: &ContinuationLease,
        cancellation: CancellationToken,
    ) -> TurnResult<()> {
        let (header, composition) = self.inner.continuation_issuer.inspect(lease)?;
        let root = header.agent_root_id();
        loop {
            self.validate_continuation(lease, header, composition, true)?;
            // Subscribe to membership before the subtree read and to every current
            // descendant before the idle recheck. Child completion must wake a parent.
            let mut changes = vec![
                self.inner.session_changes.tree(root),
                self.inner.session_changes.session(lease.session_id()),
            ];
            match self
                .inner
                .store
                .read_agent_subtree_snapshot(lease.session_id())
                .await
            {
                Ok(tree) => {
                    changes.extend(
                        tree.descendants.iter().map(|child| {
                            self.inner.session_changes.session(&child.status.session_id)
                        }),
                    );
                }
                Err(StoreError::NotFound(_)) => {}
                Err(error) => return Err(turn_store_error(error)),
            }
            let peers = self
                .continuation_peers(lease)
                .iter()
                .map(ContinuationLease::disarmed_token)
                .collect::<Vec<_>>();
            if self.automatic_turn_selected(lease)
                && self.automatic_session_idle(lease.session_id()).await?
            {
                return Ok(());
            }
            let changes = futures_util::future::select_all(
                changes.iter_mut().map(|change| Box::pin(change.changed())),
            );
            let peers = async {
                if peers.is_empty() {
                    std::future::pending::<()>().await;
                } else {
                    futures_util::future::select_all(
                        peers.iter().map(|peer| Box::pin(peer.cancelled())),
                    )
                    .await;
                }
            };
            tokio::select! {
                () = cancellation.cancelled() => return Err(TurnError::Cancelled),
                () = lease.disarmed() => return Err(TurnError::ContinuationDisarmed),
                () = self.inner.submission_admission.closed.cancelled() => return Err(TurnError::ShuttingDown),
                _ = changes => {},
                () = peers => {},
            }
        }
    }

    async fn execute(
        &self,
        lease: &ContinuationLease,
        session: PreparedResumeSession,
        invocation: SessionCommandInvocation,
        reservation: ContinuationAction,
    ) -> TurnResult<DomainMutationReceipt> {
        let result = self
            .execute_command_authorized(
                session,
                invocation.command,
                invocation.request_id,
                invocation.arguments,
                CommandAuthorization::Continuation {
                    expected: invocation.expected_revision,
                    lease: lease.clone(),
                    reservation,
                },
            )
            .await;
        match result {
            Ok(receipt) => {
                let update = receipt.commit().updates().first().ok_or_else(|| {
                    TurnError::Invariant("continuation receipt has no domain update".into())
                })?;
                self.inner
                    .continuation_issuer
                    .set_revision(lease, update.revision())?;
                Ok(receipt)
            }
            Err(error) => {
                if !error.is_continuation_contention() {
                    lease.revoke();
                }
                Err(error)
            }
        }
    }

    async fn query(
        &self,
        lease: &ContinuationLease,
        request_id: &rsi_agent_session_protocol::DomainRequestId,
    ) -> TurnResult<Option<DomainMutationReceipt>> {
        self.inner.continuation_issuer.inspect(lease)?;
        let receipt = self.domain_request(lease.session_id(), request_id).await?;
        if receipt.as_ref().is_some_and(|receipt| !matches!(receipt.commit().source(), DomainMutationSource::Continuation { domain, owner, .. }
            if domain == &lease.binding().domain && owner == &lease.binding().owner)) {
            return Err(TurnError::DomainRequestConflict { request_id: request_id.to_string() });
        }
        Ok(receipt)
    }

    async fn discard_if_pending(
        &self,
        lease: &ContinuationLease,
        message_id: &MessageId,
    ) -> TurnResult<MessageReceipt> {
        let (header, composition) = self.inner.continuation_issuer.inspect(lease)?;
        self.validate_continuation(lease, header, composition, false)?;
        let _admission = self
            .inner
            .submission_admission
            .acquire(lease.session_id())
            .await?;
        self.fence_pending_terminal(lease.session_id()).await?;
        let scan = read_mailbox_selection(
            &self.inner,
            lease.session_id(),
            MailboxSelection::Exact(message_id.clone()),
        )
        .await?;
        let entry = scan
            .selected
            .map(crate::observation::durable_message_entry)
            .ok_or_else(|| TurnError::MessageNotFound {
                session: lease.session_id().to_string(),
                message: message_id.to_string(),
            })?;
        if !matches!(&entry.message.source, AgentMessageSource::Continuation { source }
            if source.domain == lease.binding().domain && source.owner == lease.binding().owner)
        {
            return Err(TurnError::Invalid(
                "pending-only discard selected another continuation owner".into(),
            ));
        }
        self.discard_continuation_admitted(
            lease.session_id(),
            (scan.durable_fact_seq, scan.durable_control_seq),
            &entry,
            MessageDiscardReason::ContinuationDisarmed,
        )
        .await
    }
}

fn check_bound_snapshot(
    snapshot: Option<&DomainSnapshot>,
    binding: &ContinuationBinding,
) -> TurnResult<()> {
    let snapshot = snapshot
        .filter(|state| state.identity() == &binding.domain)
        .ok_or(TurnError::ContinuationDisarmed)?;
    if snapshot
        .sha256()
        .map_err(|error| TurnError::Invalid(error.to_string()))?
        != binding.snapshot_sha256
    {
        return Err(TurnError::ContinuationDisarmed);
    }
    Ok(())
}

impl AgentKernel {
    async fn create_continuation_lease(
        &self,
        session: SubmitSession,
        binding: ContinuationBinding,
        armed: bool,
    ) -> TurnResult<ContinuationLease> {
        if !lock_state(&self.inner).accepting {
            return Err(TurnError::ShuttingDown);
        }
        let _admission = self
            .inner
            .submission_admission
            .acquire(session.session_id())
            .await?;
        let (header, composition) = self.continuation_session(&session)?;
        let _execution = if armed {
            execution_admission::admit(header, session.execution())?
        } else {
            None
        };
        self.check_continuation_binding(&session, composition, &binding)
            .await?;
        // Shutdown closes admission under this same lock before revoking the
        // registry. No asynchronous binding read may publish a lease afterwards.
        let state = lock_state(&self.inner);
        if !state.accepting {
            return Err(TurnError::ShuttingDown);
        }
        let mut leases = self
            .inner
            .continuations
            .lock()
            .expect("continuation registry poisoned");
        leases.retain(|_, entry| entry.upgrade().is_some());
        if leases
            .get(&(header.session_id().clone(), binding.domain.id().to_owned()))
            .and_then(rsi_agent_turn_protocol::WeakContinuationLease::upgrade)
            .is_some()
        {
            return Err(TurnError::Invalid(
                "Session domain already has a retained continuation owner".into(),
            ));
        }
        for ((session_id, _), other) in leases.iter() {
            if session_id == header.session_id()
                && let Some(other) = other.upgrade()
            {
                let (other_header, other_composition) =
                    self.inner.continuation_issuer.inspect(&other)?;
                if other_header != header || !other_composition.same_generation(composition) {
                    return Err(TurnError::ContinuationDisarmed);
                }
            }
        }
        if leases.len() >= 128
            || leases
                .keys()
                .filter(|(_, domain)| domain == binding.domain.id())
                .count()
                >= 64
        {
            return Err(TurnError::Capacity);
        }
        let lease = self.inner.continuation_issuer.issue(
            header.clone(),
            composition.clone(),
            binding,
            session.execution().cloned(),
        );
        if !armed {
            lease.revoke();
        }
        leases.insert(
            (
                header.session_id().clone(),
                lease.binding().domain.id().to_owned(),
            ),
            lease.downgrade(),
        );
        Ok(lease)
    }
}

impl AgentKernel {
    async fn check_continuation_binding(
        &self,
        session: &SubmitSession,
        composition: &AgentCompositionPin,
        binding: &ContinuationBinding,
    ) -> TurnResult<()> {
        match session {
            SubmitSession::Fresh(prepared) => {
                if binding.revision.get() != 0 {
                    return Err(TurnError::Invalid(
                        "draft continuation requires an unpublished domain revision".into(),
                    ));
                }
                check_bound_snapshot(
                    prepared.baseline().initial_state(binding.domain.id()),
                    binding,
                )
            }
            SubmitSession::Resume(_) => {
                let page = observation::read_domain_states_bounded(
                    &self.inner,
                    session.session_id(),
                    None,
                )
                .await
                .map_err(turn_store_error)?;
                let state = page.states.iter().find(|state| {
                    state.snapshot.identity().id() == binding.domain.id()
                        && state.head.revision == binding.revision
                });
                check_bound_snapshot(state.map(|state| &state.snapshot), binding)?;
                composition
                    .domains()
                    .validate_complete_states(page.states.iter().map(|state| &state.snapshot))
                    .map_err(|error| turn_composition_error(error.into()))
            }
        }
    }

    fn continuation_session<'a>(
        &self,
        session: &'a SubmitSession,
    ) -> TurnResult<(&'a SessionHeader, &'a AgentCompositionPin)> {
        match session {
            SubmitSession::Fresh(prepared) => Ok((prepared.header(), prepared.composition())),
            SubmitSession::Resume(prepared) => self.inner.resume_issuer.inspect(prepared),
        }
    }

    fn validate_continuation(
        &self,
        lease: &ContinuationLease,
        header: &SessionHeader,
        composition: &AgentCompositionPin,
        armed: bool,
    ) -> TurnResult<()> {
        let (expected_header, expected_composition) =
            self.inner.continuation_issuer.inspect(lease)?;
        if (armed && !lease.is_armed())
            || expected_header != header
            || !expected_composition.same_generation(composition)
        {
            return Err(TurnError::ContinuationDisarmed);
        }
        if armed {
            execution_admission::admit(header, lease.execution())?;
        }
        let current = self
            .inner
            .continuations
            .lock()
            .expect("continuation registry poisoned")
            .get(&(
                header.session_id().clone(),
                lease.binding().domain.id().to_owned(),
            ))
            .and_then(rsi_agent_turn_protocol::WeakContinuationLease::upgrade);
        if !current.is_some_and(|current| current.same_lease(lease)) {
            return Err(TurnError::ContinuationDisarmed);
        }
        Ok(())
    }

    pub(super) async fn continuation_claim(
        &self,
        session: &SessionId,
        message: &MessageId,
        source: &ContinuationSource,
        prepared: Option<&PreparedResumeSession>,
    ) -> TurnResult<ContinuationClaim> {
        let lease = self
            .inner
            .continuations
            .lock()
            .expect("continuation registry poisoned")
            .get(&(session.clone(), source.domain.id().to_owned()))
            .and_then(rsi_agent_turn_protocol::WeakContinuationLease::upgrade);
        if lease.as_ref().is_some_and(|lease| !lease.is_armed()) {
            return Ok(ContinuationClaim::Disarmed);
        }
        if let (Some(lease), Some(prepared)) = (&lease, prepared) {
            let (header, composition) = self.inner.resume_issuer.inspect(prepared)?;
            if self
                .validate_continuation(lease, header, composition, true)
                .is_err()
            {
                return Ok(ContinuationClaim::Disarmed);
            }
        }
        let Some((_, current)) = self.domain_state(session, source.domain.id()).await? else {
            return Ok(ContinuationClaim::Disarmed);
        };
        if current.snapshot.identity() != &source.domain {
            return Ok(ContinuationClaim::Disarmed);
        }
        if lease
            .as_ref()
            .is_some_and(|lease| lease.guards(source, current.revision))
        {
            return Ok(ContinuationClaim::Ready);
        }
        let ContinuationProvenance::Command { request_id } = &source.provenance else {
            return Ok(ContinuationClaim::Disarmed);
        };
        if current.revision < source.reserved_revision {
            return Ok(ContinuationClaim::Disarmed);
        }
        let Some(receipt) = self.domain_request(session, request_id).await? else {
            return Ok(ContinuationClaim::Disarmed);
        };
        let DomainMutationSource::Continuation {
            invocation,
            domain,
            owner,
            reservation: Some(input),
        } = receipt.commit().source()
        else {
            return Ok(ContinuationClaim::Disarmed);
        };
        if domain != &source.domain
            || owner != &source.owner
            || input.owner != source.owner
            || &input.message_id != message
            || input.round != source.round
            || input.text_sha256() != source.text_sha256
            || !receipt.commit().updates().iter().any(|update| {
                update.revision() == source.reserved_revision
                    && update.snapshot().identity() == domain
                    && (current.revision != source.reserved_revision
                        || update.snapshot() == &current.snapshot)
            })
        {
            return Ok(ContinuationClaim::Disarmed);
        }
        let cold;
        let selected = if let Some(prepared) = prepared {
            prepared
        } else {
            cold = self.prepare_resume(session).await?;
            &cold
        };
        let (_, composition) = self.inner.resume_issuer.inspect(selected)?;
        let recoverable = composition.contributions().entries().iter().any(|entry| {
            entry.id() == &invocation.command
                && matches!(entry.kind(), ContributionKind::Command(command)
                if command.continuation_kind() == Some(ContinuationCommand::RecoverableReserve)
                    && (current.revision == source.reserved_revision
                        || std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            command.callback().retains_pending_input(&current.snapshot, input)
                        })).unwrap_or(false)))
        });
        Ok(match lease {
            _ if !recoverable => ContinuationClaim::Disarmed,
            None => ContinuationClaim::AwaitingOwner,
            Some(lease)
                if lease.is_armed()
                    && lease.binding().owner == source.owner
                    && lease.binding().domain == source.domain
                    && (lease.guards(source, source.reserved_revision)
                        || (source.reserved_revision..=current.revision)
                            .contains(&lease.binding().revision)) =>
            {
                ContinuationClaim::Ready
            }
            Some(_) => ContinuationClaim::Disarmed,
        })
    }

    pub(super) async fn discard_continuation_admitted(
        &self,
        session: &SessionId,
        watermarks: (u64, u64),
        entry: &DurableMessageEntry,
        reason: MessageDiscardReason,
    ) -> TurnResult<MessageReceipt> {
        if entry.state != MessageState::Pending {
            return Ok(message_receipt(session, watermarks.0, entry));
        }
        let seq = watermarks
            .1
            .checked_add(1)
            .ok_or_else(|| TurnError::Invariant("control sequence exhausted".into()))?;
        let control = AgentControlRecord::new(
            seq,
            self.inner.clock.now_ms().max(1),
            AgentControlRecordBody::MessageDiscarded {
                message_id: entry.message.message_id.clone(),
                reason,
            },
        )
        .map_err(|error| TurnError::Invalid(error.to_string()))?;
        self.commit_agent_with_flush_conflict_retry(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: session.clone(),
                expected_fact_seq: watermarks.0,
                expected_control_seq: watermarks.1,
                header: None,
                facts: Vec::new(),
                controls: vec![control],
            }],
            required_active_activations: Vec::new(),
            quiescent_descendants_of: None,
        })
        .await?
        .map_err(turn_store_error)?;
        Ok(MessageReceipt {
            session_id: session.clone(),
            message_id: entry.message.message_id.clone(),
            accepted_control_seq: entry.accepted_control_seq,
            observed_fact_seq: watermarks.0,
            state: MessageState::Discarded {
                reason,
                control_seq: seq,
            },
        })
    }

    pub(super) async fn discard_stale_continuation(
        &self,
        session: &SessionId,
        message: &MessageId,
    ) -> TurnResult<bool> {
        let _admission = self.inner.submission_admission.acquire(session).await?;
        self.fence_pending_terminal(session).await?;
        let scan = read_mailbox_selection(
            &self.inner,
            session,
            MailboxSelection::Exact(message.clone()),
        )
        .await?;
        let Some(entry) = scan.selected.map(crate::observation::durable_message_entry) else {
            return Ok(false);
        };
        if let AgentMessageSource::Continuation { source } = &entry.message.source
            && entry.state == MessageState::Pending
        {
            match self
                .continuation_claim(session, message, source, None)
                .await?
            {
                ContinuationClaim::Ready => return Ok(false),
                ContinuationClaim::AwaitingOwner => return Ok(true),
                ContinuationClaim::Disarmed => {}
            }
            self.discard_continuation_admitted(
                session,
                (scan.durable_fact_seq, scan.durable_control_seq),
                &entry,
                MessageDiscardReason::ContinuationDisarmed,
            )
            .await?;
            return Ok(true);
        }
        Ok(false)
    }
}

impl AgentKernel {
    pub(super) fn session_continuations(&self, session: &SessionId) -> Vec<ContinuationLease> {
        let mut registry = self
            .inner
            .continuations
            .lock()
            .expect("continuation registry poisoned");
        let mut expired = Vec::new();
        let live = registry
            .range((session.clone(), String::new())..)
            .take_while(|((id, _), _)| id == session)
            .filter_map(|(key, weak)| {
                weak.upgrade().or_else(|| {
                    expired.push(key.clone());
                    None
                })
            })
            .collect();
        for key in expired {
            registry.remove(&key);
        }
        live
    }

    fn continuation_peers(&self, lease: &ContinuationLease) -> Vec<ContinuationLease> {
        self.session_continuations(lease.session_id())
            .into_iter()
            .filter(|other| !other.same_lease(lease) && other.is_armed())
            .collect()
    }

    pub(super) fn automatic_turn_selected(&self, lease: &ContinuationLease) -> bool {
        let own = lease
            .demand()
            .map(|stamp| (stamp, lease.binding().domain.id()));
        let Some(own) = own else {
            return true;
        };
        !self.continuation_peers(lease).iter().any(|other| {
            other
                .demand()
                .is_some_and(|stamp| (stamp, other.binding().domain.id()) < own)
        })
    }

    pub(super) async fn automatic_session_idle(&self, session: &SessionId) -> TurnResult<bool> {
        if lock_state(&self.inner)
            .sessions
            .get(session)
            .is_some_and(SessionRuntime::has_open_turn)
        {
            return Ok(false);
        }
        let tree = match self.inner.store.read_agent_subtree_snapshot(session).await {
            Ok(tree) => tree,
            Err(StoreError::NotFound(_)) => return Ok(true),
            Err(error) => return Err(turn_store_error(error)),
        };
        if std::iter::once(&tree.session)
            .chain(tree.descendants.iter().map(|child| &child.status))
            .any(super::observation::has_live_work)
        {
            return Ok(false);
        }
        let inbox = self
            .inner
            .store
            .read_agent_mailbox_summary(session)
            .await
            .map_err(turn_store_error)?;
        Ok(inbox.pending_count == 0
            || (!inbox.inbox_paused
                && inbox.pending_count == inbox.injected_commands
                && inbox.pending_count < MAXIMUM_PENDING_AGENT_MESSAGES))
    }
}
