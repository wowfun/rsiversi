//! Bounded source proofs; ordinary model prose never enters this state.

use super::*;
use rsi_agent_session_protocol::{ModelAttemptLog, ModelSelection, StepToolName};
use rsi_ai_protocol::{ModelRef, ToolCallKind};
use rsi_tools_protocol::{ToolArgumentProof, ToolArguments};
use sha2::Sha256;
use std::hash::{Hash as _, Hasher};

// Private to the current response. Replay derives both sides anew, so
// typed Hash equality suffices without a second canonical JSON encoding.
#[derive(Clone, Copy, Hash)]
enum Arguments<'a> {
    Text(&'a str),
    Json(&'a serde_json::Value),
}

fn argument_proof(value: &serde_json::Value) -> [u8; 32] {
    proof(match value {
        serde_json::Value::String(text) => Arguments::Text(text),
        other => Arguments::Json(other),
    })
}

fn proof(value: Arguments<'_>) -> [u8; 32] {
    struct Input(Sha256);
    impl Hasher for Input {
        fn write(&mut self, bytes: &[u8]) {
            self.0.update(bytes);
        }
        fn finish(&self) -> u64 {
            u64::from_be_bytes(self.0.clone().finalize()[..8].try_into().unwrap())
        }
    }
    rsi_counters::observe!(Fingerprinting);
    let mut input = Input(rsi_counters::observe!(Hashing, Sha256::new()));
    value.hash(&mut input);
    input.0.finalize().into()
}

#[derive(Clone)]
pub(super) struct ToolSource {
    pub(super) model_intent_seq: u64,
    effect_id: EffectId,
    selection: Option<Arc<ModelSelection>>,
    tools: Option<Arc<[StepToolName]>>,
    pub(super) fact_anchor: u64,
    pub(super) reviewed_claim: Option<u64>,
    calls: Arc<[Call]>,
    pending: [u64; CALL_WORDS],
}

// The admitted stream has at most one Tool call per content block.
const CALL_WORDS: usize = rsi_ai_protocol::MAX_CONTENT_BLOCKS.div_ceil(64);

struct Call {
    id: Box<str>,
    name: Box<str>,
    arguments: SourceArguments,
}

enum SourceArguments {
    Live(ToolArgumentProof),
    // Malformed model JSON can be superseded but cannot authorize any call.
    Recorded(Option<[u8; 32]>),
}

impl SourceArguments {
    fn matches(&self, arguments: &ToolArguments) -> bool {
        rsi_counters::observe!(Verification);
        match self {
            Self::Live(proof) => proof.matches(arguments),
            Self::Recorded(expected) => {
                expected.is_some_and(|value| value == argument_proof(arguments))
            }
        }
    }
}

fn invalid(message: &str) -> TurnError {
    TurnError::Invalid(format!("Tool model origin: {message}"))
}

impl ToolSource {
    pub(super) fn new(
        model_intent_seq: u64,
        effect_id: EffectId,
        snapshot: &rsi_ai_protocol::PreparedCallSnapshot,
        tools: Option<Arc<[StepToolName]>>,
    ) -> TurnResult<Self> {
        let selection = snapshot
            .language_settings
            .as_ref()
            .map(|settings| {
                ModelRef::new(snapshot.deployment_id.clone(), snapshot.model.clone())
                    .map(|model| ModelSelection {
                        model,
                        reasoning_effort: settings.effective_reasoning_effort.clone(),
                    })
                    .map_err(|error| invalid(&error.to_string()))
            })
            .transpose()?;
        Ok(Self {
            model_intent_seq,
            effect_id,
            selection: selection.map(Arc::new),
            tools,
            fact_anchor: 0,
            reviewed_claim: None,
            calls: Arc::default(),
            pending: [0; CALL_WORDS],
        })
    }

    pub(super) const fn tools(&self) -> Option<&Arc<[StepToolName]>> {
        self.tools.as_ref()
    }

    /// Only the matching, validated `ToolCalls` settlement can reach this transition.
    pub(super) fn settle(&mut self, attempt: &ModelAttemptLog, seq: u64) -> TurnResult<()> {
        let requested = attempt
            .tool_calls()
            .map_err(|error| invalid(&error.to_string()))?;
        let mut calls = Vec::with_capacity(requested.len());
        let mut pending = [0; CALL_WORDS];
        for (index, call) in requested.enumerate() {
            let arguments = if let Some(proof) = call.live_proof() {
                SourceArguments::Live(proof)
            } else {
                SourceArguments::Recorded(match call.kind() {
                    ToolCallKind::Function => {
                        rsi_tools_protocol::parse_tool_arguments(&call.arguments())
                            .ok()
                            .as_ref()
                            .map(argument_proof)
                    }
                    ToolCallKind::Freeform => Some(proof(Arguments::Text(&call.arguments()))),
                })
            };
            calls.push(Call {
                id: call.id().into(),
                name: call.name().into(),
                arguments,
            });
            pending[index / 64] |= 1 << (index % 64);
        }
        calls.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        if calls.windows(2).any(|pair| pair[0].id == pair[1].id) {
            return Err(invalid("duplicate call ID"));
        }
        self.calls = calls.into();
        self.pending = pending;
        self.fact_anchor = seq;
        Ok(())
    }

    pub(super) fn pending_count(&self) -> u32 {
        rsi_counters::observe!(
            Counting,
            self.pending.iter().map(|word| word.count_ones()).sum()
        )
    }

    pub(super) fn completed_from(&self, source: &EffectId) -> bool {
        self.fact_anchor != 0 && &self.effect_id == source
    }

    pub(super) fn pending_source(&self) -> Option<&EffectId> {
        (self.fact_anchor != 0 && !self.calls.is_empty()).then_some(&self.effect_id)
    }

    pub(super) fn supersede(&mut self, source: &EffectId) -> TurnResult<()> {
        if self.pending_source() != Some(source) {
            return Err(invalid("supersession has no outstanding completed source"));
        }
        self.pending.fill(0);
        self.calls = Arc::default();
        Ok(())
    }

    pub(super) fn reject(
        &mut self,
        source: &EffectId,
        id: &str,
        name: &str,
        arguments: &ToolArguments,
    ) -> TurnResult<()> {
        self.consume_call(source, id, name, arguments)
    }

    pub(super) fn consume(
        &mut self,
        source: &EffectId,
        id: &str,
        name: &str,
        arguments: &ToolArguments,
    ) -> TurnResult<Arc<ModelSelection>> {
        let selection = self
            .selection
            .clone()
            .ok_or_else(|| invalid("source has no prepared language settings"))?;
        self.consume_call(source, id, name, arguments)?;
        Ok(selection)
    }

    fn consume_call(
        &mut self,
        source: &EffectId,
        id: &str,
        name: &str,
        arguments: &ToolArguments,
    ) -> TurnResult<()> {
        if !self.completed_from(source) {
            return Err(invalid("source is not the completed Conversation"));
        }
        let absent = || invalid("call is absent or already consumed");
        let index = self
            .calls
            .binary_search_by(|call| call.id.as_ref().cmp(id))
            .map_err(|_| absent())?;
        let word = &mut self.pending[index / 64];
        let bit = 1 << (index % 64);
        if *word & bit == 0 {
            return Err(absent());
        }
        let call = &self.calls[index];
        if call.name.as_ref() != name || !call.arguments.matches(arguments) {
            return Err(invalid("call name or arguments disagree"));
        }
        *word &= !bit;
        if self.pending == [0; CALL_WORDS] {
            self.calls = Arc::default();
        }
        Ok(())
    }
}

pub(super) fn validate_caller(turn: &TurnControl, caller: &AgentCallerAuthority) -> TurnResult<()> {
    if let Some(invocation) = caller.tool_invocation() {
        started_tool(turn, invocation)?;
    }
    Ok(())
}

pub(super) fn started_tool<'a>(
    turn: &'a TurnControl,
    (id, seq): (&EffectId, u64),
) -> TurnResult<&'a ActiveEffect> {
    match turn.effects.get(id) {
        Some(
            effect @ ActiveEffect::Tool {
                started: true,
                intent_seq,
                ..
            },
        ) if *intent_seq == seq => Ok(effect),
        _ => Err(TurnError::StaleClaim),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    use rsi_ai_protocol::{ContentDelta, ContentStart, FinishReason, LanguageEvent};

    fn args(value: serde_json::Value) -> ToolArguments {
        value.try_into().unwrap()
    }

    fn prepared_source() -> ToolSource {
        let high = rsi_ai_protocol::ReasoningEffortId::new("high").unwrap();
        let profile = rsi_ai_protocol::LanguageProfile::new(
            100_000,
            1_000,
            10_000,
            rsi_ai_protocol::ToolDialect::Responses,
            true,
            rsi_ai_protocol::ImageToolResultCapability::No,
            vec![],
        )
        .unwrap()
        .with_reasoning_efforts(
            rsi_ai_protocol::ReasoningEffortProfile::new(vec![high.clone()], Some(high)).unwrap(),
        );
        let snapshot = rsi_ai_protocol::PreparedCallSnapshot {
            call_id: "request".into(),
            deployment_id: "actual".into(),
            model: "source-model".into(),
            provider_family: "fixture".into(),
            capability: rsi_ai_protocol::AiCapability::Language,
            protocol: "fixture".into(),
            transport: "memory".into(),
            endpoint_fingerprint: "fixture".into(),
            config_generation: 1,
            credential_source: None,
            retry_policy: rsi_ai_protocol::RetryPolicy::default(),
            language_settings: Some(
                rsi_ai_protocol::PreparedLanguageSettings::new(profile, None).unwrap(),
            ),
        };
        ToolSource::new(1, EffectId::new("source-model").unwrap(), &snapshot, None).unwrap()
    }

    fn tool(index: u32, id: &str, name: &str, kind: ToolCallKind) -> LanguageEvent {
        LanguageEvent::ContentStarted {
            index,
            content: ContentStart::ToolCall {
                id: id.to_string(),
                name: name.to_string(),
                kind,
            },
        }
    }

    fn delta(index: u32, text: &str) -> LanguageEvent {
        LanguageEvent::ContentDelta {
            index,
            delta: ContentDelta::ToolArguments(text.to_string()),
        }
    }

    fn settle(events: impl IntoIterator<Item = LanguageEvent>) -> TurnResult<ToolSource> {
        let end = LanguageEvent::Finished {
            reason: FinishReason::ToolCalls,
            replay: None,
        };
        let attempt = ModelAttemptLog::from_events(
            events.into_iter().chain([end]).map(|event| (1, event)),
            true,
        )
        .unwrap();
        let mut source = prepared_source();
        source.settle(&attempt, 2)?;
        Ok(source)
    }

    pub(crate) fn source(calls: &[(&str, &str)]) -> ToolSource {
        settle(calls.iter().enumerate().flat_map(|(index, (id, name))| {
            let index = u32::try_from(index).unwrap();
            [
                tool(index, id, name, ToolCallKind::Function),
                delta(index, "{}"),
                LanguageEvent::ContentFinished { index },
            ]
        }))
        .unwrap()
    }

    pub(crate) fn selected_source(calls: &[(&str, &str)], names: &[&str]) -> ToolSource {
        let mut selected = source(calls);
        selected.tools = Some(
            names
                .iter()
                .map(|name| StepToolName::new(*name).unwrap())
                .collect(),
        );
        selected
    }

    #[test]
    fn staging_all_calls_shares_the_model_and_spends_only_local_slots() {
        let ids: Vec<_> = (0..rsi_ai_protocol::MAX_CONTENT_BLOCKS)
            .rev()
            .map(|i| format!("call-{i}"))
            .collect();
        let calls: Vec<_> = ids.iter().map(|id| (id.as_str(), "read")).collect();
        let live = Arc::new(source(&calls));
        let effect = &live.effect_id;
        let args = args(serde_json::json!({}));
        let mut staged = live.clone();
        for (i, id) in ids.iter().enumerate() {
            let selected = Arc::make_mut(&mut staged)
                .consume(effect, id, "read", &args)
                .unwrap();
            assert!(Arc::ptr_eq(&selected, live.selection.as_ref().unwrap()));
            assert!(
                Arc::make_mut(&mut staged)
                    .reject(effect, id, "read", &args)
                    .is_err()
            );
            assert_eq!(staged.pending_count() as usize, ids.len() - i - 1);
        }
        assert!(staged.pending_source().is_none());
        assert!(staged.calls.is_empty());
        assert_eq!(live.pending_count() as usize, ids.len());
        let mut retry = live;
        let effect = retry.effect_id.clone();
        Arc::make_mut(&mut retry)
            .reject(&effect, &ids[0], "read", &args)
            .unwrap();
        Arc::make_mut(&mut retry).supersede(&effect).unwrap();
        assert!(retry.calls.is_empty());
    }

    #[test]
    fn source_checks_exact_completed_request_and_consumes_each_call_once() {
        let original = source(&[("call-first", "tool_first"), ("call-second", "tool_second")]);
        let effect = EffectId::new("source-model").unwrap();
        let args = args(serde_json::json!({}));
        for (source_id, id, name, arguments) in [
            (
                EffectId::new("other").unwrap(),
                "call-first",
                "tool_first",
                args.clone(),
            ),
            (effect.clone(), "unknown", "tool_first", args.clone()),
            (effect.clone(), "call-first", "wrong", args.clone()),
            (
                effect.clone(),
                "call-first",
                "tool_first",
                serde_json::json!({"extra":1}).try_into().unwrap(),
            ),
        ] {
            assert!(
                original
                    .clone()
                    .consume(&source_id, id, name, &arguments)
                    .is_err()
            );
        }
        let mut incomplete = original.clone();
        incomplete.fact_anchor = 0;
        assert!(
            incomplete
                .consume(&effect, "call-first", "tool_first", &args)
                .is_err()
        );
        let mut ready = original;
        let first = ready
            .consume(&effect, "call-first", "tool_first", &args)
            .unwrap();
        assert_eq!(first.model.deployment(), "actual");
        assert_eq!(first.reasoning_effort.as_ref().unwrap().as_str(), "high");
        assert!(
            ready
                .consume(&effect, "call-first", "tool_first", &args)
                .is_err()
        );
        ready
            .consume(&effect, "call-second", "tool_second", &args)
            .unwrap();
    }

    #[test]
    fn supersession_requires_an_exact_completed_source_and_only_consumes_remaining_calls() {
        let effect = EffectId::new("source-model").unwrap();
        let original = source(&[("first", "read"), ("second", "read")]);
        let mut incomplete = original.clone();
        incomplete.fact_anchor = 0;
        assert!(incomplete.supersede(&effect).is_err());
        assert!(
            original
                .clone()
                .supersede(&EffectId::new("wrong").unwrap())
                .is_err()
        );
        let mut rejected = original.clone();
        rejected
            .reject(
                &EffectId::new("source-model").unwrap(),
                "first",
                "read",
                &args(serde_json::json!({})),
            )
            .unwrap();
        rejected
            .reject(
                &EffectId::new("source-model").unwrap(),
                "second",
                "read",
                &args(serde_json::json!({})),
            )
            .unwrap();
        assert!(rejected.pending_source().is_none());
        assert!(rejected.supersede(&effect).is_err());
        let mut remaining = settle([
            tool(0, "first", "read", ToolCallKind::Function),
            delta(0, "{}"),
            LanguageEvent::ContentFinished { index: 0 },
            tool(1, "second", "read", ToolCallKind::Function),
            delta(1, "{"),
            LanguageEvent::ContentFinished { index: 1 },
        ])
        .unwrap();
        remaining
            .consume(&effect, "first", "read", &args(serde_json::json!({})))
            .unwrap();
        // Invalid model arguments can be superseded without preparing a Tool.
        assert!(
            remaining
                .reject(
                    &EffectId::new("source-model").unwrap(),
                    "second",
                    "read",
                    &args(serde_json::json!({}))
                )
                .is_err(),
            "invalid JSON cannot establish a different typed rejection identity"
        );
        assert_eq!(remaining.pending_source(), Some(&effect));
        remaining.supersede(&effect).unwrap();
        assert!(remaining.pending_source().is_none());
        assert!(remaining.supersede(&effect).is_err());
        assert!(
            remaining
                .consume(&effect, "second", "read", &args(serde_json::json!({})))
                .is_err()
        );
    }

    #[test]
    fn rejecting_a_proven_call_does_not_require_execution_settings() {
        let mut source = source(&[("call", "read")]);
        source.selection = None;
        assert!(
            source
                .consume(
                    &EffectId::new("source-model").unwrap(),
                    "call",
                    "read",
                    &args(serde_json::json!({}))
                )
                .is_err()
        );
        source
            .reject(
                &EffectId::new("source-model").unwrap(),
                "call",
                "read",
                &args(serde_json::json!({})),
            )
            .unwrap();
        assert!(source.pending_source().is_none());
        assert!(
            source
                .reject(
                    &EffectId::new("source-model").unwrap(),
                    "call",
                    "read",
                    &args(serde_json::json!({}))
                )
                .is_err()
        );
    }

    fn execution_attempt() -> ModelAttemptLog {
        let mut builder = rsi_agent_session_protocol::ModelAttemptBuilder::new();
        for event in [
            tool(0, "z", "read", ToolCallKind::Function),
            tool(1, "a", "read", ToolCallKind::Function),
            delta(0, "{"),
            delta(1, "{}"),
            delta(0, "}"),
            LanguageEvent::ContentFinished { index: 0 },
            LanguageEvent::ContentFinished { index: 1 },
            tool(2, "patch", "edit", ToolCallKind::Freeform),
            delta(2, "水\n"),
            LanguageEvent::ContentFinished { index: 2 },
            tool(3, "bad", "read", ToolCallKind::Function),
            delta(3, r#"{"a":0,"a":1}"#),
            LanguageEvent::ContentFinished { index: 3 },
            LanguageEvent::Finished {
                reason: FinishReason::ToolCalls,
                replay: None,
            },
        ] {
            builder.push(1, event).unwrap();
        }
        builder.finish_for_execution(true, None).unwrap()
    }

    #[test]
    fn live_calls_require_the_exact_response_and_slot_even_for_equal_inputs() {
        let log = execution_attempt();
        let mut src = prepared_source();
        let effect = src.effect_id.clone();
        src.settle(&log.clone(), 2).unwrap();
        let mut calls = log
            .tool_calls()
            .unwrap()
            .map(|c| c.into_invocation("effect"));
        let first = calls.next().unwrap().unwrap().into_call();
        let second = calls.next().unwrap().unwrap().into_call();
        let patch = calls.next().unwrap().unwrap().into_call();
        assert!(calls.next().unwrap().is_err());
        assert_eq!(*patch.arguments, "水\n");
        let other = execution_attempt()
            .tool_calls()
            .unwrap()
            .next()
            .unwrap()
            .into_invocation("effect")
            .unwrap()
            .into_call();
        for same_value in [
            &other.arguments,
            &second.arguments,
            &args(serde_json::json!({})),
        ] {
            assert_eq!(*same_value, first.arguments);
            assert!(src.consume(&effect, "z", "read", same_value).is_err());
        }
        assert!(src.reject(&effect, "z", "edit", &first.arguments).is_err());
        assert_eq!(src.pending_count(), 4);
        src.consume(&effect, "z", "read", &first.clone().arguments)
            .unwrap();
        assert!(src.reject(&effect, "z", "read", &first.arguments).is_err());
        src.reject(&effect, "a", "read", &second.arguments).unwrap();
        src.consume(&effect, "patch", "edit", &patch.arguments)
            .unwrap();
        assert!(
            src.consume(&effect, "bad", "read", &args(serde_json::json!({"a":1})))
                .is_err()
        );
        assert_eq!(src.pending_count(), 1);
        src.supersede(&effect).unwrap();
        assert_eq!(src.pending_count(), 0);
    }

    #[test]
    fn restored_response_matches_independently_decoded_arguments_by_contents() {
        let live = execution_attempt();
        let encoded = serde_json::to_vec(&live).unwrap();
        let log: ModelAttemptLog = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(live, log);
        assert!(log.tool_calls().unwrap().all(|c| c.live_proof().is_none()));
        let mut src = prepared_source();
        src.settle(&log, 2).unwrap();
        let effect = src.effect_id.clone();
        let empty = args(serde_json::json!({}));
        assert!(
            src.reject(&effect, "a", "read", &args(serde_json::json!({"q":1})))
                .is_err()
        );
        src.consume(&effect, "z", "read", &empty).unwrap();
        src.reject(&effect, "a", "read", &empty).unwrap();
        assert!(
            src.consume(&effect, "patch", "edit", &args(serde_json::json!("水")))
                .is_err()
        );
        src.consume(&effect, "patch", "edit", &args(serde_json::json!("水\n")))
            .unwrap();
        assert!(
            src.reject(&effect, "bad", "read", &args(serde_json::json!({"a":1})))
                .is_err()
        );
        src.supersede(&effect).unwrap();
    }

    #[test]
    fn interleaved_packed_calls_share_no_mutable_state_between_consumers() {
        let big = "字".repeat(50_000);
        let source = settle([
            tool(0, "first", "read", ToolCallKind::Function),
            LanguageEvent::ContentStarted {
                index: 1,
                content: ContentStart::Text,
            },
            tool(2, "second", "plan", ToolCallKind::Freeform),
            delta(0, r#"{"v":"#),
            delta(2, &big),
            LanguageEvent::ContentDelta {
                index: 1,
                delta: ContentDelta::Text("ignored".into()),
            },
            delta(2, "end"),
            LanguageEvent::ContentFinished { index: 2 },
            delta(0, "1}"),
            LanguageEvent::ContentFinished { index: 0 },
            LanguageEvent::ContentFinished { index: 1 },
        ])
        .unwrap();
        let effect = source.effect_id.clone();
        let mut left = source.clone();
        let mut right = source.clone();
        left.consume(&effect, "first", "read", &args(serde_json::json!({"v":1})))
            .unwrap();
        right
            .reject(
                &effect,
                "second",
                "plan",
                &args(serde_json::Value::String(big + "end")),
            )
            .unwrap();
        assert!(Arc::ptr_eq(&source.calls, &left.calls));
        assert!(Arc::ptr_eq(&source.calls, &right.calls));
        assert_eq!(source.pending_count(), 2);
        assert_eq!(left.pending_count(), 1);
        assert_eq!(right.pending_count(), 1);
        assert!(
            left.reject(&effect, "first", "read", &args(serde_json::json!({"v":1})))
                .is_err()
        );
        right
            .clone()
            .consume(&effect, "first", "read", &args(serde_json::json!({"v":1})))
            .unwrap();
        right.supersede(&effect).unwrap();
        assert!(right.calls.is_empty());
    }

    #[test]
    fn duplicate_call_ids_and_an_oversized_closed_call_are_refused() {
        assert!(
            settle([
                tool(0, "same", "one", ToolCallKind::Function),
                LanguageEvent::ContentFinished { index: 0 },
                tool(1, "same", "two", ToolCallKind::Function),
                LanguageEvent::ContentFinished { index: 1 },
            ])
            .is_err()
        );
        let full = "a".repeat(rsi_tools_protocol::MAXIMUM_TOOL_JSON_BYTES);
        assert!(
            settle([
                tool(0, "call", "one", ToolCallKind::Freeform),
                delta(0, &full),
                delta(0, "a"),
                LanguageEvent::ContentFinished { index: 0 },
            ])
            .is_err()
        );
    }

    #[test]
    fn an_unparseable_call_can_only_be_superseded() {
        let mut source = settle([
            tool(0, "call", "read", ToolCallKind::Function),
            delta(0, r#"{"a":0,"a":1}"#),
            LanguageEvent::ContentFinished { index: 0 },
        ])
        .unwrap();
        let effect = source.effect_id.clone();
        assert!(
            source
                .reject(&effect, "call", "read", &args(serde_json::json!({"a":1})))
                .is_err()
        );
        source.supersede(&effect).unwrap();
    }

    #[test]
    fn freeform_proof_matches_only_the_exact_text() {
        let mut batch = settle([
            tool(0, "call", "patch", ToolCallKind::Freeform),
            delta(0, "{}"),
            LanguageEvent::ContentFinished { index: 0 },
        ])
        .unwrap();
        let effect = EffectId::new("source-model").unwrap();
        for value in [serde_json::json!({}), serde_json::json!("[]")] {
            assert!(
                batch
                    .consume(&effect, "call", "patch", &args(value))
                    .is_err()
            );
        }
        batch
            .consume(&effect, "call", "patch", &args(serde_json::json!("{}")))
            .unwrap();
    }

    #[test]
    fn argument_fingerprint_ignores_nested_object_order_but_preserves_array_order() {
        let a: serde_json::Value =
            serde_json::from_str(r#"{"z":1,"a":{"y":2,"x":[3,4]}}"#).unwrap();
        let b: serde_json::Value =
            serde_json::from_str(r#"{"a":{"x":[3,4],"y":2},"z":1}"#).unwrap();
        assert_eq!(argument_proof(&a), argument_proof(&b));
        let changed: serde_json::Value =
            serde_json::from_str(r#"{"a":{"x":[4,3],"y":2},"z":1}"#).unwrap();
        assert_ne!(argument_proof(&a), argument_proof(&changed));
    }
}
