//! Ordered usage reduction without history retention or model execution.

use rsi_agent_session_protocol::{
    EffectId, LanguageAttemptFact, LanguageAttemptStage, ModelAttemptLog, ModelEventPurpose,
    OutputBudgetTable, SessionFact, SessionFactBody, TurnId,
};
use rsi_ai_protocol::{LanguageEvent, ModelRef, ReasoningEffortId, TokenUsage};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Recorded whole-Session timing; counts identify the evidence behind each sum.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionTiming {
    pub turns: u64,
    pub timed_turns: u64,
    pub total_ms: u64,
    pub timed_attempts: u64,
    pub model_ms: u64,
    pub first_token_attempts: u64,
    pub first_token_ms: u64,
    pub decode_ms: u64,
    pub decode_output_tokens: u64,
}

/// Reported facts of one completed or failed model attempt.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptMetrics {
    pub turn: Option<TurnId>,
    pub effect: EffectId,
    pub model: ModelRef,
    pub config_generation: u64,
    pub reasoning_effort: Option<ReasoningEffortId>,
    pub usage: Option<TokenUsage>,
    pub elapsed_ms: Option<u64>,
    pub failed: bool,
    pub terminal_seq: u64,
}

/// Relative weights for the visible context breakdown. These are bytes, not tokens.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ContextComposition {
    system: u64,
    tools: u64,
    messages: u64,
}

impl ContextComposition {
    fn recorded(fact: &SessionFact) -> Option<Self> {
        let rsi_agent_session_protocol::RequestEvidence::Available {
            system,
            tools,
            manifest,
            ..
        } = fact.body().request_evidence()?
        else {
            return None;
        };
        Some(Self {
            system: system.bytes() as u64,
            tools: tools.bytes() as u64,
            // The admitted manifest holds at most six counts, each bounded to 512 MiB.
            messages: manifest.iter().map(|part| part.bytes).sum(),
        })
    }
}

/// Last finished ordinary request's observed input and captured capacity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContextUsage {
    description: rsi_ai_protocol::LanguageModelDescription,
    max_output_tokens: Option<u32>,
    input_tokens: u64,
    finished_seq: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    composition: Option<ContextComposition>,
    #[serde(skip)]
    input_capacity_tokens: u32,
}
impl<'de> Deserialize<'de> for ContextUsage {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            description: rsi_ai_protocol::LanguageModelDescription,
            max_output_tokens: Option<u32>,
            input_tokens: u64,
            finished_seq: u64,
            composition: Option<ContextComposition>,
        }
        let wire = Wire::deserialize(deserializer)?;
        let input_capacity_tokens = Self::capacity(&wire.description, wire.max_output_tokens)
            .map_err(serde::de::Error::custom)?;
        Ok(Self {
            description: wire.description,
            max_output_tokens: wire.max_output_tokens,
            input_tokens: wire.input_tokens,
            finished_seq: wire.finished_seq,
            composition: wire.composition,
            input_capacity_tokens,
        })
    }
}
impl ContextUsage {
    fn capacity(
        description: &rsi_ai_protocol::LanguageModelDescription,
        max_output_tokens: Option<u32>,
    ) -> Result<u32, &'static str> {
        description
            .profile()
            .input_capacity_tokens(max_output_tokens)
            .map_err(|_| "invalid captured request output capacity")
    }
    pub fn description(&self) -> &rsi_ai_protocol::LanguageModelDescription {
        &self.description
    }
    pub const fn input_tokens(&self) -> u64 {
        self.input_tokens
    }
    pub const fn finished_seq(&self) -> u64 {
        self.finished_seq
    }
    pub fn input_capacity(&self) -> u32 {
        self.input_capacity_tokens
    }
}

/// One Session's totals at a durable Fact cursor; child and inherited Facts are excluded by acquisition.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionMetrics {
    pub timing: SessionTiming,
    pub through_seq: u64,
    pub attempts: u64,
    pub reported_attempts: u64,
    pub failed_attempts: u64,
    pub tokens: TokenUsage,
    pub last_attempt: Option<AttemptMetrics>,
    pub last_context: Option<ContextUsage>,
    pub configured_cost: crate::ConfiguredCost,
}

impl SessionMetrics {
    /// Validates counters and their durable cursor relationships at API ingress.
    /// # Errors
    /// Rejects inconsistent counters, cursors or configured cost totals.
    pub fn validate(&self) -> Result<(), &'static str> {
        self.configured_cost.validate(self.attempts)?;
        if self.timing.timed_turns > self.timing.turns
            || self.timing.timed_attempts > self.attempts
            || self.timing.first_token_attempts > self.timing.timed_attempts
            || self.timing.decode_output_tokens > self.tokens.output_tokens()
            || self.timing.first_token_ms > self.timing.model_ms
            || self.timing.decode_ms > self.timing.model_ms
            || (self.timing.timed_turns == 0 && self.timing.total_ms != 0)
            || (self.timing.timed_attempts == 0 && self.timing.model_ms != 0)
            || (self.timing.first_token_attempts == 0 && self.timing.first_token_ms != 0)
            || (self.timing.decode_ms == 0 && self.timing.decode_output_tokens != 0)
        {
            return Err("invalid Session timing counters");
        }
        if self.reported_attempts > self.attempts
            || self.failed_attempts > self.attempts
            || self.last_attempt.as_ref().is_some_and(|attempt| {
                attempt.config_generation == 0
                    || attempt.terminal_seq == 0
                    || attempt.terminal_seq > self.through_seq
            })
            || self.last_context.as_ref().is_some_and(|context| {
                context.finished_seq == 0 || context.finished_seq > self.through_seq
            })
        {
            return Err("invalid Session metrics counters or cursor");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct RequestDetails {
    composition: Option<ContextComposition>,
    description: Option<rsi_ai_protocol::LanguageModelDescription>,
    model: ModelRef,
    config_generation: u64,
    reasoning_effort: Option<ReasoningEffortId>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct OpenAttempt {
    turn: Option<TurnId>,
    effect: EffectId,
    details: Option<RequestDetails>,
    started_ms: Option<u64>,
    purpose: ModelEventPurpose,
    price_quote: Option<rsi_agent_session_protocol::PriceQuote>,
}

/// Bounded reducer of one Session's contiguous durable Fact stream.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MetricsReducer {
    summary: SessionMetrics,
    open: Option<OpenAttempt>,
    output_budgets: OutputBudgetTable,
    turn_starts: BTreeMap<TurnId, u64>,
    totals_only: bool,
}

impl MetricsReducer {
    /// Starts a reduction with the immutable request caps of this Session.
    pub fn new(output_budgets: OutputBudgetTable) -> Self {
        Self {
            output_budgets,
            ..Self::default()
        }
    }
    /// Reduces one tree member without retaining model details or Turn timings.
    pub fn for_totals() -> Self {
        Self {
            totals_only: true,
            ..Self::default()
        }
    }
    pub fn summary(&self) -> &SessionMetrics {
        &self.summary
    }

    /// Applies a Fact atomically. Replayed cursors are inert; gaps and impossible grammar fail.
    /// # Errors
    /// Rejects a sequence gap, invalid request lifecycle or counter overflow.
    pub fn observe(&mut self, fact: &SessionFact) -> Result<(), &'static str> {
        if fact.seq() <= self.summary.through_seq {
            return Ok(());
        }
        if self.summary.through_seq.checked_add(1) != Some(fact.seq()) {
            return Err("metrics Fact sequence gap");
        }
        if let Some(attempt) = fact.body().language_attempt() {
            self.observe_attempt(attempt, fact)?;
        } else {
            self.observe_turn(fact)?;
        }
        self.summary.through_seq = fact.seq();
        Ok(())
    }

    fn observe_turn(&mut self, fact: &SessionFact) -> Result<(), &'static str> {
        let timing = &mut self.summary.timing;
        match fact.body() {
            SessionFactBody::TurnAccepted { turn_id, .. }
            | SessionFactBody::MessageTurnAccepted { turn_id, .. }
            | SessionFactBody::ImageRequested { turn_id, .. }
                if !self.totals_only =>
            {
                if !self.turn_starts.contains_key(turn_id) {
                    if self.turn_starts.len() == rsi_agent_session_protocol::MAXIMUM_LIVE_TURNS {
                        return Err("too many nonterminal Turns in Session timing");
                    }
                    timing.turns = add(timing.turns, 1)?;
                    self.turn_starts
                        .insert(turn_id.clone(), fact.timestamp_ms());
                }
            }
            SessionFactBody::TurnTerminal { turn_id, .. } => {
                if let Some(&start) = self.turn_starts.get(turn_id) {
                    if let Some(elapsed) = fact.timestamp_ms().checked_sub(start) {
                        let total = add(timing.total_ms, elapsed)?;
                        timing.timed_turns = add(timing.timed_turns, 1)?;
                        timing.total_ms = total;
                    }
                    self.turn_starts.remove(turn_id);
                }
                if self
                    .open
                    .as_ref()
                    .is_some_and(|open| open.turn.as_ref() == Some(turn_id))
                {
                    self.open = None;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn observe_attempt(
        &mut self,
        LanguageAttemptFact {
            turn,
            effect,
            stage,
        }: LanguageAttemptFact<'_>,
        fact: &SessionFact,
    ) -> Result<(), &'static str> {
        use LanguageAttemptStage as Stage;
        match stage {
            Stage::Prepared(snapshot, purpose, price_quote) => {
                if self.open.as_ref().is_some_and(|open| open.turn.is_some()) {
                    return Err("interleaved Session model attempts");
                }
                let attempts = add(self.summary.attempts, 1)?;
                let details = if self.totals_only {
                    None
                } else {
                    Some(RequestDetails {
                        composition: ContextComposition::recorded(fact),
                        description: rsi_ai_protocol::LanguageModelDescription::from_snapshot(
                            snapshot,
                        )
                        .ok(),
                        model: ModelRef::new(&snapshot.deployment_id, &snapshot.model)
                            .map_err(|_| "invalid prepared model")?,
                        config_generation: snapshot.config_generation,
                        reasoning_effort: snapshot
                            .language_settings
                            .as_ref()
                            .and_then(|settings| settings.effective_reasoning_effort.clone()),
                    })
                };
                self.summary.configured_cost.intent(price_quote)?;
                self.summary.attempts = attempts;
                self.open = Some(OpenAttempt {
                    price_quote: price_quote.cloned(),
                    turn: turn.cloned(),
                    effect: effect.clone(),
                    details,
                    started_ms: None,
                    purpose,
                });
            }
            Stage::Started => {
                let open = self.exact(turn, effect)?;
                if open.started_ms.is_some() {
                    return Err("duplicate model start");
                }
                open.started_ms = Some(fact.timestamp_ms());
            }
            Stage::Settled(attempt, purpose) => {
                if self.exact(turn, effect)?.purpose != purpose {
                    return Err("metrics model purpose mismatch");
                }
                self.settle(attempt, fact.seq())?;
            }
        }
        Ok(())
    }

    fn exact(
        &mut self,
        turn: Option<&TurnId>,
        effect: &EffectId,
    ) -> Result<&mut OpenAttempt, &'static str> {
        self.open
            .as_mut()
            .filter(|open| open.turn.as_ref() == turn && &open.effect == effect)
            .ok_or("model event has no matching metrics intent")
    }

    fn settle(&mut self, attempt: &ModelAttemptLog, seq: u64) -> Result<(), &'static str> {
        let open = self.open.as_ref().expect("matched attempt");
        let summary = &mut self.summary;
        let failed = matches!(attempt.terminal(), LanguageEvent::Failed { .. });
        let usage = attempt.usage();
        // Preserve the representable interval when the recorded wall clock saturates.
        let elapsed_ms = open
            .started_ms
            .filter(|_| open.details.is_some())
            .map(|start| attempt.elapsed_ms().min(u64::MAX - start));
        let mut timing = summary.timing.clone();
        if let Some(elapsed) = elapsed_ms {
            timing.observe_attempt(elapsed, attempt.first_output_ms(), usage)?;
        }
        let failed_attempts = add(summary.failed_attempts, u64::from(failed))?;
        let mut context = None;
        if let Some(usage) = usage {
            let reported = add(summary.reported_attempts, 1)?;
            let tokens = if summary.reported_attempts == 0 {
                usage
            } else {
                sum_token_usage(summary.tokens, usage)?
            };
            if !failed
                && open.purpose == ModelEventPurpose::Conversation
                && let Some(description) = open
                    .details
                    .as_ref()
                    .and_then(|detail| detail.description.as_ref())
            {
                let cap = self.output_budgets.cap(description.model());
                context = Some((
                    usage.input_tokens(),
                    cap,
                    ContextUsage::capacity(description, cap)?,
                ));
            }
            summary
                .configured_cost
                .usage(open.price_quote.as_ref(), usage)?;
            summary.tokens = tokens;
            summary.reported_attempts = reported;
        }

        let open = self.open.take().expect("matched attempt");
        summary.timing = timing;
        summary.failed_attempts = failed_attempts;
        let Some(details) = open.details else {
            return Ok(());
        };
        if !failed {
            summary.last_context = context.zip(details.description).map(
                |((input_tokens, max_output_tokens, input_capacity_tokens), description)| {
                    ContextUsage {
                        composition: details.composition,
                        description,
                        max_output_tokens,
                        input_tokens,
                        input_capacity_tokens,
                        finished_seq: seq,
                    }
                },
            );
        }
        summary.last_attempt = Some(AttemptMetrics {
            turn: open.turn,
            effect: open.effect,
            model: details.model,
            config_generation: details.config_generation,
            reasoning_effort: details.reasoning_effort,
            usage,
            elapsed_ms,
            failed,
            terminal_seq: seq,
        });
        Ok(())
    }
}

impl SessionTiming {
    fn observe_attempt(
        &mut self,
        elapsed: u64,
        first_output_ms: Option<u64>,
        usage: Option<TokenUsage>,
    ) -> Result<(), &'static str> {
        self.timed_attempts = add(self.timed_attempts, 1)?;
        self.model_ms = add(self.model_ms, elapsed)?;
        if let Some(first) = first_output_ms {
            let first = first.min(elapsed);
            self.first_token_attempts = add(self.first_token_attempts, 1)?;
            self.first_token_ms = add(self.first_token_ms, first)?;
            if let Some(usage) = usage.filter(|_| elapsed > first) {
                self.decode_ms = add(self.decode_ms, elapsed - first)?;
                self.decode_output_tokens = add(self.decode_output_tokens, usage.output_tokens())?;
            }
        }
        Ok(())
    }
}

/// Checked aggregate without a fabricated cross-Session sequence or last request.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageTotals {
    pub attempts: u64,
    pub reported_attempts: u64,
    pub failed_attempts: u64,
    pub tokens: TokenUsage,
    pub configured_cost: crate::ConfiguredCost,
}
impl UsageTotals {
    /// Atomically adds one Session's own counters, including failed reported usage.
    /// # Errors
    /// Rejects invalid input counters, currency capacity or checked overflow.
    pub fn add_session(&mut self, summary: &SessionMetrics) -> Result<(), &'static str> {
        summary.validate()?;
        let mut next = self.clone();
        next.attempts = add(next.attempts, summary.attempts)?;
        next.failed_attempts = add(next.failed_attempts, summary.failed_attempts)?;
        if summary.reported_attempts > 0 {
            next.tokens = if next.reported_attempts == 0 {
                summary.tokens
            } else {
                sum_token_usage(next.tokens, summary.tokens)?
            };
        }
        next.reported_attempts = add(next.reported_attempts, summary.reported_attempts)?;
        next.configured_cost.merge(&summary.configured_cost)?;
        next.validate()?;
        *self = next;
        Ok(())
    }
    /// # Errors
    /// Rejects inconsistent counters, cursors or configured cost totals.
    pub fn validate(&self) -> Result<(), &'static str> {
        self.configured_cost.validate(self.attempts)?;
        if self.failed_attempts > self.attempts || self.reported_attempts > self.attempts {
            return Err("invalid tree usage counters");
        }
        Ok(())
    }
}

fn add(a: u64, b: u64) -> Result<u64, &'static str> {
    a.checked_add(b).ok_or("Session usage overflow")
}
fn subset(a: Option<u64>, b: Option<u64>) -> Result<Option<u64>, &'static str> {
    a.zip(b).map(|(a, b)| add(a, b)).transpose()
}
/// Adds inclusive counts, preserving a subset only if both readings reported it.
///
/// # Errors
/// Returns an error if a component or the combined token total overflows.
pub fn sum_token_usage(a: TokenUsage, b: TokenUsage) -> Result<TokenUsage, &'static str> {
    TokenUsage::new(
        add(a.input_tokens(), b.input_tokens())?,
        add(a.output_tokens(), b.output_tokens())?,
        subset(a.cache_read_tokens(), b.cache_read_tokens())?,
        subset(a.cache_write_tokens(), b.cache_write_tokens())?,
        subset(a.reasoning_tokens(), b.reasoning_tokens())?,
    )
    .map_err(|_| "Session token totals overflow")
}
