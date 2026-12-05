//! Resolve final display rows at the owning Session boundary.
use rsi_agent_session_protocol::{SessionFact, SessionFactBody};
use rsi_conversation::EnteredInput;
use rsi_session_protocol::{SessionError, SessionHandle};

/// Visits the final user rows of a preparation in order. The sorted history page
/// can be empty for a live observation. Only a missing unchanged source needs I/O.
///
/// # Errors
/// Returns the Session read error or a missing or mismatched historical claim.
pub async fn visit_prepared_inputs(
    handle: &dyn SessionHandle,
    fact: &SessionFact,
    page: &[SessionFact],
    visit: impl FnMut(EnteredInput<'_>),
) -> Result<(), SessionError> {
    let lookup = |seq| {
        page.binary_search_by_key(&seq, SessionFact::seq)
            .ok()
            .map(|index| &page[index])
    };
    visit_inputs(handle, fact, lookup, visit).await
}

/// Small live batch of shared claim handles, released together after preparation.
#[derive(Debug, Default)]
pub struct LiveInputClaims {
    facts: std::collections::VecDeque<rsi_agent_turn_protocol::ObservedFact>,
    bytes: usize,
}

impl LiveInputClaims {
    /// Keeps recent claim sources for the next preparation without copying their bodies.
    pub fn observe(&mut self, fact: &rsi_agent_turn_protocol::ObservedFact) {
        match fact.body() {
            SessionFactBody::TurnTerminal { .. } => {
                self.facts.clear();
                self.bytes = 0;
            }
            SessionFactBody::TurnAccepted { .. }
            | SessionFactBody::InputMessageClaimed { .. }
            | SessionFactBody::ToolContextsClaimed { .. } => {
                let size = fact.encoded_len();
                if size > rsi_conversation::MAXIMUM_WINDOW_BYTES
                    || self
                        .facts
                        .back()
                        .is_some_and(|last| last.seq() >= fact.seq())
                {
                    return;
                }
                while (self.bytes + size > rsi_conversation::MAXIMUM_WINDOW_BYTES
                    || self.facts.len() >= rsi_agent_session_protocol::MAXIMUM_FACTS_PER_READ)
                    && let Some(oldest) = self.facts.pop_front()
                {
                    self.bytes -= oldest.encoded_len();
                }
                self.bytes += size;
                self.facts.push_back(fact.clone());
            }
            _ => {}
        }
    }

    /// Visits entered user rows, consulting history only for a missing claim.
    ///
    /// # Errors
    /// Returns the Session read error or a missing or mismatched historical claim.
    pub async fn prepare(
        self,
        handle: &dyn SessionHandle,
        fact: &SessionFact,
        visit: impl FnMut(EnteredInput<'_>),
    ) -> Result<(), SessionError> {
        let lookup = |seq| {
            self.facts
                .binary_search_by_key(&seq, |item| item.seq())
                .ok()
                .map(|i| self.facts[i].as_ref())
        };
        visit_inputs(handle, fact, lookup, visit).await
    }
}

async fn visit_inputs<'a>(
    handle: &dyn SessionHandle,
    fact: &SessionFact,
    lookup: impl Fn(u64) -> Option<&'a SessionFact>,
    mut visit: impl FnMut(EnteredInput<'_>),
) -> Result<(), SessionError> {
    let invalid =
        || SessionError::Invalid("Prepared display input is outside its source claim".into());
    rsi_conversation::visit_inputs(
        fact,
        lookup,
        |seq| async move {
            Ok(handle
                .history_before(Some(seq.checked_add(1).ok_or_else(invalid)?), 1)
                .await?
                .facts
                .pop())
        },
        invalid,
        |row| {
            visit(row);
            std::ops::ControlFlow::Continue(())
        },
    )
    .await
}
