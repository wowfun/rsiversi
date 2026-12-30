//! Resident review authority and the single durable pre-start publication path.
use super::*;
use rsi_agent_session_protocol::{
    ApprovalPromptPolicy, CommandArguments, CommandRevision, ContributionId, DomainIdentity,
    DomainMutationSource, DomainRequestId, DomainSnapshot, DomainStateCommit, DomainStateUpdate,
    ModelSelection, SessionCommandInvocation, SessionPermission, auto_review::*,
};
use rsi_agent_store_protocol::{StoreDomainStatePage, StoreSessionWatermarks};
use rsi_agent_turn_protocol::{ResponsePolicy, ResponseResolution, SessionCommands};

#[derive(Clone)]
pub(super) struct Authority {
    prompt: ApprovalPromptPolicy,
    withdrawn: CancellationToken,
}

fn domain_error(error: rsi_agent_session_protocol::SessionError) -> TurnError {
    match error {
        rsi_agent_session_protocol::SessionError::Invalid(reason) => TurnError::Invalid(reason),
        other => invalid(other),
    }
}

fn unavailable() -> TurnError {
    TurnError::Invalid(UNAVAILABLE.into())
}

fn invalid(error: impl fmt::Display) -> TurnError {
    TurnError::Invalid(error.to_string())
}

impl Authority {
    pub(super) fn new(prompt: ApprovalPromptPolicy) -> Self {
        Self {
            prompt,
            withdrawn: CancellationToken::new(),
        }
    }
}

pub(super) fn selection(
    header: &SessionHeader,
    snapshot: Option<&DomainSnapshot>,
) -> TurnResult<Option<ApprovalPromptPolicy>> {
    let selection = snapshot
        .map(SessionPermission::from_snapshot)
        .transpose()
        .map_err(invalid)?
        .flatten();
    Ok(selection
        .as_ref()
        .or(header.settings().permission())
        .filter(|p| p.is_auto())
        .map(|p| {
            if header.execution_owner().is_some() {
                ApprovalPromptPolicy::Never
            } else {
                p.approval
            }
        }))
}

pub(super) fn fresh(prepared: &PreparedFreshSession) -> TurnResult<Option<ApprovalPromptPolicy>> {
    selection(
        prepared.header(),
        prepared.baseline().initial_state(SessionPermission::DOMAIN),
    )
}

impl AgentKernel {
    pub(super) fn safe_calls(&self) -> TurnResult<bool> {
        let snapshot = self
            .inner
            .auto_review
            .as_ref()
            .and_then(|s| s.get().ok())
            .filter(|s| s.value["enabled"] == true)
            .ok_or_else(unavailable)?;
        Ok(snapshot.value["safe_calls"] != false)
    }

    pub(super) fn check_review(&self, review: Option<&Authority>) -> TurnResult<()> {
        if let Some(review) = review {
            if review.withdrawn.is_cancelled() {
                return Err(unavailable());
            }
            self.safe_calls()?;
        }
        Ok(())
    }

    pub(super) fn review_selection(
        &self,
        header: &SessionHeader,
        page: &StoreDomainStatePage,
    ) -> TurnResult<Option<ApprovalPromptPolicy>> {
        let snapshot = page
            .states
            .iter()
            .find(|s| s.head.identity.id() == SessionPermission::DOMAIN)
            .map(|s| &s.snapshot);
        let selected = selection(header, snapshot)?;
        if selected.is_some() {
            self.safe_calls()?;
        }
        Ok(selected)
    }

    pub(super) fn install_selection(&self, id: &SessionId, review: Option<Authority>) {
        let mut state = lock_state(&self.inner);
        let Some(session) = state.sessions.get_mut(id) else {
            return;
        };
        if let Some(previous) = session.review.take() {
            // Accepted Turns keep their frozen sandbox. Leaving Auto cannot turn
            // any of their outstanding full-access calls into ordinary starts.
            previous.withdrawn.cancel();
        }
        if let Some(current) = &review {
            for turn in session.turns.values_mut() {
                if turn.review.is_none() {
                    turn.review = Some(current.clone());
                }
            }
        }
        session.review = review;
    }

    pub(super) async fn watch_auto_review(&self) {
        let Some(scope) = &self.inner.auto_review else {
            return;
        };
        let mut revision = None;
        let mut enabled = false;
        loop {
            let result = tokio::select! {
                () = self.inner.stop_settlement.cancelled() => return,
                snapshot = scope.wait_for_change(revision) => snapshot,
            };
            let snapshot = result.ok();
            let retired = snapshot.is_none();
            let disabled = retired
                || snapshot
                    .as_ref()
                    .is_some_and(|s| s.value["enabled"] != true);
            if disabled && (enabled || retired) {
                let mut ids = self.inner.session_changes.observed_sessions();
                for (id, session) in &lock_state(&self.inner).sessions {
                    if let Some(review) = &session.review {
                        review.withdrawn.cancel();
                        ids.insert(id.clone());
                    }
                }
                for id in ids {
                    // A racing owner command wins. The withdrawn authority remains
                    // unexecutable on any conflict or unavailable composition.
                    let _ = self.narrow_session(&id).await;
                }
            }
            if retired {
                return;
            }
            enabled = !disabled;
            revision = snapshot.map(|s| s.revision);
        }
    }

    async fn narrow_session(&self, id: &SessionId) -> TurnResult<()> {
        let page = observation::read_domain_state_page_bounded(
            &self.inner,
            id,
            None,
            Some(SessionPermission::DOMAIN),
        )
        .await
        .map_err(turn_store_error)?;
        let selected = page
            .states
            .first()
            .map(|s| SessionPermission::from_snapshot(&s.snapshot))
            .transpose()
            .map_err(invalid)?
            .flatten();
        if selected.as_ref().is_some_and(|p| !p.is_auto()) {
            return Ok(());
        }
        let session = self.prepare_session(id, None, false).await?;
        let Some(current) = selected
            .as_ref()
            .or(session.header().settings().permission())
            .filter(|p| p.is_auto())
        else {
            return Ok(());
        };
        let mut next = SessionPermission::standard("workspace-write").map_err(invalid)?;
        next.sandbox = SessionPermission::narrower_sandbox(current.sandbox, next.sandbox);
        if next.sandbox == rsi_sandbox::SandboxMode::ReadOnly {
            next.preset = "read-only".into();
        }
        next.approval = current.approval;
        let control_seq = page.durable_control_seq;
        self.execute(
            session,
            SessionCommandInvocation {
                command: ContributionId::new(SessionPermission::COMMAND).map_err(invalid)?,
                request_id: DomainRequestId::new(format!("auto-disable-{control_seq}"))
                    .map_err(invalid)?,
                expected_revision: CommandRevision::Durable { control_seq },
                arguments: CommandArguments::new(serde_json::to_value(next).map_err(invalid)?)
                    .map_err(invalid)?,
            },
        )
        .await?;
        Ok(())
    }

    pub(super) fn review_policy(&self, claim: &TurnClaim) -> TurnResult<Option<ResponsePolicy>> {
        let state = lock_state(&self.inner);
        let Some(review) = &state.validate_claim(claim)?.review else {
            return Ok(None);
        };
        if review.withdrawn.is_cancelled() {
            return Err(unavailable());
        }
        Ok(Some(ResponsePolicy {
            prompt: review.prompt,
            safe_calls: self.safe_calls()?,
            withdrawn: review.withdrawn.clone(),
        }))
    }

    pub(super) fn guard_start(&self, claim: &TurnClaim, turn: &TurnControl) -> TurnResult<()> {
        if turn.review.is_some() {
            self.check_review(turn.review.as_ref())?;
            if turn.tool_source.as_ref().and_then(|s| s.reviewed_claim) != Some(claim.claim_id()) {
                return Err(TurnError::Invalid("AUTO_REVIEW_FAILED".into()));
            }
        }
        Ok(())
    }

    pub(super) async fn commit_review(
        &self,
        claim: &TurnClaim,
        source: &EffectId,
        action: Action,
    ) -> TurnResult<Checkpoint> {
        let id = claim.session_id();
        let admission = self.inner.submission_admission.acquire(id).await?;
        let (fact_anchor, calls, pending) = {
            let state = lock_state(&self.inner);
            let turn = state.validate_claim(claim)?;
            if turn.cancel_requested {
                return Err(TurnError::Cancelled);
            }
            self.check_review(Some(turn.review.as_ref().ok_or_else(unavailable)?))?;
            let batch = turn
                .tool_source
                .as_ref()
                .filter(|s| s.pending_source() == Some(source))
                .ok_or(TurnError::StaleClaim)?;
            (
                batch.fact_anchor,
                batch.pending_count(),
                !state.sessions[id].pending.is_empty(),
            )
        };
        if pending {
            self.flush_resident_admitted(id).await?;
        }
        let page = observation::read_domain_state_page_bounded(
            &self.inner,
            id,
            None,
            Some(DomainIdentity::AUTO_REVIEW.id()),
        )
        .await
        .map_err(turn_store_error)?;
        let (revision, mut head) = match page.states.first() {
            Some(state) => (
                state.head.revision,
                Head::from_snapshot(&state.snapshot).map_err(invalid)?,
            ),
            None => Default::default(),
        };
        let mut retained = Vec::new();
        let grant = match action {
            Action::Begin(reviewer) => {
                head.begin(
                    Attempt {
                        source: source.clone(),
                        fact_anchor,
                        reviewer,
                    },
                    calls,
                )
                .map_err(domain_error)?;
                false
            }
            Action::Finish(resolution) => {
                let ResponseResolution {
                    decision,
                    instructions,
                    reset_denials,
                    segment,
                } = resolution;
                if reset_denials {
                    head.checkpoint.denials = 0;
                }
                if let Some(summary) = instructions {
                    head.checkpoint.instructions = Some(summary);
                }
                let byte_len = u32::try_from(segment.len()).map_err(|_| invalid(EXHAUSTED))?;
                if !head.admits(calls, byte_len) {
                    return Err(invalid(EXHAUSTED));
                }
                let object = self
                    .inner
                    .store
                    .put_cas(Arc::from(segment))
                    .await
                    .map_err(turn_store_error)?;
                head.finish(Segment {
                    badge: Badge {
                        source: source.clone(),
                        fact_anchor,
                        decision,
                    },
                    sha256: object.sha256.clone(),
                    calls,
                    byte_len,
                })
                .map_err(domain_error)?;
                retained.push(object);
                decision.failure().is_none()
            }
        };
        let update = DomainStateUpdate::new(revision, head.snapshot().map_err(domain_error)?)
            .map_err(invalid)?;
        let commit = DomainStateCommit::new(
            None,
            DomainMutationSource::AutoReview {
                turn_id: claim.turn_id().clone(),
            },
            vec![update],
        )
        .map_err(invalid)?;
        self.append_session_control_retaining_cas(
            admission,
            StoreSessionWatermarks {
                session_id: id.clone(),
                durable_fact_seq: page.durable_fact_seq,
                durable_control_seq: page.durable_control_seq,
            },
            AgentControlRecordBody::DomainStateCommitted { commit },
            retained,
        )
        .await?;
        if grant {
            let mut state = lock_state(&self.inner);
            let turn = state.validate_claim(claim)?;
            self.check_review(turn.review.as_ref())?;
            if turn.cancel_requested {
                return Err(TurnError::Cancelled);
            }
            let turn = state
                .sessions
                .get_mut(id)
                .unwrap()
                .turns
                .get_mut(claim.turn_id())
                .unwrap();
            let batch = turn
                .tool_source
                .as_mut()
                .filter(|s| s.pending_source() == Some(source))
                .ok_or(TurnError::StaleClaim)?;
            Arc::make_mut(batch).reviewed_claim = Some(claim.claim_id());
        }
        Ok(head.checkpoint)
    }
}

pub(super) enum Action {
    Begin(Option<ModelSelection>),
    Finish(ResponseResolution),
}
