//! Immutable history provenance, independent of Agent execution ownership.
use crate::{
    AgentPath, ForkTurnSelection, Result, SessionError, SessionId, TurnId, validate_identifier,
    validate_sha256,
};
use serde::{Deserialize, Serialize};

/// Maximum inherited source intervals retained by one history selection.
pub const MAXIMUM_FORK_HISTORY_DEPTH: usize = 32;

/// Exact durable source boundary. A through point must already be terminal.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ForkPoint {
    /// Excludes the invoking Turn and every later Turn.
    BeforeTurn {
        /// Exact invoking identity.
        turn_id: TurnId,
    },
    /// Inherits this Turn only up to the producing Conversation model intent.
    BeforeStep {
        /// Exact invoking identity.
        turn_id: TurnId,
        /// Canonical Fact sequence of the excluded model intent.
        model_intent_seq: u64,
    },
    /// Includes this completed Turn and excludes every later Turn.
    ThroughTurn {
        /// Exact terminal identity.
        turn_id: TurnId,
    },
}
impl ForkPoint {
    /// Selects history strictly before an invoking Turn.
    pub fn before(turn_id: &TurnId) -> Self {
        Self::BeforeTurn {
            turn_id: turn_id.clone(),
        }
    }
    /// Selects history through an already completed Turn.
    pub fn through(turn_id: &TurnId) -> Self {
        Self::ThroughTurn {
            turn_id: turn_id.clone(),
        }
    }
    /// Borrows the source Turn selected by this point.
    pub const fn turn_id(&self) -> &TurnId {
        match self {
            Self::BeforeTurn { turn_id }
            | Self::BeforeStep { turn_id, .. }
            | Self::ThroughTurn { turn_id } => turn_id,
        }
    }
}

/// Exact selected history with source Header and paired Fact and control positions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct HistoryOrigin {
    /// Exact parent session.
    pub parent_session_id: SessionId,
    /// Fingerprint of the immutable parent Header.
    pub parent_header_fingerprint: String,
    /// Exact source Turn and whether its terminal is included.
    pub point: ForkPoint,
    /// Exclusive parent Fact cursor before the inherited interval.
    pub resolved_after_seq: u64,
    /// Last inherited session sequence, or zero for `none`.
    pub resolved_fact_seq: u64,
    /// Exact canonical control horizon at the selected cut, or zero.
    pub resolved_control_seq: u64,
    /// Caller-requested selection.
    pub requested_turns: ForkTurnSelection,
    /// Number of completed turns actually retained.
    pub effective_turns: u64,
}

impl HistoryOrigin {
    /// Revalidates the immutable lineage boundary.
    pub fn validate(&self) -> Result<()> {
        validate_sha256("parent header fingerprint", &self.parent_header_fingerprint)?;
        if let ForkPoint::BeforeStep {
            model_intent_seq, ..
        } = self.point
        {
            if self.requested_turns == ForkTurnSelection::None
                || self.resolved_after_seq >= self.resolved_fact_seq
                || self.resolved_fact_seq.checked_add(1) != Some(model_intent_seq)
                || self.resolved_control_seq == 0
            {
                return Err(SessionError::Invalid(
                    "inconsistent pre-Step fork cursors".into(),
                ));
            }
            return Ok(());
        }
        self.requested_turns.validate_interval(
            self.resolved_after_seq,
            self.resolved_fact_seq,
            self.resolved_control_seq,
            self.effective_turns,
        )
    }
}

/// Parent binding for a child with or without inherited conversation history.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentParent {
    /// Authenticated selection from a parent Turn.
    History(HistoryOrigin),
    /// Parent of a fresh child with an empty conversation.
    Session {
        /// Exact live parent at creation.
        parent_session_id: SessionId,
        /// Fingerprint of the parent Header that supplied the child's authority.
        parent_header_fingerprint: String,
    },
}

impl From<HistoryOrigin> for AgentParent {
    fn from(history: HistoryOrigin) -> Self {
        Self::History(history)
    }
}

impl AgentParent {
    /// Immediate parent, independently of the selected conversation prefix.
    pub const fn session_id(&self) -> &SessionId {
        match self {
            Self::History(history) => &history.parent_session_id,
            Self::Session {
                parent_session_id, ..
            } => parent_session_id,
        }
    }

    /// Exact captured parent Header.
    pub fn fingerprint(&self) -> &str {
        rsi_counters::observe!(Fingerprinting);
        match self {
            Self::History(history) => &history.parent_header_fingerprint,
            Self::Session {
                parent_header_fingerprint,
                ..
            } => parent_header_fingerprint,
        }
    }

    /// Selected history, when the creator requested a fork.
    pub const fn history(&self) -> Option<&HistoryOrigin> {
        match self {
            Self::History(history) => Some(history),
            Self::Session { .. } => None,
        }
    }
}

/// Agent-tree membership and its immutable parent binding.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ForkOrigin {
    /// The source Session or a selected prefix of its history.
    #[serde(flatten)]
    pub parent: AgentParent,
    /// Agent-tree root shared by descendants.
    pub root_session_id: SessionId,
    /// Stable child path below the root.
    pub path: AgentPath,
    /// Sibling-unique model-facing task name.
    pub task_name: String,
}
impl ForkOrigin {
    /// Revalidates Agent membership and its history binding.
    pub fn validate(&self) -> Result<()> {
        match &self.parent {
            AgentParent::History(history) => history.validate()?,
            AgentParent::Session {
                parent_header_fingerprint,
                ..
            } => {
                validate_sha256("parent header fingerprint", parent_header_fingerprint)?;
            }
        }
        validate_identifier("subagent task name", &self.task_name)?;
        if self.path.depth() == 0 {
            return Err(SessionError::Invalid(
                "Agent lineage requires a non-root path".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum SessionOrigin {
    Agent { origin: ForkOrigin },
    Independent { history: HistoryOrigin },
}
