//! Bounded Kernel-owned Step/budget/Turn endings, independent of business-work capacity.

use super::*;
use rsi_agent_turn_protocol::TurnEnding;

pub(super) fn ending_facts(
    kernel: &AgentKernel,
    claim: &TurnClaim,
    mut original: TurnControl,
    base_seq: u64,
    proposed: &TurnOutcome,
) -> TurnResult<TurnEnding> {
    let outcome = super::structured::completion_outcome(&original, proposed);
    let result = super::structured::result_reference(claim, &original, &outcome);
    let terminal = canonicalize_terminal(
        SessionFactBody::TurnTerminal {
            turn_id: claim.turn_id().clone(),
            outcome,
            result,
        },
        original.cancel_requested,
    );
    let SessionFactBody::TurnTerminal { outcome, .. } = &terminal else {
        unreachable!("terminal body")
    };
    if let Some(step_id) = &original.current_step {
        let step = SessionFactBody::StepEnded {
            turn_id: claim.turn_id().clone(),
            step_id: step_id.clone(),
            outcome: if matches!(outcome, TurnOutcome::Completed) {
                StepOutcome::Completed
            } else if matches!(outcome, TurnOutcome::MaxTokens) {
                StepOutcome::MaxTokens
            } else {
                StepOutcome::Stopped {
                    reason: bounded_diagnostic(&format!("Turn ended with {outcome:?}")),
                }
            },
        };
        let step = execution::stage_next_fact(kernel, claim, &mut original, base_seq, step)?;
        let terminal =
            execution::stage_next_fact(kernel, claim, &mut original, step.seq(), terminal)?;
        Ok(TurnEnding::StepAndTerminal([
            Arc::new(step),
            Arc::new(terminal),
        ]))
    } else {
        let terminal =
            execution::stage_next_fact(kernel, claim, &mut original, base_seq, terminal)?;
        Ok(TurnEnding::Terminal(Arc::new(terminal)))
    }
}

impl AgentKernel {
    pub(super) async fn reconcile_failed_ending(
        &self,
        claim: &TurnClaim,
        terminal: &SessionFact,
        lease: &mutation::AgentMutationLease,
        error: StoreError,
    ) -> TurnResult<()> {
        if matches!(error, StoreError::ValidationBusy | StoreError::ReadCapacity) {
            return Err(turn_store_error(error));
        }
        match read_turn_boundary_bounded(&self.inner, claim.session_id(), claim.turn_id()).await {
            Ok(boundary) if boundary.terminal() == Some(terminal) => {
                self.inner.emit_activity(notifications::completion_event(
                    claim.session_id(),
                    terminal,
                ));
                Ok(())
            }
            Ok(boundary) if boundary.terminal().is_none() => Err(turn_store_error(error)),
            _ => {
                let error = turn_store_error(error);
                lease.fail_session(&error);
                Err(error)
            }
        }
    }

    pub(super) async fn finish_direct_claim(
        &self,
        claim: &TurnClaim,
        outcome: &TurnOutcome,
    ) -> TurnResult<TurnEnding> {
        let drain = self.drain_agent_mutations(claim).await?;
        let admission = self
            .inner
            .submission_admission
            .acquire(claim.session_id())
            .await?;
        let live = self.flush_claim_tail(claim).await?;
        let original = {
            let state = lock_state(&self.inner);
            let turn = state.validate_claim(claim)?;
            if let Some(error) = &state.sessions[claim.session_id()].permanent_flush_error {
                return Err(TurnError::Flush(error.clone()));
            }
            clone_turn_control(turn)
        };
        let ending = ending_facts(self, claim, original, live, outcome)?;
        let controls = self
            .inner
            .store
            .read_watermarks(claim.session_id())
            .await
            .map_err(turn_store_error)?;
        let lease = self.retain_terminal_mutation(claim)?;
        let kernel = self.clone();
        let claim = claim.clone();
        self.owned_commit(async move {
            drain.admit();
            let result = kernel
                .inner
                .commit_agent(AtomicAgentCommit {
                    sessions: vec![AtomicSessionAppend {
                        session_id: claim.session_id().clone(),
                        expected_fact_seq: live,
                        expected_control_seq: controls.durable_control_seq,
                        header: None,
                        facts: ending.facts().to_vec(),
                        controls: vec![],
                    }],
                    required_active_activations: vec![],
                    quiescent_descendants_of: None,
                })
                .await;
            if let Err(error) = result {
                kernel
                    .reconcile_failed_ending(&claim, ending.terminal(), &lease, error)
                    .await?;
            }
            kernel.install_committed_terminal(&claim, live, ending.terminal().seq())?;
            kernel
                .inner
                .session_changes
                .runtime_changed(claim.session_id());
            drop(admission);
            kernel.request_ready_scan();
            Ok(ending)
        })
        .await
    }
}
