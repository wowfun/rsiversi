//! Bounded source proofs; ordinary model prose never enters this state.

use super::*;
use rsi_agent_session_protocol::{ModelAttemptLog, ModelSelection};
use rsi_ai_protocol::{ModelRef, ToolCallKind};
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
    selection: Option<ModelSelection>,
    tools: Option<Arc<[String]>>,
    pub(super) fact_anchor: u64,
    pub(super) reviewed_claim: Option<u64>,
    calls: BTreeMap<Arc<str>, Call>,
}

#[derive(Clone)]
struct Call {
    name: Arc<str>,
    // Malformed model JSON can be superseded but cannot authorize any call.
    arguments: Option<[u8; 32]>,
}

fn invalid(message: &str) -> TurnError {
    TurnError::Invalid(format!("Tool model origin: {message}"))
}

impl ToolSource {
    pub(super) fn new(
        model_intent_seq: u64,
        effect_id: EffectId,
        snapshot: &rsi_ai_protocol::PreparedCallSnapshot,
        tools: Option<Arc<[String]>>,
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
            selection,
            tools,
            fact_anchor: 0,
            reviewed_claim: None,
            calls: BTreeMap::new(),
        })
    }

    pub(super) const fn tools(&self) -> Option<&Arc<[String]>> {
        self.tools.as_ref()
    }

    /// Only the matching, validated `ToolCalls` settlement can reach this transition.
    pub(super) fn settle(&mut self, attempt: &ModelAttemptLog, seq: u64) -> TurnResult<()> {
        let mut calls = BTreeMap::new();
        for call in attempt
            .tool_calls()
            .map_err(|error| invalid(&error.to_string()))?
        {
            let arguments = match call.kind {
                ToolCallKind::Function => rsi_tools_protocol::parse_tool_arguments(&call.arguments)
                    .ok()
                    .as_ref()
                    .map(argument_proof),
                ToolCallKind::Freeform => Some(proof(Arguments::Text(&call.arguments))),
            };
            let proof = Call {
                name: Arc::from(call.name),
                arguments,
            };
            if calls.insert(Arc::from(call.id), proof).is_some() {
                return Err(invalid("duplicate call ID"));
            }
        }
        self.calls = calls;
        self.fact_anchor = seq;
        Ok(())
    }

    pub(super) fn pending_count(&self) -> u32 {
        u32::try_from(self.calls.len()).expect("bounded by model content blocks")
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
        self.calls.clear();
        Ok(())
    }

    pub(super) fn reject(
        &mut self,
        source: &EffectId,
        id: &str,
        name: &str,
        arguments: &serde_json::Value,
    ) -> TurnResult<()> {
        self.consume_call(source, id, name, arguments)
    }

    pub(super) fn consume(
        &mut self,
        source: &EffectId,
        id: &str,
        name: &str,
        arguments: &serde_json::Value,
    ) -> TurnResult<ModelSelection> {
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
        arguments: &serde_json::Value,
    ) -> TurnResult<()> {
        if !self.completed_from(source) {
            return Err(invalid("source is not the completed Conversation"));
        }
        let call = self
            .calls
            .get(id)
            .ok_or_else(|| invalid("call is absent or already consumed"))?;
        if call.name.as_ref() != name
            || call
                .arguments
                .is_none_or(|expected| expected != argument_proof(arguments))
        {
            return Err(invalid("call name or arguments disagree"));
        }
        self.calls.remove(id);
        Ok(())
    }
}

pub(super) fn validate_caller(turn: &TurnControl, caller: &AgentCallerAuthority) -> TurnResult<()> {
    if let Some(effect) = caller.tool_effect_id() {
        match turn.effects.get(effect) {
            Some(ActiveEffect::Tool {
                started: true,
                source_selection,
                source_tools,
                ..
            }) if Some(source_selection.as_ref()) == caller.source_selection()
                && source_tools.as_deref() == caller.source_tools() => {}
            _ => return Err(TurnError::StaleClaim),
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    use rsi_ai_protocol::{ContentDelta, ContentStart, FinishReason, LanguageEvent};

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
        selected.tools = Some(names.iter().map(|name| (*name).to_owned()).collect());
        selected
    }

    #[test]
    fn source_checks_exact_completed_request_and_consumes_each_call_once() {
        let original = source(&[("call-first", "tool_first"), ("call-second", "tool_second")]);
        let effect = EffectId::new("source-model").unwrap();
        let args = serde_json::json!({});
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
                serde_json::json!({"extra":1}),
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
        assert_eq!(first.reasoning_effort.unwrap().as_str(), "high");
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
                &serde_json::json!({}),
            )
            .unwrap();
        rejected
            .reject(
                &EffectId::new("source-model").unwrap(),
                "second",
                "read",
                &serde_json::json!({}),
            )
            .unwrap();
        assert!(rejected.pending_source().is_none());
        assert!(rejected.supersede(&effect).is_err());
        let mut remaining = original;
        remaining
            .consume(&effect, "first", "read", &serde_json::json!({}))
            .unwrap();
        // Invalid model arguments can be superseded without preparing a Tool.
        remaining.calls.get_mut("second").unwrap().arguments = None;
        assert!(
            remaining
                .reject(
                    &EffectId::new("source-model").unwrap(),
                    "second",
                    "read",
                    &serde_json::json!({})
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
                .consume(&effect, "second", "read", &serde_json::json!({}))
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
                    &serde_json::json!({})
                )
                .is_err()
        );
        source
            .reject(
                &EffectId::new("source-model").unwrap(),
                "call",
                "read",
                &serde_json::json!({}),
            )
            .unwrap();
        assert!(source.pending_source().is_none());
        assert!(
            source
                .reject(
                    &EffectId::new("source-model").unwrap(),
                    "call",
                    "read",
                    &serde_json::json!({})
                )
                .is_err()
        );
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
        left.consume(&effect, "first", "read", &serde_json::json!({"v":1}))
            .unwrap();
        right
            .reject(
                &effect,
                "second",
                "plan",
                &serde_json::Value::String(big + "end"),
            )
            .unwrap();
        assert_eq!(source.calls.len(), 2);
        assert_eq!(left.calls.len(), 1);
        assert!(left.calls.contains_key("second"));
        assert_eq!(right.calls.len(), 1);
        assert!(right.calls.contains_key("first"));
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
                .reject(&effect, "call", "read", &serde_json::json!({"a":1}))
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
            assert!(batch.consume(&effect, "call", "patch", &value).is_err());
        }
        batch
            .consume(&effect, "call", "patch", &serde_json::json!("{}"))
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
