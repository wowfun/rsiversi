use super::*;
use rsi_agent_session_protocol::{
    EffectId, EvidenceUnavailable, ModelAttemptLog, ModelEventPurpose, ModelPurpose,
    RequestEvidence, StepId, ToolOrigin,
};
use rsi_agent_store_protocol::AppendBatch;
use rsi_ai_protocol::{
    AiCapability, ContentDelta, ContentStart, FinishReason, LanguageEvent, PreparedCallSnapshot,
    RetryPolicy, ToolCallKind,
};
use rsi_media_protocol::{MediaId, MediaRef};
use rsi_tools_protocol::{ToolContent, ToolProgramRole, ToolResult, ToolResultIdentity};
use serde_json::json;
use std::sync::Arc;

fn attempt(tool: bool) -> ModelAttemptLog {
    let mut events = vec![
        LanguageEvent::ContentStarted {
            index: 0,
            content: ContentStart::Reasoning,
        },
        LanguageEvent::ContentDelta {
            index: 0,
            delta: ContentDelta::Reasoning("fixture reasoning".into()),
        },
        LanguageEvent::ContentFinished { index: 0 },
        LanguageEvent::ContentStarted {
            index: 1,
            content: ContentStart::Text,
        },
        // Crosses an encoded compact-attempt chunk boundary, including Unicode.
        LanguageEvent::ContentDelta {
            index: 1,
            delta: ContentDelta::Text("界".repeat(50_000)),
        },
        LanguageEvent::ContentFinished { index: 1 },
    ];
    if tool {
        events.extend([
            LanguageEvent::ContentStarted {
                index: 2,
                content: ContentStart::ToolCall {
                    id: "call-1".into(),
                    name: "fixture".into(),
                    kind: ToolCallKind::Function,
                },
            },
            LanguageEvent::ContentDelta {
                index: 2,
                delta: ContentDelta::ToolArguments("{\"text\":\"中\"}".into()),
            },
            LanguageEvent::ContentFinished { index: 2 },
        ]);
    }
    events.push(LanguageEvent::Finished {
        reason: if tool {
            FinishReason::ToolCalls
        } else {
            FinishReason::Stop
        },
        replay: None,
    });
    ModelAttemptLog::from_events(
        events
            .into_iter()
            .enumerate()
            .map(|(i, event)| (i as u64 * 16_384, event)),
        true,
    )
    .unwrap()
}

fn intent(turn: &TurnId, effect: &EffectId) -> SessionFactBody {
    SessionFactBody::ModelIntent {
        turn_id: turn.clone(),
        effect_id: effect.clone(),
        snapshot: PreparedCallSnapshot {
            call_id: effect.as_str().into(),
            deployment_id: "fixture".into(),
            provider_family: "fixture".into(),
            capability: AiCapability::Language,
            model: "fixture".into(),
            protocol: "fixture".into(),
            transport: "memory".into(),
            endpoint_fingerprint: "fixture".into(),
            config_generation: 1,
            credential_source: None,
            retry_policy: RetryPolicy::default(),
            language_settings: None,
        },
        purpose: ModelPurpose::Conversation,
        price_quote: None,
        evidence: RequestEvidence::Unavailable {
            reason: EvidenceUnavailable::NotCaptured,
        },
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "One real-writer timeline keeps conversation, Tool and fork evidence together."
)]
pub(super) async fn capture(store: &SqliteStore, root: &Path) {
    let header = header("model-tools");
    let turn = TurnId::new("turn-1").unwrap();
    let first = EffectId::new("model-1").unwrap();
    let second = EffectId::new("model-2").unwrap();
    let tool = EffectId::new("tool-1").unwrap();
    let arguments = json!({"text": "中"});
    let identity = ToolResultIdentity::new(
        "fixture",
        "invocation-1",
        "call-1",
        hex::encode(Sha256::digest(serde_json::to_vec(&arguments).unwrap())),
    )
    .unwrap();
    // Generated RGBA 1x1 PNG. This covers MediaRef encoding and identity, not
    // the separate Media import/normalization writer or its publication policy.
    let png = hex::decode("89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63304898f01f0004040220e4f2a5820000000049454e44ae426082").unwrap();
    std::fs::write(root.join("media-fixture.png"), &png).unwrap();
    let media =
        MediaRef::new(MediaId::of_bytes(&png), "image/png", png.len() as u64, 1, 1).unwrap();
    let mut result = ToolResult::new(
        json!({"opaque": [null, true, 1.25, "中", {"z": 1, "a": 2}]}),
        vec![
            ToolContent::Text {
                text: "tool output\n\"\\ 🦀".into(),
            },
            ToolContent::Image { media },
        ],
        false,
    )
    .unwrap();
    // Cache existence is deliberately independent of durable reference encoding.
    result
        .push_spill(
            serde_json::from_value(json!({
                "locator": format!("{}-{}", "7".repeat(64), "8".repeat(32)),
                "bytes": 100_000,
            }))
            .unwrap(),
        )
        .unwrap();
    let mut bodies = vec![
        facts()[0].body().clone(),
        SessionFactBody::StepStarted {
            turn_id: turn.clone(),
            step_id: StepId::new("step-1").unwrap(),
        },
        intent(&turn, &first),
        SessionFactBody::ModelStarted {
            turn_id: turn.clone(),
            effect_id: first.clone(),
        },
        SessionFactBody::ModelAttemptSettled {
            turn_id: turn.clone(),
            effect_id: first.clone(),
            attempt: attempt(true),
            purpose: ModelEventPurpose::Conversation,
        },
        SessionFactBody::ToolIntent {
            turn_id: turn.clone(),
            effect_id: tool.clone(),
            origin: ToolOrigin::Model { effect_id: first },
            program_role: ToolProgramRole::Unavailable,
            identity: identity.clone(),
            name: "fixture".into(),
            arguments: arguments.try_into().unwrap(),
            approval: None,
            parallel_safe: false,
        },
        SessionFactBody::ToolStarted {
            turn_id: turn.clone(),
            effect_id: tool.clone(),
            identity: identity.clone(),
        },
        SessionFactBody::ToolResult {
            turn_id: turn.clone(),
            effect_id: tool,
            identity,
            result: result.into(),
            conclusion: None,
        },
        intent(&turn, &second),
        SessionFactBody::ModelStarted {
            turn_id: turn.clone(),
            effect_id: second.clone(),
        },
        SessionFactBody::ModelAttemptSettled {
            turn_id: turn.clone(),
            effect_id: second,
            attempt: attempt(false),
            purpose: ModelEventPurpose::Conversation,
        },
    ];
    bodies.push(SessionFactBody::TurnTerminal {
        turn_id: turn,
        outcome: TurnOutcome::Completed,
        result: None,
    });
    let id = header.session_id().clone();
    let facts = bodies
        .into_iter()
        .enumerate()
        .map(|(i, body)| Arc::new(SessionFact::new(i as u64 + 1, i as u64 + 1, body).unwrap()))
        .collect();
    rsi_agent_testkit::append_history_fixture(
        store,
        AppendBatch {
            session_id: header.session_id().clone(),
            expected_seq: 0,
            header: Some(header),
            facts,
        },
    )
    .await
    .unwrap();
    feedback_change(store, &id, 11, None, Some("positive"))
        .await
        .unwrap();
}

pub(super) async fn feedback_change(
    store: &dyn rsi_agent_store_protocol::SessionStore,
    id: &SessionId,
    target: u64,
    predecessor: Option<u64>,
    rating: Option<&str>,
) -> rsi_agent_store_protocol::Result<u64> {
    use rsi_agent_session_protocol::AgentControlRecordBody;
    use rsi_agent_store_protocol::{AtomicAgentCommit, AtomicSessionAppend};
    let cut = store.read_watermarks(id).await?;
    let seq = cut.durable_control_seq + 1;
    let change = serde_json::from_value(json!({
        "message_seq":target, "if_version":predecessor,
        "value":rating.map(|r|json!({"rating":r,"category":"other","note":"  多字节  "}))
    }))
    .unwrap();
    let record = AgentControlRecord::new(
        seq,
        42,
        AgentControlRecordBody::MessageFeedbackChanged { change },
    )
    .unwrap();
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: id.clone(),
                expected_fact_seq: cut.durable_fact_seq,
                expected_control_seq: cut.durable_control_seq,
                header: None,
                facts: vec![],
                controls: vec![record],
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await?;
    Ok(seq)
}

fn review_record(
    turn: &TurnId,
    seq: u64,
    head: &rsi_agent_session_protocol::auto_review::Head,
) -> AgentControlRecord {
    use rsi_agent_session_protocol::{
        AgentControlRecordBody, DomainMutationSource, DomainRevision, DomainStateCommit,
        DomainStateUpdate,
    };
    let update =
        DomainStateUpdate::new(DomainRevision::new(seq - 1), head.snapshot().unwrap()).unwrap();
    let commit = DomainStateCommit::new(
        None,
        DomainMutationSource::AutoReview {
            turn_id: turn.clone(),
        },
        vec![update],
    )
    .unwrap();
    AgentControlRecord::new(
        seq,
        seq,
        AgentControlRecordBody::DomainStateCommitted { commit },
    )
    .unwrap()
}

#[tokio::test]
async fn review_history_requires_durable_anchors_and_counts_interrupted_attempts() {
    use rsi_agent_session_protocol::auto_review::{Attempt, Head};
    use rsi_agent_store_protocol::{AtomicAgentCommit, AtomicSessionAppend};

    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = header("reviews");
    let id = header.session_id().clone();
    let accepted = facts()[0].clone();
    let turn = accepted.body().turn_id().unwrap();
    let review = |control, fact_anchor| Attempt {
        fact_anchor,
        source: EffectId::new(format!("model-{control}")).unwrap(),
        reviewer: None,
    };
    let mut head = Head::default();
    let mut seq = 1;
    let mut batch = vec![Arc::new(accepted.clone())];
    for control in 1..=2 {
        let pending = review(control, seq + 3);
        let source = &pending.source;
        for body in [
            intent(turn, source),
            SessionFactBody::ModelStarted {
                turn_id: turn.clone(),
                effect_id: source.clone(),
            },
            SessionFactBody::ModelAttemptSettled {
                turn_id: turn.clone(),
                effect_id: source.clone(),
                attempt: attempt(true),
                purpose: ModelEventPurpose::Conversation,
            },
        ] {
            seq += 1;
            batch.push(Arc::new(SessionFact::new(seq, seq, body).unwrap()));
        }
        head.begin(pending, 1).unwrap();
        store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: id.clone(),
                    header: (control == 1).then(|| header.clone()),
                    expected_fact_seq: seq - batch.len() as u64,
                    expected_control_seq: control - 1,
                    facts: std::mem::take(&mut batch),
                    controls: vec![review_record(turn, control, &head)],
                }],
                required_active_activations: Vec::new(),
                quiescent_descendants_of: None,
            })
            .await
            .unwrap();
    }
    drop(store);
    SqliteStore::verify(root.path()).unwrap();

    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let (facts, controls) = log_tamper::load_raw_records(root.path(), &db, id.as_str());
    drop(db);
    // Rebuild valid digests for an acceptance, a future response and a lost attempt.
    for (revision, anchor, watermark, records) in
        [(1, 1, 4, 1), (2, seq, seq - 1, 2), (2, seq, seq, 1)]
    {
        let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        let mut changed = controls.clone();
        let control = &mut changed[revision - 1];
        control.fact_seq = watermark;
        let mut invalid = Head::default();
        invalid.begin(review(revision as u64, anchor), 1).unwrap();
        invalid.records = records;
        control.replace_json(
            serde_json::to_string(&review_record(turn, revision as u64, &invalid)).unwrap(),
        );
        log_tamper::rewrite_raw_records(
            root.path(),
            &db,
            id.as_str(),
            true,
            facts.clone(),
            changed,
        );
        drop(db);
        let verified = SqliteStore::verify(root.path());
        let reopened = SqliteStore::open(root.path()).unwrap();
        let result = reopened.read_domain_states(&id, None, None).await.map(drop);
        for (path, observed) in [("cold read", result), ("offline verification", verified)] {
            assert!(
                matches!(&observed, Err(StoreError::Corrupt(e)) if e.contains("review")),
                "{path} with anchor {anchor}, watermark {watermark}, {records} records: {observed:?}"
            );
        }
    }
}
