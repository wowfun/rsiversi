//! Process-local evidence retained independently of publication notification.
use crate::{AgentSessionDraft, DomainBaseline, PublicationReceipt};
use rsi_agent_session_protocol::{
    CommandMessage, DomainStateCommit, SessionCommandReceipt, SessionId,
};
use std::sync::{Arc, OnceLock};

/// Immutable evidence owned by the command's publication authority.
#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)] // Published evidence already has one Arc allocation; boxing its draft payload would add another.
pub enum CommandOutcomeEvidence {
    /// No publication can occur after this definite refusal.
    Rejected,
    /// Exact canonical control, recorded before notification.
    Durable {
        /// Owning Session.
        session_id: SessionId,
        /// Canonical domain control sequence.
        control_seq: u64,
        /// Complete atomic domain and input receipt.
        commit: DomainStateCommit,
    },
    /// Exact applied initial-state swap, recorded before notification.
    Draft {
        /// Diagnostic executable selection bound to the initial publication.
        selection: rsi_agent_session_protocol::GenerationSelection,
        /// Owning unpublished Session.
        session_id: SessionId,
        /// Applied invocation and successor identity.
        receipt: SessionCommandReceipt,
        /// Complete initial-state candidate retaining its CAS resources.
        baseline: DomainBaseline,
        /// Complete held input batch.
        inputs: Vec<CommandMessage>,
    },
}

/// Read-only proof; absence means unresolved, never rejection.
#[derive(Clone, Debug)]
pub struct CommandOutcome(Arc<OnceLock<Arc<CommandOutcomeEvidence>>>);
impl CommandOutcome {
    /// Reads immutable evidence without callbacks, I/O or changing authority.
    pub fn evidence(&self) -> Option<Arc<CommandOutcomeEvidence>> {
        self.0.get().cloned()
    }
}

/// Move-only owner transferred through command preparation and publication.
#[derive(Debug)]
pub struct CommandOutcomeOwner {
    outcome: CommandOutcome,
    reject_on_drop: bool,
}
impl Default for CommandOutcomeOwner {
    fn default() -> Self {
        Self {
            outcome: CommandOutcome(Arc::new(OnceLock::new())),
            reject_on_drop: true,
        }
    }
}
impl CommandOutcomeOwner {
    /// Lends the read-only side to the callback.
    pub fn view(&self) -> CommandOutcome {
        self.outcome.clone()
    }

    /// Call before any write whose cancellation or panic could conceal publication.
    pub fn begin_publication(&mut self) {
        self.reject_on_drop = false;
    }

    fn record(
        &mut self,
        evidence: impl FnOnce() -> CommandOutcomeEvidence,
    ) -> &Arc<CommandOutcomeEvidence> {
        let recorded = self.outcome.0.get_or_init(|| Arc::new(evidence()));
        self.reject_on_drop = false;
        recorded
    }

    /// Records a definite refusal, without overriding an already proven publication.
    pub fn rejected(&mut self) {
        self.record(|| CommandOutcomeEvidence::Rejected);
    }

    /// Records the exact canonical command control before notifying observers.
    pub fn committed(&mut self, receipt: &PublicationReceipt<'_>) {
        if let Some((control_seq, commit)) = receipt.domain_commit {
            self.record(|| CommandOutcomeEvidence::Durable {
                session_id: receipt.session_id.clone(),
                control_seq,
                commit: commit.clone(),
            });
        }
    }

    /// Records the exact applied draft state and shares it with its publication observers.
    pub(super) fn draft_committed(
        mut self,
        draft: &AgentSessionDraft,
        receipt: &SessionCommandReceipt,
        notify: bool,
    ) -> Option<Arc<CommandOutcomeEvidence>> {
        // Consuming the owner closes the only way to create a first reader.
        if !notify && Arc::strong_count(&self.outcome.0) == 1 {
            self.reject_on_drop = false;
            return None;
        }
        let recorded = self.record(|| CommandOutcomeEvidence::Draft {
            selection: draft.composition.selection().clone(),
            session_id: draft.header.session_id().clone(),
            receipt: receipt.clone(),
            baseline: draft.baseline.clone(),
            inputs: draft.command_inputs.clone(),
        });
        notify.then(|| Arc::clone(recorded))
    }
}
impl Drop for CommandOutcomeOwner {
    fn drop(&mut self) {
        if self.reject_on_drop && Arc::strong_count(&self.outcome.0) != 1 {
            self.rejected();
        }
    }
}
