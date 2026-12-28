//! Compact language attempt projection. Request bodies stay in the Agent Store.

use rsi_agent_session_protocol::{
    CompactionTrigger, EffectId, EvidenceUnavailable, LanguageAttemptFact, LanguageAttemptStage,
    ManualCompactionEvent, ModelEventPurpose, ModelPurpose, RequestEvidence, ScheduledModelRetry,
    SessionFact, SessionFactBody, TurnId,
};
use rsi_ai_protocol::{ErrorKind, FinishReason, LanguageEvent, TokenUsage};
use serde::{Deserialize, Serialize};

/// Visible source boundaries of one compaction. No copied message ranges.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestCompaction {
    /// Why this summary was requested.
    pub trigger: CompactionTrigger,
    /// Original canonical message bytes.
    pub original_bytes: u64,
    /// Last eligible source Fact.
    pub through_seq: u64,
}

/// Credential-free reason attached to a failed provider attempt.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestFailure {
    /// Normalized provider error category.
    pub kind: ErrorKind,
    /// Bounded summary safe for clients.
    pub safe_summary: String,
    /// HTTP status when available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
}

/// The portion of a language attempt present on this conversation page.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationModelRequest {
    /// Earliest observed Fact for this effect in this page.
    pub seq: u64,
    /// Timestamp of that same Fact.
    pub timestamp_ms: u64,
    /// Attempt identity within its Turn or idle command.
    pub effect_id: EffectId,
    /// Absent for idle manual compaction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Exact address for reading recorded request evidence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intent_seq: Option<u64>,
    /// Durable authorization to dispatch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_seq: Option<u64>,
    /// Recorded model response, including failures.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settled_seq: Option<u64>,
    /// Request purpose, absent on a start-only page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose: Option<ModelEventPurpose>,
    /// Configured model selected before I/O.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Configured provider deployment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deployment_id: Option<String>,
    /// Why request evidence is absent on this intent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<EvidenceUnavailable>,
    /// Source horizon and trigger for a summary request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compaction: Option<RequestCompaction>,
    /// Terminal offset for this attempt, excluding any retry delay.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
    /// Offset of the first text, reasoning or Tool argument fragment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_output_ms: Option<u64>,
    /// Usage actually reported by this attempt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<TokenUsage>,
    /// Next effect and delay reserved by this settlement.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry: Option<ScheduledModelRetry>,
    /// Successful or cancelled provider finish.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<FinishReason>,
    /// Safe provider failure details.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<RequestFailure>,
}

impl ConversationModelRequest {
    pub(super) fn observe(
        rows: &mut Vec<Self>,
        fact: &SessionFact,
        attempt: LanguageAttemptFact<'_>,
    ) -> Option<TokenUsage> {
        if let Some(row) = rows.last_mut()
            && row.turn_id.as_ref() == attempt.turn
            && row.effect_id == *attempt.effect
        {
            row.apply(fact, attempt.stage);
            return row.tokens;
        }
        let row = Self::single(fact, attempt);
        let usage = row.tokens;
        rows.push(row);
        usage
    }

    /// One observed stage, including a settlement whose start is on a previous page.
    pub fn from_fact(fact: &SessionFact) -> Option<Self> {
        Some(Self::single(fact, fact.body().language_attempt()?))
    }

    fn single(fact: &SessionFact, attempt: LanguageAttemptFact<'_>) -> Self {
        let mut row = Self {
            seq: fact.seq(),
            timestamp_ms: fact.timestamp_ms(),
            turn_id: attempt.turn.cloned(),
            effect_id: attempt.effect.clone(),
            intent_seq: None,
            started_seq: None,
            settled_seq: None,
            purpose: None,
            model: None,
            deployment_id: None,
            unavailable: None,
            compaction: None,
            elapsed_ms: None,
            first_output_ms: None,
            tokens: None,
            retry: None,
            finish_reason: None,
            failure: None,
        };
        row.apply(fact, attempt.stage);
        row
    }

    fn apply(&mut self, fact: &SessionFact, stage: LanguageAttemptStage<'_>) {
        match stage {
            LanguageAttemptStage::Prepared(snapshot, purpose, _) => {
                self.intent_seq = Some(fact.seq());
                self.purpose = Some(purpose);
                self.model = Some(snapshot.model.clone());
                self.deployment_id = Some(snapshot.deployment_id.clone());
                if let Some(RequestEvidence::Unavailable { reason }) =
                    fact.body().request_evidence()
                {
                    self.unavailable = Some(*reason);
                }
                let plan = match fact.body() {
                    SessionFactBody::ModelIntent {
                        purpose: ModelPurpose::ContextCompaction(plan),
                        ..
                    } => Some(plan.as_ref()),
                    SessionFactBody::ManualCompaction {
                        event: ManualCompactionEvent::Prepared(prepared),
                        ..
                    } => Some(&prepared.plan),
                    _ => None,
                };
                self.compaction = plan.map(|plan| RequestCompaction {
                    trigger: plan.trigger.clone(),
                    through_seq: plan.through_seq,
                    original_bytes: plan.original_bytes,
                });
            }
            LanguageAttemptStage::Started => self.started_seq = Some(fact.seq()),
            LanguageAttemptStage::Settled(log, purpose) => {
                self.settled_seq = Some(fact.seq());
                self.purpose = Some(purpose);
                self.elapsed_ms = Some(log.elapsed_ms());
                self.first_output_ms = log.first_output_ms();
                self.tokens = log.usage();
                self.retry = log.scheduled_retry().cloned();
                match log.terminal() {
                    LanguageEvent::Finished { reason, .. } => {
                        self.finish_reason = Some(reason.clone());
                    }
                    LanguageEvent::Failed { error, .. } => {
                        self.failure = Some(RequestFailure {
                            kind: error.kind(),
                            status: error.status(),
                            safe_summary: error.safe_summary().into(),
                        });
                    }
                    _ => unreachable!("an admitted attempt always has a terminal event"),
                }
            }
        }
    }
}
