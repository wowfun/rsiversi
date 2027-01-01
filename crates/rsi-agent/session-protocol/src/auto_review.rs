//! Built-in response review Domain. Each control owns just its new CAS edge.

use crate::{
    DomainIdentity, DomainSnapshot, DomainStateValue, EffectId, ModelSelection, ReferenceCollector,
    Result, SessionError, TurnId,
};
use serde::{Deserialize, Serialize};

/// Maximum reviewer-generated instructions retained between compactions.
pub const MAX_INSTRUCTIONS: usize = 8 * 1024;
/// Maximum size of an enforcement checkpoint.
pub const MAX_CHECKPOINT: usize = 16 * 1024;
/// Maximum immutable outcome segment size.
pub const MAX_SEGMENT: u32 = 256 * 1024;
/// Maximum outcomes retained per Session.
pub const MAX_SEGMENTS: u16 = 256;
/// Maximum aggregate segment bytes.
pub const MAX_BYTES: u32 = 16 * 1024 * 1024;
/// Maximum attempts and individual call outcomes.
pub const MAX_RECORDS: u32 = 100_000;
/// Failure returned without issuing a new grant or dropping existing decisions.
pub const EXHAUSTED: &str = "AUTO_REVIEW_STORAGE_EXHAUSTED";
/// Owner has withdrawn or never enabled automatic review.
pub const UNAVAILABLE: &str = "AUTO_PRESET_UNAVAILABLE";

/// One transient slice of a response's review transcript.
#[derive(Debug)]
pub struct TranscriptPage {
    /// Last coordinate scanned, including any skipped or hidden Facts.
    pub through_seq: u64,
    /// Visible Facts in source order. Non-transcript events may be absent.
    pub facts: Vec<crate::SessionFact>,
}

/// Reviewer's own summary of trusted instructions through one durable Fact.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Instructions {
    /// Last included Fact.
    pub through: u64,
    /// Unwrapped text. The transcript writer owns delimiters.
    pub text: String,
}

/// Non-authorizing pre-I/O marker. An interrupted attempt stays in its original control.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Attempt {
    /// Model settlement containing all proposed calls.
    pub fact_anchor: u64,
    /// Effect that produced the response.
    pub source: EffectId,
    /// Resolved route, absent if only human fallback is available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<ModelSelection>,
}

/// Only the fields required to continue reviewing after a cold open.
#[derive(Clone, Default, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    /// Consecutive model denials through the previous outcome.
    pub denials: u8,
    /// Latest successfully distilled instructions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<Instructions>,
    /// A response still awaiting its durable outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_flight_attempt: Option<Attempt>,
}

/// Summary shown for each sibling of a reviewed response.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// Every prepared call qualified for the shortcut.
    Exempt,
    /// A valid verdict allowed every call.
    Allowed,
    /// The reviewer denied at least one sibling.
    Denied,
    /// One-time owner fallback allowed the batch.
    UserAllowed,
    /// One-time owner fallback rejected the batch.
    UserRejected,
    /// No usable verdict or fallback.
    Failed,
}

/// Per-call result when the batch cannot start.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub enum Failure {
    /// The reviewer denied this individual action.
    #[serde(rename = "AUTO_REVIEW_DENIED")]
    Denied,
    /// Another proposed action prevented this start.
    #[serde(rename = "AUTO_REVIEW_STOPPED")]
    Stopped,
    /// The human rejected the one-time choice.
    #[serde(rename = "AUTO_REVIEW_USER_REJECTED")]
    UserRejected,
    /// The response could not be reviewed.
    #[serde(rename = "AUTO_REVIEW_FAILED")]
    Failed,
    /// The enforcement record could not fit.
    #[serde(rename = "AUTO_REVIEW_STORAGE_EXHAUSTED")]
    StorageExhausted,
}

impl Decision {
    /// Error reported to all proposed calls, if any.
    pub const fn failure(self) -> Option<&'static str> {
        match self {
            Self::Allowed | Self::UserAllowed | Self::Exempt => None,
            Self::Denied => Some("AUTO_REVIEW_DENIED"),
            Self::UserRejected => Some("AUTO_REVIEW_USER_REJECTED"),
            Self::Failed => Some("AUTO_REVIEW_FAILED"),
        }
    }
}

/// Minimal conversation projection. No reviewer text, arguments or hidden reasoning.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Badge {
    /// Model settlement sequence.
    pub fact_anchor: u64,
    /// Exact source effect used to correlate Tool calls.
    pub source: EffectId,
    /// Batch resolution.
    pub decision: Decision,
}

impl Badge {
    fn follows(&self, anchor: u64, pending: Option<&EffectId>) -> bool {
        if self.decision == Decision::Exempt {
            self.fact_anchor > anchor
        } else {
            self.fact_anchor == anchor && pending == Some(&self.source)
        }
    }
}

/// One sealed segment. The control containing it owns the only reference needed.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Segment {
    /// Safe, indexed resolution.
    pub badge: Badge,
    /// Digest returned by CAS publication.
    pub sha256: String,
    /// Exact byte count.
    pub byte_len: u32,
    /// Number of individual decisions.
    pub calls: u32,
}

/// A compact replacement. Prior controls retain all earlier immutable segments.
#[derive(Clone, Default, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Head {
    /// Bounded execution state.
    pub checkpoint: Checkpoint,
    /// Total committed outcomes.
    pub segments: u16,
    /// Total immutable bytes.
    pub bytes: u32,
    /// Aggregate number of attempts and call decisions.
    pub records: u32,
    /// Last proposed response. An interrupted response cannot be retried.
    pub fact_anchor: u64,
    /// Only the new segment, absent on attempt publication.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Segment>,
}

fn invalid() -> SessionError {
    SessionError::Invalid("invalid automatic review head".into())
}

impl Head {
    /// Checks the exact outstanding storage needed without evicting any predecessor.
    pub fn admits(&self, calls: u32, bytes: u32) -> bool {
        self.segments < MAX_SEGMENTS
            && calls > 0
            && bytes <= MAX_SEGMENT
            && self.bytes < MAX_BYTES
            && bytes <= MAX_BYTES - self.bytes
            && self.records <= MAX_RECORDS
            && calls <= MAX_RECORDS - self.records
    }

    /// Record the entire response before starting review, including any corrective retry.
    pub fn begin(&mut self, attempt: Attempt, calls: u32) -> Result<()> {
        if attempt.fact_anchor <= self.fact_anchor {
            return Err(invalid());
        }
        if !self.admits(calls.saturating_add(1), 0) {
            return Err(SessionError::Invalid(EXHAUSTED.into()));
        }
        self.fact_anchor = attempt.fact_anchor;
        self.checkpoint.in_flight_attempt = Some(attempt);
        self.records += 1;
        self.outcome = None;
        Ok(())
    }

    /// Check the source and capacity before writing the segment. Only applying
    /// the returned operation with its CAS digest changes this head.
    pub fn admit_outcome(
        &mut self,
        badge: Badge,
        calls: u32,
        byte_len: u32,
        reset_denials: bool,
    ) -> Result<impl FnOnce(String) + '_> {
        let pending = self
            .checkpoint
            .in_flight_attempt
            .as_ref()
            .filter(|attempt| attempt.fact_anchor == self.fact_anchor)
            .map(|attempt| &attempt.source);
        if !badge.follows(self.fact_anchor, pending) {
            return Err(invalid());
        }
        if !self.admits(calls, byte_len) {
            return Err(SessionError::Invalid(EXHAUSTED.into()));
        }
        Ok(move |sha256| {
            self.checkpoint.in_flight_attempt = None;
            self.checkpoint.denials = match badge.decision {
                Decision::Denied if reset_denials => 1,
                Decision::Denied => (self.checkpoint.denials + 1).min(3),
                _ => 0,
            };
            self.fact_anchor = badge.fact_anchor;
            self.segments += 1;
            self.records += calls;
            self.bytes += byte_len;
            self.outcome = Some(Segment {
                badge,
                sha256,
                byte_len,
                calls,
            });
        })
    }

    fn references(&self) -> Result<ReferenceCollector> {
        let mut refs = ReferenceCollector::default();
        if self.fact_anchor == 0
            || self.segments > MAX_SEGMENTS
            || self.bytes > MAX_BYTES
            || self.records > MAX_RECORDS
            || self.records < u32::from(self.segments)
            || self.checkpoint.denials > 3
            || self.checkpoint.instructions.as_ref().is_some_and(|i| {
                i.through == 0
                    || i.through > self.fact_anchor
                    || i.text.is_empty()
                    || i.text.len() > MAX_INSTRUCTIONS
            })
        {
            return Err(invalid());
        }
        match (&self.outcome, &self.checkpoint.in_flight_attempt) {
            (Some(outcome), None)
                if self.segments != 0
                    && outcome.calls > 0
                    && outcome.calls <= self.records
                    && outcome.badge.fact_anchor == self.fact_anchor
                    && outcome.byte_len <= MAX_SEGMENT
                    && outcome.byte_len <= self.bytes =>
            {
                ReferenceCollector::check_cas(
                    &outcome.sha256,
                    u64::from(outcome.byte_len),
                    Some(&mut refs),
                )
                .map_err(SessionError::Invalid)?;
            }
            (None, Some(a)) if self.records != 0 && a.fact_anchor == self.fact_anchor => {}
            _ => return Err(invalid()),
        }
        Ok(refs)
    }

    /// Seal a domain snapshot without copying any predecessor CAS data.
    pub fn snapshot(&self) -> Result<DomainSnapshot> {
        let references = self.references()?;
        let state = DomainStateValue::from_bounded(self)?;
        if state.encoded_len() > MAX_CHECKPOINT {
            return Err(SessionError::Invalid(EXHAUSTED.into()));
        }
        Ok(DomainSnapshot::new(DomainIdentity::AUTO_REVIEW, state).with_references(references))
    }

    /// Validate a persisted checkpoint at the owning boundary.
    pub fn from_snapshot(snapshot: &DomainSnapshot) -> Result<Self> {
        if snapshot.identity() != &DomainIdentity::AUTO_REVIEW
            || snapshot.state().encoded_len() > MAX_CHECKPOINT
        {
            return Err(invalid());
        }
        let head = Self::deserialize(snapshot.state().value()).map_err(|_| invalid())?;
        if &head.references()? != snapshot.references() {
            return Err(invalid());
        }
        Ok(head)
    }
}

/// State needed only while replaying a single Session's review controls in order.
#[derive(Debug, Default)]
pub struct Replay {
    anchor: u64,
    pending: Option<(TurnId, EffectId)>,
    records: u32,
    bytes: u32,
}

impl Replay {
    /// Decode the next checkpoint and check its contribution to the running totals.
    /// The caller checks the segment count against the projected badges.
    pub fn read(&mut self, turn: &TurnId, snapshot: &DomainSnapshot) -> Result<Head> {
        let head = Head::from_snapshot(snapshot)?;
        rsi_counters::observe!(Verification);
        let (records, bytes) = if let Some(segment) = &head.outcome {
            let pending = self
                .pending
                .as_ref()
                .filter(|(owner, _)| owner == turn)
                .map(|(_, source)| source);
            if !segment.badge.follows(self.anchor, pending) {
                return Err(invalid());
            }
            (segment.calls, segment.byte_len)
        } else {
            if head.fact_anchor <= self.anchor {
                return Err(invalid());
            }
            (1, 0)
        };
        // Both operands have already passed the per-Session ceilings.
        if self.records + records != head.records || self.bytes + bytes != head.bytes {
            return Err(invalid());
        }
        self.anchor = head.fact_anchor;
        self.records = head.records;
        self.bytes = head.bytes;
        self.pending = head
            .checkpoint
            .in_flight_attempt
            .as_ref()
            .map(|attempt| (turn.clone(), attempt.source.clone()));
        Ok(head)
    }
}
