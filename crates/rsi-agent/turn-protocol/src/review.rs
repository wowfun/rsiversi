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

/// Inputs from the same domain read as the committed attempt.
#[derive(Debug)]
pub struct ResponseReview {
    /// Durable instructions and current attempt.
    pub checkpoint: auto_review::Checkpoint,
    /// Settlement of the preceding denial, absent after other outcomes or interruption.
    pub previous_denial: Option<u64>,
}

/// One outcome for the entire proposed batch. Publication never grants replay.
#[derive(Debug)]
pub struct ResponseResolution {
    /// Batch decision.
    pub decision: auto_review::Decision,
    /// Reviewer-only replacement for previous compacted instructions.
    pub instructions: Option<auto_review::Instructions>,
    /// Trusted input or an intervening response with calls breaks a denial streak.
    pub reset_denials: bool,
    /// Immutable record of the decisions, encoded by their owner.
    pub segment: Vec<u8>,
}

/// The sole one-time prompt for a failed response review. Never remembered.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct ResponseFallbackPrompt {
    batch: FallbackBatch,
    #[serde(skip)]
    encoded_len: usize,
}

/// Exact response shown in one choice, borrowed during admission.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FallbackBatch<A = serde_json::Value> {
    /// Current executive claim, unique within this process.
    pub claim_id: u64,
    /// Session owning the choice.
    pub session_id: SessionId,
    /// Claimed Turn.
    pub turn_id: TurnId,
    /// Exact model response covered by the choice.
    pub source_model_effect_id: EffectId,
    /// Every proposed call in source order, with unabridged arguments.
    pub calls: Vec<FallbackCall<A>>,
}

/// Full proposed action for human review.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FallbackCall<A = serde_json::Value> {
    /// Model-facing Tool name.
    pub name: String,
    /// Original arguments as admitted.
    pub arguments: A,
}

/// Maximum size of the complete prompt. Partial choices are never offered.
pub const MAXIMUM_RESPONSE_PROMPT_BYTES: usize = 64 * 1024;

impl<A: Serialize> FallbackBatch<A> {
    fn measure(&self) -> Result<usize, &'static str> {
        if self.calls.is_empty() {
            return Err("empty response choice");
        }
        rsi_api_protocol::measure_json(self, MAXIMUM_RESPONSE_PROMPT_BYTES)
            .map_err(|_| "response choice exceeds its bound")
    }
}

impl<'de> Deserialize<'de> for ResponseFallbackPrompt {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let batch = FallbackBatch::deserialize(deserializer)?;
        let encoded_len = batch.measure().map_err(serde::de::Error::custom)?;
        Ok(Self { batch, encoded_len })
    }
}

impl std::ops::Deref for ResponseFallbackPrompt {
    type Target = FallbackBatch;
    fn deref(&self) -> &Self::Target {
        &self.batch
    }
}

impl ResponseFallbackPrompt {
    /// Own the proposed arguments only if the complete choice can be delivered.
    pub fn admit<'a>(
        claim_id: u64,
        session_id: SessionId,
        turn_id: TurnId,
        source_model_effect_id: EffectId,
        calls: impl Iterator<Item = (&'a str, &'a serde_json::Value)>,
    ) -> Option<Self> {
        let proposed = FallbackBatch {
            claim_id,
            session_id,
            turn_id,
            source_model_effect_id,
            calls: calls
                .map(|(name, arguments)| FallbackCall {
                    name: name.to_owned(),
                    arguments,
                })
                .collect(),
        };
        let encoded_len = proposed.measure().ok()?;
        let batch = FallbackBatch {
            calls: proposed
                .calls
                .into_iter()
                .map(|call| FallbackCall {
                    name: call.name,
                    arguments: call.arguments.clone(),
                })
                .collect(),
            claim_id,
            session_id: proposed.session_id,
            turn_id: proposed.turn_id,
            source_model_effect_id: proposed.source_model_effect_id,
        };
        Some(Self { batch, encoded_len })
    }

    /// Compact wire length of this immutable choice.
    pub const fn encoded_len(&self) -> usize {
        self.encoded_len
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn response_admission_and_wire_decode_share_the_exact_limit() {
        let admit = |arguments: &Value| {
            ResponseFallbackPrompt::admit(
                1,
                SessionId::new("s").unwrap(),
                TurnId::new("t").unwrap(),
                EffectId::new("m").unwrap(),
                std::iter::once(("write", arguments)),
            )
        };
        let framing = admit(&json!("")).unwrap().encoded_len();
        let text = "x".repeat(MAXIMUM_RESPONSE_PROMPT_BYTES - framing);
        let prompt = admit(&json!(text)).unwrap();
        let wire = serde_json::to_vec(&prompt).unwrap();
        assert_eq!(wire.len(), MAXIMUM_RESPONSE_PROMPT_BYTES);
        assert_eq!(prompt.encoded_len(), wire.len());
        assert_eq!(
            serde_json::from_slice::<ResponseFallbackPrompt>(&wire).unwrap(),
            prompt
        );
        let mut fields = serde_json::to_value(&prompt).unwrap();
        let too_big = json!(format!("{text}x"));
        assert!(admit(&too_big).is_none());
        fields["calls"][0]["arguments"] = too_big;
        assert!(serde_json::from_value::<ResponseFallbackPrompt>(fields.clone()).is_err());
        fields["calls"] = json!([]);
        assert!(serde_json::from_value::<ResponseFallbackPrompt>(fields).is_err());
    }
}
