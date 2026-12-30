//! Private response-wide decisions. No single-Tool rule can answer these requests.
use super::{CancellationToken, EffectId, LocalContract, SessionId, TurnId, async_trait, fmt};
use rsi_agent_session_protocol::{ApprovalPromptPolicy, auto_review};
use serde::{Deserialize, Serialize};

/// One live response gate. Withdrawal invalidates outstanding I/O and choices.
#[derive(Clone, Debug)]
pub struct ResponsePolicy {
    /// Whether to classify native actions for the all-safe shortcut.
    pub safe_calls: bool,
    /// Never suppresses human fallback, including in a delegated Session.
    pub prompt: ApprovalPromptPolicy,
    /// Resolves on disable or replacement of the live authority.
    pub withdrawn: CancellationToken,
}

/// One outcome for the entire proposed batch. Publication never grants replay.
#[derive(Debug)]
pub struct ResponseResolution {
    /// Batch decision.
    pub decision: auto_review::Decision,
    /// Reviewer-only replacement for previous compacted instructions.
    pub instructions: Option<auto_review::Instructions>,
    /// New direct input since the preceding decision breaks a denial streak.
    pub reset_denials: bool,
    /// Immutable record of the decisions, encoded by their owner.
    pub segment: Vec<u8>,
}

/// The sole one-time prompt for a failed response review. Never remembered.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResponseFallbackPrompt {
    /// Current executive claim, unique within this process.
    pub claim_id: u64,
    /// Session owning the choice.
    pub session_id: SessionId,
    /// Claimed Turn.
    pub turn_id: TurnId,
    /// Exact model response covered by the choice.
    pub source_model_effect_id: EffectId,
    /// Every proposed call in source order, with unabridged arguments.
    pub calls: Vec<FallbackCall>,
}

/// Full proposed action for human review.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FallbackCall {
    /// Model-facing Tool name.
    pub name: String,
    /// Original arguments as admitted.
    pub arguments: serde_json::Value,
}

/// Maximum size of the complete prompt. Partial choices are never offered.
pub const MAXIMUM_RESPONSE_PROMPT_BYTES: usize = 64 * 1024;

/// One-shot human resolution. Dropping the request must withdraw it.
#[async_trait]
pub trait ResponseFallback: fmt::Debug + Send + Sync + 'static {
    /// Return None if unavailable, expired, or unanswered.
    async fn request(&self, prompt: ResponseFallbackPrompt) -> Option<bool>;
}

/// Optional local owner of one-shot prompts.
#[derive(Debug)]
pub struct ResponseFallbackContract;
impl LocalContract for ResponseFallbackContract {
    const KEY: &'static str = "rsi.agent.response-fallback";
    type Service = dyn ResponseFallback;
}
