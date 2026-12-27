//! Metadata-only, generation-owned activity without cold Session hydration.
use crate::{SessionId, TurnId};
use serde::{Deserialize, Serialize};

/// Current ownership of native activity, not external-effect settlement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActivityStatus {
    /// A durable Turn is open and the sampled current Kernel owns work.
    Running,
    /// No open Turn exists at the durable cut.
    Idle,
    /// Durable open work has no current local owner or an owner read failed.
    Unknown,
}
/// Exact live human interaction, with no copied question or tool payload.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ActivityRequest {
    /// Approval owner validates this exact Session/Turn/request tuple.
    Approval {
        /// Owning Turn.
        turn: TurnId,
        /// Exact broker request identity.
        request: String,
    },
    /// Question owner validates this exact Session/Turn/request tuple.
    Question {
        /// Owning Turn.
        turn: TurnId,
        /// Exact broker request identity.
        request: String,
    },
}
impl ActivityRequest {
    /// Checks the opaque request ID at the receiving boundary using its broker's grammar.
    pub fn has_valid_identity(&self) -> bool {
        match self {
            Self::Approval { request, .. } => {
                (1..=rsi_approval_protocol::MAXIMUM_APPROVAL_FIELD_BYTES).contains(&request.len())
            }
            Self::Question { request, .. } => {
                rsi_user_questions_protocol::validate_identity(request).is_ok()
            }
        }
    }
}
/// One bounded native attention candidate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionActivity {
    /// Exact native Session identity.
    pub session: SessionId,
    /// Exact durable Fact watermark at this activity cut.
    pub fact_seq: u64,
    /// Current-owner classification.
    pub status: ActivityStatus,
    /// Running descendants visible in the same bounded cut.
    pub running_subagents: u8,
    /// At most 32 current exact interaction targets.
    pub requests: Vec<ActivityRequest>,
    /// More live interactions were omitted.
    pub truncated: bool,
}
/// At most 128 distinct candidates, without loading historical transcripts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionActivityPage {
    /// Bounded current-generation candidates.
    pub entries: Vec<SessionActivity>,
    /// Additional residents or interactions were omitted.
    pub truncated: bool,
}
