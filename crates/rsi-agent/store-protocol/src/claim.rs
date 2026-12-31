//! Canonical mailbox references for atomic input claims.

use super::{
    AgentMessage, Arc, AtomicSessionAppend, MAXIMUM_PENDING_AGENT_MESSAGES,
    MAXIMUM_STORE_BATCH_FACTS, MessageId, MessageTarget, Result, SessionFact, SessionFactBody,
    StepId, StoreAgentMessage, StoreError, TurnId,
};
use rsi_agent_session_protocol::AgentControlRecordBody;

/// One logical Fact supplied directly or reconstructed from a claim control.
#[derive(Debug)]
pub enum StoreFactAppend<'a> {
    /// Caller-owned validated Fact.
    Inline(&'a Arc<SessionFact>),
    /// Exact coordinates and timestamp of a `MessageClaimed` control.
    Claimed(StoreInputClaim<'a>),
}

impl StoreFactAppend<'_> {
    /// Exact sequence chosen by the caller.
    #[must_use]
    pub fn seq(&self) -> u64 {
        match self {
            Self::Inline(fact) => fact.seq(),
            Self::Claimed(claim) => claim.seq,
        }
    }
}

/// Locations of referenced inputs in a validated Session append.
/// Keep this order with its original append until publication.
#[derive(Debug, Default)]
pub struct StoreClaimOrder(Vec<ClaimPosition>);

#[derive(Debug)]
struct ClaimPosition {
    seq: u64,
    control: u16,
    promoted: bool,
}

impl ClaimPosition {
    fn input<'a>(&self, append: &'a AtomicSessionAppend) -> StoreInputClaim<'a> {
        let control = &append.controls[usize::from(self.control)];
        let AgentControlRecordBody::MessageClaimed {
            message_id,
            turn_id,
            step_id,
            ..
        } = control.body()
        else {
            unreachable!("validated claim coordinate")
        };
        StoreInputClaim {
            message_id,
            turn_id,
            step_id,
            seq: self.seq,
            timestamp_ms: control.timestamp_ms(),
            promoted: self.promoted,
        }
    }
}

impl StoreClaimOrder {
    /// Number of bodies reconstructed from canonical acceptances.
    #[must_use]
    pub fn reference_count(&self) -> usize {
        self.0.len()
    }

    /// Borrows the matching append in Fact order, independent of control order.
    ///
    /// # Panics
    /// The caller must keep the original Fact and control slices with this
    /// order. Replacing them can invalidate its positions during iteration.
    pub fn facts<'a>(
        &'a self,
        append: &'a AtomicSessionAppend,
    ) -> impl ExactSizeIterator<Item = StoreFactAppend<'a>> {
        let mut supplied = append.facts.iter();
        let mut references = self.0.iter().peekable();
        let mut seq = append.expected_fact_seq;
        (0..append.facts.len() + self.0.len()).map(move |_| {
            seq += 1;
            let Some(position) = references.next_if(|at| at.seq == seq) else {
                return StoreFactAppend::Inline(supplied.next().expect("contiguous Fact suffix"));
            };
            StoreFactAppend::Claimed(position.input(append))
        })
    }
}

impl AtomicSessionAppend {
    pub(super) fn claim_order(&self) -> Result<StoreClaimOrder> {
        let mut claims = Vec::new();
        for (index, control) in self.controls.iter().enumerate() {
            if let AgentControlRecordBody::MessageClaimed {
                claimed_fact_seq, ..
            } = control.body()
            {
                claims.push(ClaimPosition {
                    seq: *claimed_fact_seq,
                    control: u16::try_from(index).expect("bounded control suffix"),
                    promoted: false,
                });
            }
        }

        // Match against the same positions we will later emit in Fact order.
        let id = |at: &ClaimPosition| at.input(self).message_id;
        if let Some(last) = claims.last().map(|at| usize::from(at.control)) {
            claims.sort_unstable_by_key(id);
            if claims.windows(2).any(|pair| id(&pair[0]) == id(&pair[1])) {
                return Err(StoreError::Invalid("atomic claim repeats a message".into()));
            }
            for (index, control) in self.controls[..last].iter().enumerate() {
                if let AgentControlRecordBody::MessagePromoted { message_id, .. } = control.body()
                    && let Ok(slot) = claims.binary_search_by_key(&message_id, id)
                    && index < usize::from(claims[slot].control)
                {
                    claims[slot].promoted = true;
                }
            }
        }
        let mut previous = self.expected_fact_seq;
        for fact in &self.facts {
            if fact.seq() <= previous {
                return Err(StoreError::Invalid(
                    "atomic Facts are not strictly ordered".into(),
                ));
            }
            previous = fact.seq();
            if let SessionFactBody::InputMessageClaimed { source, .. } = fact.body() {
                use rsi_agent_session_protocol::InputMessageSource as Source;
                if let Source::Command { message_id, .. }
                | Source::Human { message_id, .. }
                | Source::Application { message_id, .. }
                | Source::Continuation { message_id, .. }
                | Source::Agent { message_id, .. }
                | Source::Completion { message_id, .. } = source
                    && let Ok(slot) = claims.binary_search_by_key(&message_id, id)
                    && fact.seq() != claims[slot].seq
                {
                    return Err(StoreError::Invalid(
                        "claim differs from its supplied input coordinate".into(),
                    ));
                }
            }
        }
        claims.sort_unstable_by_key(|at| at.seq);
        if claims.windows(2).any(|pair| pair[0].seq == pair[1].seq) {
            return Err(StoreError::Invalid("atomic claim repeats a Fact".into()));
        }
        claims.retain(|at| {
            self.facts
                .binary_search_by_key(&at.seq, |fact| fact.seq())
                .is_err()
        });
        let count = self.facts.len() + claims.len();
        if count > MAXIMUM_STORE_BATCH_FACTS {
            return Err(StoreError::Invalid(
                "atomic Fact suffix exceeds its record bound".into(),
            ));
        }
        // Supplied and referenced coordinates are unique and disjoint. If all N
        // fit in the next N slots, each slot is filled exactly once.
        let end = self
            .expected_fact_seq
            .checked_add(u64::try_from(count).expect("bounded Fact suffix"))
            .ok_or_else(|| StoreError::Invalid("Fact sequence exhausted".into()))?;
        if previous > end
            || claims
                .first()
                .is_some_and(|at| at.seq <= self.expected_fact_seq)
            || claims.last().is_some_and(|at| at.seq > end)
        {
            return Err(StoreError::Invalid(
                "atomic Fact suffix is not contiguous".into(),
            ));
        }
        Ok(StoreClaimOrder(claims))
    }
}

/// Exact coordinates of an input reconstructed from canonical acceptance.
#[derive(Debug)]
pub struct StoreInputClaim<'a> {
    /// Accepted identity in the same Session.
    pub message_id: &'a MessageId,
    /// Owning Turn.
    pub turn_id: &'a TurnId,
    /// Owning Step.
    pub step_id: &'a StepId,
    /// Caller-chosen Fact sequence.
    pub seq: u64,
    /// An earlier control in the append promotes this input to the next Turn.
    pub promoted: bool,
    /// Caller-chosen claim time.
    pub timestamp_ms: u64,
}

impl StoreInputClaim<'_> {
    /// Moves the accepted body into its logical Fact, without copying content.
    pub fn materialize(&self, message: AgentMessage) -> Result<SessionFact> {
        if self.message_id != &message.message_id {
            return Err(StoreError::Corrupt(
                "claim selected a different accepted message".into(),
            ));
        }
        SessionFact::from_accepted_message(
            self.seq,
            self.timestamp_ms,
            self.turn_id.clone(),
            self.step_id.clone(),
            message,
        )
        .map_err(|error| StoreError::Invalid(error.to_string()))
    }
}

/// Body and index rows needed for one mailbox operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MailboxSelection {
    /// Read just this message, including terminal state.
    Exact(MessageId),
    /// Check idempotency and select every pending identity for admission.
    Submit(MessageId),
    /// Select all next-Step inputs at the claim boundary.
    Step,
    /// Select next-Step inputs, this waking input and its command siblings.
    Wake(MessageId),
}
impl MailboxSelection {
    /// The one body requested at this cut, when present.
    pub fn message(&self) -> Option<&MessageId> {
        match self {
            Self::Step => None,
            Self::Exact(id) | Self::Submit(id) | Self::Wake(id) => Some(id),
        }
    }
}

/// Body-free identity and ordering of a selected pending message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreSelectedMessage {
    /// Source class from the durable acceptance.
    pub source_kind: rsi_agent_session_protocol::AgentMessageSourceKind,
    /// Exact accepted message identity.
    pub message_id: MessageId,
    /// Current delivery horizon.
    pub target: MessageTarget,
    /// Acceptance order at the captured cut.
    pub accepted_control_seq: u64,
}

/// Complete bounded selection, independently of mailbox payload pagination.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StoreMailboxSelection {
    /// Whether waking new work is paused.
    pub inbox_paused: bool,
    /// Whether an ordinary next-Turn input takes priority at a Step or waking claim.
    pub has_ordinary_pending_turn: bool,
    /// Exact message status and execution options, when requested.
    pub selected: Option<StoreAgentMessage>,
    /// All selected pending identities in acceptance order.
    pub pending: Vec<StoreSelectedMessage>,
    /// Control watermark from this same snapshot.
    pub durable_control_seq: u64,
    /// Fact watermark from this same snapshot.
    pub durable_fact_seq: u64,
}

impl StoreMailboxSelection {
    /// Validates the selection at its Store boundary.
    pub fn validate(&self) -> Result<()> {
        if self.pending.len() > MAXIMUM_PENDING_AGENT_MESSAGES {
            return Err(StoreError::Corrupt(
                "mailbox selection exceeds mailbox capacity".into(),
            ));
        }
        let mut previous = 0;
        if !super::unique_ids(self.pending.iter().map(|entry| &entry.message_id)) {
            return Err(StoreError::Corrupt(
                "mailbox selection repeats a message".into(),
            ));
        }
        for entry in &self.pending {
            if entry.accepted_control_seq <= previous
                || entry.accepted_control_seq > self.durable_control_seq
            {
                return Err(StoreError::Corrupt(
                    "invalid mailbox selection order".into(),
                ));
            }
            previous = entry.accepted_control_seq;
        }
        if let Some(selected) = &self.selected {
            selected.validate(self.durable_control_seq)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_agent_session_protocol::*;

    fn input(seq: u64, id: &str, fact: u64) -> AgentControlRecord {
        AgentControlRecord::new(
            seq,
            1,
            AgentControlRecordBody::MessageClaimed {
                message_id: MessageId::new(id).unwrap(),
                activation_id: ActivationId::new("activation").unwrap(),
                turn_id: TurnId::new("turn").unwrap(),
                step_id: StepId::new("step").unwrap(),
                claimed_fact_seq: fact,
            },
        )
        .unwrap()
    }

    #[test]
    fn claimed_inputs_fill_only_the_gaps_in_supplied_order() {
        let step = |seq| {
            Arc::new(
                SessionFact::new(
                    seq,
                    1,
                    SessionFactBody::StepStarted {
                        turn_id: TurnId::new("turn").unwrap(),
                        step_id: StepId::new(format!("step-{seq}")).unwrap(),
                    },
                )
                .unwrap(),
            )
        };
        let mut append = AtomicSessionAppend {
            session_id: SessionId::new("ordered").unwrap(),
            expected_fact_seq: 10,
            expected_control_seq: 0,
            header: None,
            facts: vec![step(12), step(14)],
            controls: vec![input(1, "b", 13), input(2, "a", 11)],
        };
        let order = append.validate().unwrap().1;
        let mut facts = order.facts(&append);
        assert_eq!(facts.len(), 4);
        for seq in 11..=14 {
            let fact = facts.next().unwrap();
            assert_eq!(fact.seq(), seq);
            match fact {
                StoreFactAppend::Inline(value) => {
                    assert!(Arc::ptr_eq(value, &append.facts[usize::from(seq == 14)]));
                }
                StoreFactAppend::Claimed(claim) => {
                    assert_eq!(claim.message_id.as_str(), if seq == 11 { "a" } else { "b" });
                }
            }
        }
        drop(facts);
        for bad in [
            input(2, "a", 10),
            input(2, "a", 13),
            input(2, "b", 11),
            input(2, "a", 15),
        ] {
            append.controls[1] = bad;
            assert!(append.validate().is_err());
        }
        let promote = |seq, id: &str| {
            AgentControlRecord::new(
                seq,
                1,
                AgentControlRecordBody::promoted(MessageId::new(id).unwrap()),
            )
            .unwrap()
        };
        append.controls = vec![
            input(1, "b", 13),
            promote(2, "b"),
            promote(3, "a"),
            input(4, "a", 11),
        ];
        let order = append.validate().unwrap().1;
        let promoted: Vec<_> = order
            .facts(&append)
            .filter_map(|fact| match fact {
                StoreFactAppend::Claimed(claim) => {
                    Some((claim.message_id.as_str(), claim.promoted))
                }
                StoreFactAppend::Inline(_) => None,
            })
            .collect();
        assert_eq!(promoted, [("a", true), ("b", false)]);

        append.controls.clear();
        append.expected_fact_seq = u64::MAX - 1;
        append.facts = vec![step(u64::MAX)];
        assert!(append.validate().is_ok());
        append.controls.push(input(1, "last", u64::MAX - 1));
        assert!(append.validate().is_err());
    }

    #[test]
    fn reconstructed_claim_checks_identity_before_coordinates_and_content() {
        let mut claim = StoreInputClaim {
            message_id: &MessageId::new("expected").unwrap(),
            turn_id: &TurnId::new("turn").unwrap(),
            step_id: &StepId::new("step").unwrap(),
            seq: 0,
            timestamp_ms: 1,
            promoted: false,
        };
        let mut message = AgentMessage {
            message_id: MessageId::new("different").unwrap(),
            source: AgentMessageSource::Human { attribution: None },
            content: Vec::new(),
            options: MessageOptions::default(),
        };
        assert!(matches!(
            claim.materialize(message.clone()),
            Err(StoreError::Corrupt(_))
        ));
        message.message_id = claim.message_id.clone();
        for (seq, timestamp_ms) in [(0, 1), (1, 0), (1, 1)] {
            claim.seq = seq;
            claim.timestamp_ms = timestamp_ms;
            let error = SessionFact::new(
                seq,
                timestamp_ms,
                SessionFactBody::InputMessageClaimed {
                    turn_id: claim.turn_id.clone(),
                    step_id: claim.step_id.clone(),
                    source: message.claimed_source(),
                    content: Vec::new(),
                },
            )
            .unwrap_err();
            assert!(matches!(
                claim.materialize(message.clone()),
                Err(StoreError::Invalid(reason)) if reason == error.to_string()
            ));
        }
    }

    #[test]
    fn an_earlier_supplied_input_cannot_hide_behind_a_matching_claim() {
        let (turn, step) = (TurnId::new("turn").unwrap(), StepId::new("step").unwrap());
        let message_id = MessageId::new("one").unwrap();
        let message = AgentMessage {
            message_id: message_id.clone(),
            source: AgentMessageSource::Human { attribution: None },
            content: vec![AgentMessageContent::Text {
                text: "same".into(),
            }],
            options: MessageOptions::default(),
        };
        let facts = [1, 2].map(|seq| {
            Arc::new(
                StoreInputClaim {
                    message_id: &message_id,
                    turn_id: &turn,
                    step_id: &step,
                    seq,
                    timestamp_ms: 1,
                    promoted: false,
                }
                .materialize(message.clone())
                .unwrap(),
            )
        });
        let append = AtomicSessionAppend {
            session_id: SessionId::new("session").unwrap(),
            expected_fact_seq: 0,
            expected_control_seq: 0,
            header: None,
            facts: Vec::from(facts),
            controls: vec![input(1, message_id.as_str(), 2)],
        };
        let error = append.validate().unwrap_err();
        assert!(
            matches!(error, StoreError::Invalid(reason) if reason.contains("supplied input coordinate"))
        );
    }

    #[test]
    fn referenced_claims_bind_the_complete_domain_fact_span() {
        let message = AgentMessage {
            message_id: MessageId::new("message").unwrap(),
            source: AgentMessageSource::Human { attribution: None },
            content: vec![AgentMessageContent::Text {
                text: "accepted".into(),
            }],
            options: MessageOptions::default(),
        };
        let turn = TurnId::new("turn").unwrap();
        let claim = input(1, message.message_id.as_str(), 1);
        let mut append = AtomicSessionAppend {
            session_id: SessionId::new("session").unwrap(),
            expected_fact_seq: 0,
            expected_control_seq: 0,
            header: None,
            facts: vec![],
            controls: vec![claim],
        };
        let order = append.claim_order().unwrap();
        let StoreFactAppend::Claimed(reference) = order.facts(&append).next().unwrap() else {
            panic!("missing reference")
        };
        let original = message.content.as_ptr();
        let fact = reference.materialize(message).unwrap();
        let wire = serde_json::to_vec(&fact).unwrap();
        assert_eq!(fact.encoded_len(), wire.len());
        assert_eq!(fact, serde_json::from_slice::<SessionFact>(&wire).unwrap());
        assert!(fact.encoded_body().is_none());
        assert!(
            matches!(fact.body(), SessionFactBody::InputMessageClaimed { content, .. } if content.as_ptr() == original)
        );
        let domain = |complete: bool| {
            DomainStateCommit::turn_request(
                DomainRequestId::new("request").unwrap(),
                turn.clone(),
                vec![
                    DomainStateUpdate::new(
                        DomainRevision::new(1),
                        DomainSnapshot::new(
                            DomainIdentity::new("fixture.state", 1).unwrap(),
                            DomainStateValue::new(true.into()).unwrap(),
                        ),
                    )
                    .unwrap(),
                ],
                complete.then_some(&fact),
            )
            .unwrap()
        };
        for complete in [false, true] {
            append.controls.truncate(1);
            append.controls.push(
                AgentControlRecord::new(
                    2,
                    1,
                    AgentControlRecordBody::DomainStateCommitted {
                        commit: domain(complete),
                    },
                )
                .unwrap(),
            );
            append.validate().unwrap();
            let mut check = super::super::StoreDomainFactCheck::new(&append.controls).unwrap();
            check.push(&fact).unwrap();
            assert_eq!(check.finish().is_ok(), complete);
            append.facts.push(Arc::new(fact.clone()));
            assert_eq!(append.validate().is_ok(), complete);
            append.facts.clear();
        }
        let duplicate = AgentControlRecord::new(3, 1, append.controls[0].body().clone()).unwrap();
        append.controls.push(duplicate);
        assert!(append.claim_order().is_err());
        append.controls = vec![
            AgentControlRecord::new(
                1,
                1,
                AgentControlRecordBody::DomainStateCommitted {
                    commit: domain(false),
                },
            )
            .unwrap(),
        ];
        append.validate().unwrap();
    }
}
