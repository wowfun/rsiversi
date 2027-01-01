//! Native inbox wake transitions share the message acceptance transaction.
use super::*;

pub(super) fn claim_facts(
    mut after: u64,
    timestamp_ms: u64,
    bodies: impl IntoIterator<Item = SessionFactBody>,
) -> TurnResult<Vec<Arc<SessionFact>>> {
    bodies
        .into_iter()
        .map(|body| {
            after = after
                .checked_add(1)
                .ok_or_else(|| TurnError::Invariant("Fact sequence exhausted".into()))?;
            SessionFact::new(after, timestamp_ms, body)
                .map(Arc::new)
                .map_err(|error| TurnError::Invalid(error.to_string()))
        })
        .collect()
}

pub(super) fn append_claims(
    batch: &mut AtomicSessionAppend,
    turn: &mut TurnControl,
    activation_id: &rsi_agent_session_protocol::ActivationId,
    pending: Vec<rsi_agent_store_protocol::StoreSelectedMessage>,
) -> TurnResult<u64> {
    let step = batch.facts.last().expect("claims follow a Step start");
    let SessionFactBody::StepStarted { turn_id, step_id } = step.body() else {
        unreachable!("claims follow a Step start")
    };
    // The start just applied to this private Turn establishes the open Step.
    turn_state::ensure_no_active_effect(turn)?;
    let mut seq = step.seq();
    for input in pending {
        seq = seq
            .checked_add(1)
            .ok_or_else(|| TurnError::Invariant("Fact sequence exhausted".into()))?;
        let human = input.source_kind == rsi_agent_session_protocol::AgentMessageSourceKind::Human;
        turn_state::record_claim(turn, seq, human);
        let control_seq = batch
            .expected_control_seq
            .checked_add(batch.controls.len() as u64 + 1)
            .ok_or_else(|| TurnError::Invariant("control sequence exhausted".into()))?;
        batch.controls.push(
            AgentControlRecord::new(
                control_seq,
                step.timestamp_ms(),
                AgentControlRecordBody::MessageClaimed {
                    message_id: input.message_id,
                    activation_id: activation_id.clone(),
                    turn_id: turn_id.clone(),
                    step_id: step_id.clone(),
                    claimed_fact_seq: seq,
                },
            )
            .map_err(|error| TurnError::Invalid(error.to_string()))?,
        );
    }
    Ok(seq)
}

pub(super) enum InboxCancel {
    Clear,
    Stop { keep_inbox: bool },
}

impl SubmissionKey {
    fn stop_compaction(&self) -> bool {
        let owner = self.maintenance.lock().expect("maintenance lock");
        let Some(MaintenanceOwner::Compaction(command)) = owner.as_ref() else {
            return false;
        };
        let active = !command.is_cancelled();
        command.cancel();
        active
    }
}

impl AgentKernel {
    #[expect(
        clippy::too_many_lines,
        reason = "One admitted Session cut owns Turn cancellation and inbox changes"
    )]
    pub(super) async fn cancel_inbox(
        &self,
        id: &SessionId,
        target: InboxCancel,
        reason: Option<rsi_agent_session_protocol::CancelReason>,
    ) -> TurnResult<CancelResult> {
        if let Some(reason) = &reason {
            reason
                .validate()
                .map_err(|error| TurnError::Invalid(error.to_string()))?;
        }
        let keep_inbox = matches!(target, InboxCancel::Stop { keep_inbox: true });
        let mut stop_turns = matches!(target, InboxCancel::Stop { .. });
        let mut stopped_command = stop_turns
            && self
                .inner
                .submission_admission
                .lookup(id)
                .is_some_and(|key| key.stop_compaction());
        let mut admission = self.inner.submission_admission.acquire(id).await?;
        self.flush_resident_admitted(id).await?;
        if stop_turns
            && let Some(stop) = admission
                .key(id)
                .with_callback(|callback| callback.stop.clone())
        {
            stopped_command |= !stop.is_cancelled();
            stop.cancel();
            // An idle callback has no Turn to pause. Retained waking input runs at release.
            stop_turns = false;
        }
        let inbox = self
            .inner
            .store
            .read_inbox_control_state(id, !keep_inbox)
            .await
            .map_err(turn_store_error)?;
        if stop_turns && inbox.has_open_turn {
            admission = self.load_for_cancellation(id, admission).await?;
        }
        let timestamp = self.inner.clock.now_ms().max(1);
        let facts = {
            let state = lock_state(&self.inner);
            let mut facts = Vec::new();
            if stop_turns && let Some(session) = state.sessions.get(id) {
                for turn_id in &session.turn_order {
                    let Some(turn) = session.turns.get(turn_id) else {
                        continue;
                    };
                    if turn.terminal_seq.is_some() || turn.cancel_requested {
                        continue;
                    }
                    facts.push(Arc::new(
                        SessionFact::new(
                            inbox
                                .durable_fact_seq
                                .checked_add(facts.len() as u64 + 1)
                                .ok_or(TurnError::Capacity)?,
                            timestamp,
                            SessionFactBody::CancelRequested {
                                turn_id: turn_id.clone(),
                                reason: reason.clone(),
                            },
                        )
                        .map_err(|error| TurnError::Invalid(error.to_string()))?,
                    ));
                }
            }
            facts
        };
        let discarded = if keep_inbox {
            vec![]
        } else {
            inbox.pending_message_ids
        };
        if (!stop_turns || inbox.inbox_paused) && discarded.is_empty() && facts.is_empty() {
            return Ok(CancelResult {
                accepted: stopped_command,
                already_terminal: false,
            });
        }
        let mut controls = Vec::with_capacity(discarded.len() + usize::from(stop_turns));
        if stop_turns {
            controls.push(
                AgentControlRecord::new(
                    inbox
                        .durable_control_seq
                        .checked_add(1)
                        .ok_or(TurnError::Capacity)?,
                    timestamp,
                    AgentControlRecordBody::InboxPaused,
                )
                .map_err(|error| TurnError::Invalid(error.to_string()))?,
            );
        }
        for message_id in discarded {
            append_cancelled_message(
                &mut controls,
                inbox.durable_control_seq,
                timestamp,
                message_id,
            )?;
        }
        let sessions = vec![AtomicSessionAppend {
            session_id: id.clone(),
            expected_fact_seq: inbox.durable_fact_seq,
            expected_control_seq: inbox.durable_control_seq,
            header: None,
            facts: facts.clone(),
            controls,
        }];
        let kernel = self.clone();
        let id = id.clone();
        self.owned_commit(async move {
            let _admission = admission;
            kernel
                .inner
                .commit_agent(AtomicAgentCommit {
                    sessions,
                    required_active_activations: vec![],
                    quiescent_descendants_of: None,
                })
                .await
                .map_err(turn_store_error)?;
            kernel.install_committed_cancellations(&id, inbox.durable_fact_seq, &facts)?;
            kernel.inner.claim_changed.notify_waiters();
            Ok(CancelResult {
                accepted: true,
                already_terminal: false,
            })
        })
        .await
    }

    pub(super) fn install_committed_cancellations(
        &self,
        id: &SessionId,
        expected_seq: u64,
        facts: &[Arc<SessionFact>],
    ) -> TurnResult<()> {
        let Some(last) = facts.last() else {
            return Ok(());
        };
        let mut state = lock_state(&self.inner);
        let session = state.sessions.get_mut(id).ok_or_else(|| {
            TurnError::Invariant("stopped Session disappeared across admitted commit".into())
        })?;
        if session.durable_seq != expected_seq || !session.pending.is_empty() {
            return Err(TurnError::Invariant(
                "stopped Session changed across admitted commit".into(),
            ));
        }
        for fact in facts {
            let SessionFactBody::CancelRequested { turn_id, .. } = fact.body() else {
                unreachable!("cancellation installation owns only CancelRequested Facts");
            };
            let turn = session.turns.get_mut(turn_id).ok_or_else(|| {
                TurnError::Invariant("stopped Turn disappeared across admitted commit".into())
            })?;
            turn.cancel_requested = true;
            turn.cancellation().cancel();
        }
        session.durable_seq = last.seq();
        session.publish_durable();
        Ok(())
    }
}

pub(super) fn append_cancelled_message(
    controls: &mut Vec<AgentControlRecord>,
    after: u64,
    timestamp_ms: u64,
    message_id: MessageId,
) -> TurnResult<()> {
    let seq = after
        .checked_add(controls.len() as u64 + 1)
        .ok_or(TurnError::Capacity)?;
    controls.push(
        AgentControlRecord::new(
            seq,
            timestamp_ms,
            AgentControlRecordBody::MessageDiscarded {
                message_id,
                reason: MessageDiscardReason::Cancelled,
            },
        )
        .map_err(|error| TurnError::Invalid(error.to_string()))?,
    );
    Ok(())
}

pub(super) fn append_resume(
    controls: &mut Vec<AgentControlRecord>,
    timestamp_ms: u64,
) -> TurnResult<()> {
    let seq = controls
        .last()
        .expect("resume follows its waking acceptance")
        .seq()
        .checked_add(1)
        .ok_or(TurnError::Capacity)?;
    controls.push(
        AgentControlRecord::new(seq, timestamp_ms, AgentControlRecordBody::InboxResumed)
            .map_err(|error| TurnError::Invalid(error.to_string()))?,
    );
    Ok(())
}
