//! Resident review authority and the single durable pre-start publication path.
use super::*;
use rsi_agent_session_protocol::{
    ApprovalPromptPolicy, CommandArguments, CommandRevision, ContributionId, DomainIdentity,
    DomainMutationSource, DomainRequestId, DomainSnapshot, DomainStateCommit, DomainStateUpdate,
    ModelSelection, SessionCommandInvocation, SessionPermission,
    auto_review::{Attempt, Badge, Decision, EXHAUSTED, Head, UNAVAILABLE},
};
use rsi_agent_store_protocol::{PreparedCasObject, StoreDomainStatePage, StoreSessionWatermarks};
use rsi_agent_turn_protocol::{
    ResponsePolicy, ResponseResolution, ResponseReview, SessionCommands,
};

use rsi_settings_protocol::SettingsScope;

pub(super) struct ReviewSettings {
    scope: Arc<dyn SettingsScope>,
    enabled: watch::Receiver<bool>,
}

impl ReviewSettings {
    pub(super) fn new(scope: Arc<dyn SettingsScope>) -> Option<Self> {
        let enabled = scope.watch_flag("enabled").ok()?;
        Some(Self { scope, enabled })
    }
}

pub(super) struct Authority {
    prompt: ApprovalPromptPolicy,
    activation: watch::Receiver<bool>,
    safe_calls: watch::Receiver<bool>,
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
    pub(super) fn new(
        prompt: ApprovalPromptPolicy,
        activation: watch::Receiver<bool>,
        safe_calls: watch::Receiver<bool>,
    ) -> Self {
        Self {
            prompt,
            activation,
            safe_calls,
            withdrawn: CancellationToken::new(),
        }
    }

    fn current(&self) -> bool {
        // Only an enabled receiver is admitted. Any transition ends that interval.
        matches!(self.activation.has_changed(), Ok(false))
    }

    fn check(&self) -> TurnResult<()> {
        if self.current() && !self.withdrawn.is_cancelled() {
            Ok(())
        } else {
            Err(unavailable())
        }
    }
}

pub(super) fn check_review(review: Option<&Authority>) -> TurnResult<()> {
    if let Some(review) = review {
        review.check()?;
    }
    Ok(())
}

pub(super) struct Permission {
    pub(super) review: Option<ApprovalPromptPolicy>,
    pub(super) sandbox: rsi_sandbox::SandboxMode,
}

pub(super) fn selection(
    header: &SessionHeader,
    snapshot: Option<&DomainSnapshot>,
) -> TurnResult<Permission> {
    let selection = snapshot
        .map(SessionPermission::from_snapshot)
        .transpose()
        .map_err(invalid)?
        .flatten();
    let review = selection
        .as_ref()
        .or(header.settings().permission())
        .filter(|p| p.is_auto())
        .map(|p| {
            if header.execution_owner().is_some() {
                ApprovalPromptPolicy::Never
            } else {
                p.approval
            }
        });
    Ok(Permission {
        review,
        sandbox: selection.map_or(header.settings().sandbox(), |value| value.sandbox),
    })
}

pub(super) fn fresh(prepared: &PreparedFreshSession) -> TurnResult<Option<ApprovalPromptPolicy>> {
    selection(
        prepared.header(),
        prepared.baseline().initial_state(SessionPermission::DOMAIN),
    )
    .map(|permission| permission.review)
}

pub(super) fn page_permission(
    header: &SessionHeader,
    page: &StoreDomainStatePage,
) -> TurnResult<Permission> {
    let snapshot = page
        .states
        .iter()
        .find(|s| s.head.identity.id() == SessionPermission::DOMAIN)
        .map(|s| &s.snapshot);
    selection(header, snapshot)
}

impl AgentKernel {
    fn review_settings(&self) -> TurnResult<&ReviewSettings> {
        self.inner.auto_review.as_ref().ok_or_else(unavailable)
    }

    pub(super) fn ensure_auto_enabled(&self) -> TurnResult<()> {
        let enabled = &self.review_settings()?.enabled;
        if *enabled.borrow() && enabled.has_changed().is_ok() {
            Ok(())
        } else {
            Err(unavailable())
        }
    }

    pub(super) fn bind_review(
        &self,
        prompt: Option<ApprovalPromptPolicy>,
    ) -> TurnResult<Option<Arc<Authority>>> {
        let Some(prompt) = prompt else {
            return Ok(None);
        };
        let settings = self.review_settings()?;
        let mut activation = settings.enabled.clone();
        if !*activation.borrow_and_update() {
            return Err(unavailable());
        }
        // Subscribing after enablement observes the entire Settings publication,
        // even if the same edit both enabled Auto and turned off exemptions.
        let safe_calls = settings
            .scope
            .watch_flag("safe_calls")
            .map_err(|_| unavailable())?;
        let authority = Authority::new(prompt, activation, safe_calls);
        if !authority.current() {
            return Err(unavailable());
        }
        Ok(Some(Arc::new(authority)))
    }

    pub(super) fn install_selection(&self, id: &SessionId, review: Option<Arc<Authority>>) {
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
        let Some(settings) = &self.inner.auto_review else {
            return;
        };
        let mut enabled = settings.enabled.clone();
        let mut previous = *enabled.borrow();
        loop {
            let retired = tokio::select! {
                () = self.inner.stop_settlement.cancelled() => return,
                result = enabled.changed() => result.is_err(),
            };
            let active = !retired && *enabled.borrow_and_update();
            let mut ids = if previous || !active {
                self.inner.session_changes.observed_sessions()
            } else {
                BTreeSet::new()
            };
            previous = active;
            for (id, session) in &lock_state(&self.inner).sessions {
                let Some(review) = &session.review else {
                    continue;
                };
                if review.current() {
                    // A later explicit Auto selection belongs to a different interval.
                    ids.remove(id);
                } else {
                    review.withdrawn.cancel();
                    ids.insert(id.clone());
                }
            }
            for id in ids {
                // A racing owner command wins. Withdrawn authority remains unusable.
                let _ = self.narrow_session(&id).await;
            }
            if retired {
                return;
            }
        }
    }

    pub(super) async fn narrow_session(&self, id: &SessionId) -> TurnResult<()> {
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
        let header = match selected {
            None => Some(self.session_header(id).await?),
            Some(_) => None,
        };
        let Some(current) = selected
            .as_ref()
            .or_else(|| header.as_ref()?.settings().permission())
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
            self.prepare_session(id, header, false).await?,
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
        let safe_calls = *review.safe_calls.borrow();
        review.check()?;
        Ok(Some(ResponsePolicy {
            prompt: review.prompt,
            safe_calls,
            withdrawn: review.withdrawn.clone(),
        }))
    }

    pub(super) fn guard_start(claim: &TurnClaim, turn: &TurnControl) -> TurnResult<()> {
        if let Some(review) = &turn.review {
            review.check()?;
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
    ) -> TurnResult<ResponseReview> {
        let id = claim.session_id();
        let admission = self.inner.submission_admission.acquire(id).await?;
        let (fact_anchor, calls, pending) = {
            let state = lock_state(&self.inner);
            let turn = state.validate_claim(claim)?;
            if turn.cancel_requested {
                return Err(TurnError::Cancelled);
            }
            turn.review.as_ref().ok_or_else(unavailable)?.check()?;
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
        let previous_denial = head
            .outcome
            .as_ref()
            .filter(|segment| segment.badge.decision == Decision::Denied)
            .map(|segment| segment.badge.fact_anchor);
        let retained = match action {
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
                Vec::new()
            }
            Action::Finish(resolution) => {
                let badge = Badge {
                    source: source.clone(),
                    fact_anchor,
                    decision: resolution.decision,
                };
                vec![
                    self.publish_outcome(&mut head, badge, calls, resolution)
                        .await?,
                ]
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
        if head
            .outcome
            .as_ref()
            .is_some_and(|s| s.badge.decision.failure().is_none())
        {
            self.grant_response(claim, source)?;
        }
        Ok(ResponseReview {
            checkpoint: head.checkpoint,
            previous_denial,
        })
    }

    async fn publish_outcome(
        &self,
        head: &mut Head,
        badge: Badge,
        calls: u32,
        resolution: ResponseResolution,
    ) -> TurnResult<PreparedCasObject> {
        let byte_len = u32::try_from(resolution.segment.len()).map_err(|_| invalid(EXHAUSTED))?;
        let seal = head
            .admit_outcome(badge, calls, byte_len, resolution.reset_denials)
            .map_err(domain_error)?;
        let object = self
            .inner
            .store
            .put_cas(resolution.segment)
            .await
            .map_err(turn_store_error)?;
        seal(object.sha256.clone());
        if let Some(summary) = resolution.instructions {
            head.checkpoint.instructions = Some(summary);
        }
        Ok(object)
    }

    fn grant_response(&self, claim: &TurnClaim, source: &EffectId) -> TurnResult<()> {
        let mut state = lock_state(&self.inner);
        let turn = state.validate_claim(claim)?;
        turn.review.as_ref().ok_or_else(unavailable)?.check()?;
        if turn.cancel_requested {
            return Err(TurnError::Cancelled);
        }
        let turn = state
            .sessions
            .get_mut(claim.session_id())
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
        Ok(())
    }
}

pub(super) enum Action {
    Begin(Option<ModelSelection>),
    Finish(ResponseResolution),
}
