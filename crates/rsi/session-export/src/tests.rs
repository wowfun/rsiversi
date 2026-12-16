use super::*;
use rsi_agent_session_protocol::*;
use rsi_agent_store_protocol::AppendBatch;
use rsi_agent_testkit::{MemoryStore, append_history_fixture};
use rsi_ai_protocol::*;
use rsi_sandbox::SandboxMode;
use rsi_session_protocol::Result;

#[path = "tests/seams.rs"]
mod seams;

#[test]
fn markdown_quotes_human_text_in_order_and_preserves_attachment_and_source() {
    let row = json!({
        "role":"user","source":{"type":"human","message_id":"message-7"},
        "session_id":"source","seq":"7","input_index":1,"claim":{"fact_seq":3,"ordinal":0},
        "content":[{"type":"text","text":"first \"line\"\n\nsecond"},
            {"type":"file","file":{"name":"résumé.txt"}},{"type":"text","text":"last part"}]
    });
    let markdown = projection::Markdown::default().record(row).unwrap();
    let (quoted, following) = markdown.split_once("résumé.txt").unwrap();
    assert!(quoted.contains("> first \"line\"\n>\n> second\n"));
    assert!(following.contains("> last part\n"));
    assert!(following.contains("message-7") && following.contains("\"input_index\": 1"));
    assert!(following.contains("\"fact_seq\": 3") && following.contains("\"ordinal\": 0"));
    assert_eq!(markdown.matches("first").count(), 1);
    let empty = projection::Markdown::default()
        .record(json!({"role":"user","text":"","seq":"2","input_index":0}))
        .unwrap();
    assert!(empty.contains("\n>\n\n") && empty.contains("\"input_index\": 0"));
}

#[test]
fn pretty_writes_once() {
    struct Count(std::cell::Cell<usize>);
    impl serde::Serialize for Count {
        fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
            self.0.set(self.0.get() + 1);
            s.serialize_str("two`` and four```` plus 🧭")
        }
    }
    let sample = Count(std::cell::Cell::new(0));
    let pretty = r#""two`` and four```` plus 🧭""#;
    for (json, expected) in [
        (true, pretty.to_owned()),
        (false, format!("`````json\n{pretty}\n`````\n\n")),
    ] {
        let budget = rsi_agent_context::ContextBudget::new(expected.len()).unwrap();
        let mut credit = budget.reserve(0).unwrap();
        assert_eq!(
            render_json(&sample, json, Some(&mut credit)).unwrap(),
            expected
        );
        assert_eq!(budget.used(), expected.len());
    }
    assert_eq!(sample.0.get(), 2);
}

#[test]
fn diagnostic_render_retains_only_the_output_and_never_yields_a_partial_body() {
    let value = json!({"text":"`".repeat(64 * 1024)});
    let pretty = serde_json::to_string_pretty(&value).unwrap();
    let fence = "`".repeat(64 * 1024 + 1);
    let markdown = format!("{fence}json\n{pretty}\n{fence}\n\n");
    let workspace = 4096;
    for (json, expected) in [(true, pretty), (false, markdown)] {
        for short in [0, 1] {
            let budget =
                rsi_agent_context::ContextBudget::new(workspace + expected.len() - short).unwrap();
            let diagnostic = diagnostic::Diagnostic {
                value: value.clone(),
                credit: Some(budget.reserve(workspace).unwrap()),
            };
            let (text, held) = diagnostic.render(json).unwrap();
            if short == 0 {
                assert_eq!(text, expected);
                assert_eq!(budget.used(), text.capacity());
            } else {
                assert_eq!(
                    text,
                    render_value(
                        &json!({"availability":"unavailable","reason":"context_capacity"}),
                        json
                    )
                    .unwrap()
                );
                assert_eq!(budget.used(), 0);
            }
            drop(held);
            assert_eq!(budget.used(), 0);
        }
    }
}

pub(super) fn header() -> SessionHeader {
    SessionHeader::new_local(
        SessionId::new("export-test").unwrap(),
        1,
        "/workspace",
        AgentPresetId::new("test").unwrap(),
        FrozenAgentSettings::new(
            "default",
            "hidden instructions",
            ModelRef::new("deployment", "model").unwrap(),
            SandboxMode::ReadOnly,
            false,
        )
        .unwrap(),
    )
    .unwrap()
}
fn turn() -> TurnId {
    TurnId::new("turn").unwrap()
}
pub(super) fn accepted(text: &str) -> SessionFactBody {
    SessionFactBody::TurnAccepted {
        turn_id: turn(),
        text: text.into(),
        model: None,
        reasoning_effort: None,
        sandbox: SandboxMode::ReadOnly,
        require_approval: false,
    }
}
fn prepared(turn_id: TurnId, claims: &[u64]) -> SessionFactBody {
    SessionFactBody::StepInputsPrepared {
        turn_id,
        step_id: StepId::new("step").unwrap(),
        decision: StepInputDecision::enter(
            claims
                .iter()
                .map(|seq| PreparedInput::Claimed {
                    claim: InputClaimRef::new(*seq, 0).unwrap(),
                })
                .collect(),
        )
        .unwrap(),
    }
}
fn snapshot() -> PreparedCallSnapshot {
    PreparedCallSnapshot {
        language_settings: None,
        call_id: "call-model".into(),
        deployment_id: "deployment".into(),
        provider_family: "test".into(),
        capability: AiCapability::Language,
        model: "model".into(),
        protocol: "test".into(),
        transport: "memory".into(),
        endpoint_fingerprint: "endpoint".into(),
        config_generation: 1,
        credential_source: None,
        retry_policy: RetryPolicy::default(),
    }
}
pub(super) fn evidence() -> RequestEvidence {
    let options = LanguageRequest::new(vec![Message::user_text("fixture").unwrap()]).unwrap();
    RequestEvidence::Available {
        configuration:EvidencePart::inline(json!({"settings":options.settings(),"response_format":options.response_format(),"extensions":options.extensions(),"language_profile":rsi_ai_protocol::LanguageProfile::new(128_000,4096,16_384,rsi_ai_protocol::ToolDialect::Responses,false,rsi_ai_protocol::ImageToolResultCapability::Unknown,vec![]).unwrap()}).to_string()),
        system:EvidencePart::inline(serde_json::to_string(&vec![Message::system_text("recorded instructions").unwrap()]).unwrap()),
        tools:EvidencePart::inline(json!({"definitions":options.tools(),"choice":options.tool_choice(),"hosted":options.hosted_tools()}).to_string()),
        manifest:vec![EvidenceContentCount { kind:EvidenceContentKind::Text,count:1,bytes:4 }],
    }
}
pub(super) fn intent(effect: &str, evidence: RequestEvidence) -> SessionFactBody {
    SessionFactBody::ModelIntent {
        turn_id: turn(),
        effect_id: EffectId::new(effect).unwrap(),
        snapshot: snapshot(),
        purpose: ModelPurpose::Conversation,
        price_quote: None,
        evidence,
    }
}
fn settlement(effect: &str, events: impl IntoIterator<Item = LanguageEvent>) -> SessionFactBody {
    SessionFactBody::ModelAttemptSettled {
        turn_id: turn(),
        effect_id: EffectId::new(effect).unwrap(),
        purpose: ModelEventPurpose::Conversation,
        attempt: ModelAttemptLog::from_events(events.into_iter().map(|event| (0, event)), true)
            .unwrap(),
    }
}
fn answer(effect: &str, text: &str) -> SessionFactBody {
    settlement(
        effect,
        [
            LanguageEvent::ContentStarted {
                index: 0,
                content: ContentStart::Text,
            },
            LanguageEvent::ContentDelta {
                index: 0,
                delta: ContentDelta::Text(text.into()),
            },
            LanguageEvent::ContentFinished { index: 0 },
            LanguageEvent::Finished {
                reason: FinishReason::Stop,
                replay: None,
            },
        ],
    )
}
pub(super) async fn append(
    store: &MemoryStore,
    header: &SessionHeader,
    after: u64,
    bodies: Vec<SessionFactBody>,
) -> u64 {
    let end = after + bodies.len() as u64;
    append_history_fixture(
        store,
        AppendBatch {
            session_id: header.session_id().clone(),
            expected_seq: after,
            header: if after == 0 && store.header(header.session_id()).await.is_err() {
                Some(header.clone())
            } else {
                None
            },
            facts: bodies
                .into_iter()
                .enumerate()
                .map(|(index, body)| {
                    Arc::new(SessionFact::new(after + index as u64 + 1, 1, body).unwrap())
                })
                .collect(),
        },
    )
    .await
    .unwrap();
    end
}
fn options(include: &str, format: ExportFormat) -> ExportOptions {
    let mut options = ExportOptions {
        format,
        ..Default::default()
    };
    options.select(include).unwrap();
    options
}
async fn collect(store: Arc<MemoryStore>, header: SessionHeader, options: ExportOptions) -> String {
    let source = export(
        store,
        ExportSession::Published(Arc::new(header)),
        options,
        CancellationToken::new(),
        rsi_agent_context::ContextBudget::default(),
    )
    .await
    .unwrap();
    let mut bytes = Vec::new();
    write_stream(source, &mut bytes).await.unwrap();
    String::from_utf8(bytes).unwrap()
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn sections_are_exact_redacted_unicode_and_same_in_both_encodings() {
    let store = Arc::new(MemoryStore::new());
    let header = header();
    append(
        &store,
        &header,
        0,
        vec![
            accepted("你好 🦀"),
            prepared(turn(), &[1]),
            intent("one", evidence()),
            settlement(
                "one",
                [
                    LanguageEvent::ContentStarted {
                        index: 0,
                        content: ContentStart::Reasoning,
                    },
                    LanguageEvent::ContentDelta {
                        index: 0,
                        delta: ContentDelta::Reasoning("private readable thought".into()),
                    },
                    LanguageEvent::ContentFinished { index: 0 },
                    LanguageEvent::ContentStarted {
                        index: 1,
                        content: ContentStart::Text,
                    },
                    LanguageEvent::ContentDelta {
                        index: 1,
                        delta: ContentDelta::Text(("visible ").into()),
                    },
                    LanguageEvent::ContentDelta {
                        index: 1,
                        delta: ContentDelta::Text(("answer").into()),
                    },
                    LanguageEvent::ContentFinished { index: 1 },
                    LanguageEvent::Finished {
                        reason: FinishReason::Stop,
                        replay: None,
                    },
                ],
            ),
        ],
    )
    .await;
    store.take_fact_read_cursors();
    let metadata = collect(
        store.clone(),
        header.clone(),
        options("h", ExportFormat::Json),
    )
    .await;
    assert!(!metadata.contains("hidden instructions"));
    assert!(!metadata.contains("recorded instructions"));
    assert!(
        store.take_fact_read_cursors().is_empty(),
        "header-only export must not read Facts"
    );
    for format in [ExportFormat::Json, ExportFormat::Markdown] {
        let text = collect(store.clone(), header.clone(), options("m", format)).await;
        assert!(text.contains("你好 🦀"));
        if format == ExportFormat::Markdown {
            assert!(text.contains("visible answer"));
        } else {
            let value: Value = serde_json::from_str(&text).unwrap();
            let visible: String = value["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|record| record["event"]["delta"]["type"] == "text")
                .filter_map(|record| record["event"]["delta"]["value"].as_str())
                .collect();
            assert_eq!(visible, "visible answer");
        }
        assert!(
            !text.contains("private readable thought") && !text.contains("recorded instructions")
        );
        let text = collect(store.clone(), header.clone(), options("r", format)).await;
        assert!(text.contains("private readable thought"));
        if format == ExportFormat::Json {
            let value: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(value.as_object().unwrap().len(), 1);
            assert!(
                !value["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r.get("replay").is_some())
            );
        }
    }
    let all = collect(
        store.clone(),
        header.clone(),
        options("h,r,pie,lpr,last-provider-response", ExportFormat::Json),
    )
    .await;
    let value: Value = serde_json::from_str(&all).unwrap();
    assert_eq!(value.as_object().unwrap().len(), 5);
    assert_eq!(
        value["last_provider_request"]["availability"], "available",
        "{all}"
    );
    assert_eq!(
        value["last_provider_request"]["request"]["messages"][0]["content"][0]["content"]["text"],
        "recorded instructions"
    );
    assert_eq!(
        value["last_provider_response"]["effect_id"],
        value["last_provider_request"]["effect_id"]
    );
    assert_eq!(value["last_provider_response"]["raw"], false);
    let response = collect(
        store,
        header,
        options("last-provider-response", ExportFormat::Json),
    )
    .await;
    assert!(!response.contains("private readable thought"));
}

#[tokio::test]
async fn cut_is_fixed_before_lazy_consumption_and_partial_generation_does_not_replace_last_pair() {
    let store = Arc::new(MemoryStore::new());
    let header = header();
    let end = append(
        &store,
        &header,
        0,
        vec![
            accepted("original"),
            intent("completed", evidence()),
            answer("completed", "done"),
            intent("partial", evidence()),
            SessionFactBody::ModelStarted {
                turn_id: turn(),
                effect_id: EffectId::new("partial").unwrap(),
            },
        ],
    )
    .await;
    let headers = store.activity_read_counts().2;
    let (watermarks, preparations, windows) = store.history_read_counts();
    let source = export(
        store.clone(),
        ExportSession::Published(Arc::new(header.clone())),
        options("m,lpr,last-provider-response", ExportFormat::Json),
        CancellationToken::new(),
        rsi_agent_context::ContextBudget::default(),
    )
    .await
    .unwrap();
    assert_eq!(store.activity_read_counts().2, headers + 1);
    assert_eq!(
        store.history_read_counts(),
        (watermarks, preparations + 1, windows)
    );
    append(&store, &header, end, vec![answer("partial", "AFTER CUT")]).await;
    let mut bytes = Vec::new();
    write_stream(source, &mut bytes).await.unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.contains("AFTER CUT"));
    assert!(!text.contains("partial record"));
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["last_provider_request"]["effect_id"], "completed");
    assert_eq!(value["last_provider_response"]["effect_id"], "completed");
    let assistant: Vec<_> = value["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["role"] == "assistant")
        .collect();
    assert!(assistant.iter().all(|r| r["effect_id"] == "completed"));
    assert_eq!(assistant.last().unwrap()["partial"], false);
}

#[tokio::test]
async fn a_reserved_blank_has_only_a_draft_export() {
    let store = Arc::new(MemoryStore::new());
    let header = Arc::new(header());
    store.save_blank((*header).clone(), None).await.unwrap();
    let open = |session| {
        export(
            store.clone(),
            session,
            ExportOptions::default(),
            CancellationToken::new(),
            rsi_agent_context::ContextBudget::default(),
        )
    };
    let draft = open(ExportSession::Draft(header.clone())).await.unwrap();
    assert_eq!(store.activity_read_counts().2, 0);
    assert_eq!(store.history_read_counts(), (0, 0, 0));
    drop(draft);
    assert!(matches!(
        open(ExportSession::Published(header)).await,
        Err(rsi_session_protocol::SessionError::NotFound(_))
    ));
}

#[tokio::test]
async fn empty_history_and_missing_evidence_have_explicit_availability() {
    let store = Arc::new(MemoryStore::new());
    let header = header();
    store
        .commit_agent(rsi_agent_store_protocol::AtomicAgentCommit {
            sessions: vec![rsi_agent_store_protocol::AtomicSessionAppend {
                session_id: header.session_id().clone(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: Some(header.clone()),
                facts: vec![],
                controls: vec![
                    AgentControlRecord::new(
                        1,
                        1,
                        AgentControlRecordBody::MessageAccepted {
                            message: AgentMessage {
                                message_id: MessageId::new("queued").unwrap(),
                                source: AgentMessageSource::Human { attribution: None },
                                content: vec![AgentMessageContent::Text {
                                    text: "queued only".into(),
                                }],
                                options: MessageOptions::default(),
                            },
                            root_session_id: header.session_id().clone(),
                            delivery: MessageDelivery::NextTurn,
                            bound_turn_id: None,
                            target: MessageTarget::NextTurn,
                            wake_required: true,
                        },
                    )
                    .unwrap(),
                ],
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    let text = collect(
        store.clone(),
        header.clone(),
        options("m,lpr,last-provider-response", ExportFormat::Json),
    )
    .await;
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["messages"], json!([]));
    assert_eq!(
        value["last_provider_response"]["reason"],
        "no_completed_conversation"
    );
    append(
        &store,
        &header,
        0,
        vec![
            accepted("budget"),
            intent(
                "one",
                RequestEvidence::Unavailable {
                    reason: EvidenceUnavailable::Budget,
                },
            ),
            answer("one", "done"),
            intent("partial", evidence()),
        ],
    )
    .await;
    store.take_fact_read_cursors();
    let text = collect(
        store.clone(),
        header.clone(),
        options("lpr,last-provider-response", ExportFormat::Json),
    )
    .await;
    let response = collect(
        store.clone(),
        header,
        options("last-provider-response", ExportFormat::Json),
    )
    .await;
    let only: Value = serde_json::from_str(&response).unwrap();
    assert!(only.get("last_provider_request").is_none());
    assert_eq!(only["last_provider_response"]["effect_id"], "one");
    assert!(response.contains("done"));
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap()["last_provider_response"],
        only["last_provider_response"]
    );
    assert_eq!(store.take_fact_read_cursors(), Vec::<u64>::new());
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        value["last_provider_request"]["availability"],
        "unavailable"
    );
    assert_eq!(
        value["last_provider_request"]["evidence"]["reason"],
        "budget"
    );
}

#[tokio::test]
async fn complete_history_over_32_mib_is_read_lazily_in_bounded_pages() {
    let store = Arc::new(MemoryStore::new());
    let header = header();
    let text = "界🦀".repeat(32_768);
    let mut bodies = vec![accepted("large")];
    for index in 0..40 {
        let effect = format!("large-{index}");
        bodies.push(intent(&effect, evidence()));
        bodies.push(answer(&effect, &text.repeat(5)));
    }
    let end = append(&store, &header, 0, bodies).await;
    store.take_fact_read_cursors();
    let mut source = export(
        store.clone(),
        ExportSession::Published(Arc::new(header.clone())),
        options("m", ExportFormat::Json),
        CancellationToken::new(),
        rsi_agent_context::ContextBudget::default(),
    )
    .await
    .unwrap();
    let mut verifier = ExportVerifier::default();
    verifier
        .accept(&source.next().await.unwrap().unwrap(), None)
        .unwrap();
    assert!(store.take_fact_read_cursors().is_empty());
    let mut chunks = 0;
    let mut reads = Vec::new();
    while let Some(event) = source.next().await {
        let event = event.unwrap();
        verifier.accept(&event, None).unwrap();
        if matches!(event, ExportEvent::Chunk { .. }) {
            chunks += 1;
        }
        let next = store.take_fact_read_cursors();
        assert!(
            next.len() <= 1,
            "one consumer pull cannot aggregate history"
        );
        reads.extend(next);
        if chunks == 8 {
            assert_eq!(
                reads.len(),
                1,
                "producer must stop at the consumer's backpressure"
            );
        }
    }
    assert!(verifier.finish().unwrap() > 32 * 1024 * 1024);
    assert_eq!(reads, vec![0, 32, 64]);
    assert!(chunks > 500);
    append(
        &store,
        &header,
        end,
        vec![intent("next", evidence()), answer("next", "done")],
    )
    .await;
    let diagnostic: Value =
        serde_json::from_str(&collect(store, header, options("lpr", ExportFormat::Json)).await)
            .unwrap();
    assert_eq!(
        diagnostic["last_provider_request"]["availability"],
        "unavailable"
    );
    assert_eq!(
        diagnostic["last_provider_request"]["reason"],
        "semantic_reconstruction_unavailable"
    );
    assert_eq!(
        diagnostic["last_provider_request"]["evidence"]["availability"],
        "available"
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Three immutable generations prove Full and Last selection through the public export stream.
async fn inherits_frozen_ancestor_intervals_only_for_full_selections() {
    let store = Arc::new(MemoryStore::new());
    let parent = header();
    let mut spawn = accepted("not inherited");
    if let SessionFactBody::TurnAccepted { turn_id, .. } = &mut spawn {
        *turn_id = TurnId::new("spawn").unwrap();
    }
    append(
        &store,
        &parent,
        0,
        vec![
            accepted("parent inherited"),
            prepared(turn(), &[1]),
            intent("parent-call", evidence()),
            answer("parent-call", "parent response"),
            SessionFactBody::TurnTerminal {
                turn_id: turn(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
            spawn,
        ],
    )
    .await;
    let boundary = store
        .resolve_fork_boundary(
            parent.session_id(),
            &rsi_agent_session_protocol::ForkPoint::before(&TurnId::new("spawn").unwrap()),
            ForkTurnSelection::All,
        )
        .await
        .unwrap();
    let origin = ForkOrigin {
        parent: rsi_agent_session_protocol::HistoryOrigin {
            parent_session_id: parent.session_id().clone(),
            parent_header_fingerprint: parent.fingerprint().to_owned(),
            point: rsi_agent_session_protocol::ForkPoint::BeforeTurn {
                turn_id: TurnId::new("spawn").unwrap(),
            },
            resolved_after_seq: boundary.resolved_after_seq,
            resolved_terminal_seq: boundary.resolved_terminal_seq,
            resolved_terminal_control_seq: boundary.resolved_terminal_control_seq,
            requested_turns: ForkTurnSelection::All,
            effective_turns: boundary.effective_turns,
        }
        .into(),
        root_session_id: parent.session_id().clone(),
        path: AgentPath::new(vec![1]).unwrap(),
        task_name: "child".into(),
    };
    let child = parent
        .forked_child(
            SessionId::new("child").unwrap(),
            2,
            origin,
            ModelSelection::baseline(parent.settings()),
            None,
        )
        .unwrap();
    append(
        &store,
        &child,
        0,
        vec![accepted("child own"), prepared(turn(), &[1])],
    )
    .await;
    let reads = store.activity_read_counts().2;
    let text = collect(
        store.clone(),
        child.clone(),
        options("m,lpr,last-provider-response", ExportFormat::Json),
    )
    .await;
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["last_provider_request"]["availability"], "available");
    assert_eq!(value["last_provider_response"]["effect_id"], "parent-call");
    assert_eq!(
        store.activity_read_counts().2 - reads,
        2,
        "one summary for the child and one authenticated parent Header"
    );
    assert!(
        text.contains("parent inherited")
            && text.contains("child own")
            && !text.contains("not inherited")
    );
    let mut invoking = accepted("nested excluded");
    if let SessionFactBody::TurnAccepted { turn_id, .. } = &mut invoking {
        *turn_id = TurnId::new("nested-spawn").unwrap();
    }
    append(
        &store,
        &child,
        2,
        vec![
            intent("child-call", evidence()),
            answer("child-call", "child response"),
            SessionFactBody::TurnTerminal {
                turn_id: turn(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
            invoking,
        ],
    )
    .await;
    for (name, selection, inherits_ancestor) in [
        ("full", ForkTurnSelection::All, true),
        (
            "last",
            ForkTurnSelection::Last(std::num::NonZeroU64::MIN),
            false,
        ),
    ] {
        let boundary = store
            .resolve_fork_boundary(
                child.session_id(),
                &rsi_agent_session_protocol::ForkPoint::before(
                    &TurnId::new("nested-spawn").unwrap(),
                ),
                selection,
            )
            .await
            .unwrap();
        let origin = ForkOrigin {
            parent: rsi_agent_session_protocol::HistoryOrigin {
                parent_session_id: child.session_id().clone(),
                parent_header_fingerprint: child.fingerprint().to_owned(),
                point: rsi_agent_session_protocol::ForkPoint::BeforeTurn {
                    turn_id: TurnId::new("nested-spawn").unwrap(),
                },
                requested_turns: selection,
                effective_turns: boundary.effective_turns,
                resolved_after_seq: boundary.resolved_after_seq,
                resolved_terminal_seq: boundary.resolved_terminal_seq,
                resolved_terminal_control_seq: boundary.resolved_terminal_control_seq,
            }
            .into(),
            root_session_id: parent.session_id().clone(),
            path: AgentPath::new(vec![1, if inherits_ancestor { 1 } else { 2 }]).unwrap(),
            task_name: name.into(),
        };
        let grandchild = child
            .forked_child(
                SessionId::new(name).unwrap(),
                3,
                origin,
                ModelSelection::baseline(child.settings()),
                None,
            )
            .unwrap();
        append(
            &store,
            &grandchild,
            0,
            vec![accepted("grandchild own"), prepared(turn(), &[1])],
        )
        .await;
        let reads = store.activity_read_counts().2;
        let text = collect(
            store.clone(),
            grandchild,
            options("m,lpr", ExportFormat::Json),
        )
        .await;
        let value: Value = serde_json::from_str(&text).unwrap();
        let request = &value["last_provider_request"];
        assert_eq!(request["effect_id"], "child-call");
        assert_eq!(
            store.activity_read_counts().2 - reads,
            2 + usize::from(inherits_ancestor)
        );
        if inherits_ancestor {
            assert_eq!(
                request["availability"], "available",
                "{}",
                request["detail"]
            );
            let messages = request["request"]["messages"].to_string();
            assert!(messages.contains("parent inherited") && messages.contains("child own"));
            assert!(!messages.contains("grandchild own") && !messages.contains("child response"));
        } else {
            assert_eq!(request["reason"], "semantic_reconstruction_unavailable");
            assert!(request.get("request").is_none());
        }
        assert_eq!(text.contains("parent inherited"), inherits_ancestor);
        assert!(text.contains("child own") && text.contains("grandchild own"));
        assert!(!text.contains("nested excluded") && !text.contains("not inherited"));
    }
    let text = collect(store, parent, options("m", ExportFormat::Json)).await;
    assert!(!text.contains("child own"));
}

#[tokio::test]
async fn inherited_last_request_does_not_replay_before_the_selected_interval() {
    let store = Arc::new(MemoryStore::new());
    let parent = header();
    let mut previous = accepted("outside the selection");
    if let SessionFactBody::TurnAccepted { turn_id, .. } = &mut previous {
        *turn_id = TurnId::new("previous").unwrap();
    }
    let mut spawn = accepted("spawn");
    if let SessionFactBody::TurnAccepted { turn_id, .. } = &mut spawn {
        *turn_id = TurnId::new("spawn").unwrap();
    }
    append(
        &store,
        &parent,
        0,
        vec![
            previous,
            SessionFactBody::TurnTerminal {
                turn_id: TurnId::new("previous").unwrap(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
            accepted("selected"),
            intent("selected-call", evidence()),
            answer("selected-call", "done"),
            SessionFactBody::TurnTerminal {
                turn_id: turn(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
            spawn,
        ],
    )
    .await;
    let selection = ForkTurnSelection::Last(std::num::NonZeroU64::MIN);
    let boundary = store
        .resolve_fork_boundary(
            parent.session_id(),
            &rsi_agent_session_protocol::ForkPoint::before(&TurnId::new("spawn").unwrap()),
            selection,
        )
        .await
        .unwrap();
    let origin = ForkOrigin {
        parent: rsi_agent_session_protocol::HistoryOrigin {
            parent_session_id: parent.session_id().clone(),
            parent_header_fingerprint: parent.fingerprint().to_owned(),
            point: rsi_agent_session_protocol::ForkPoint::BeforeTurn {
                turn_id: TurnId::new("spawn").unwrap(),
            },
            resolved_after_seq: boundary.resolved_after_seq,
            resolved_terminal_seq: boundary.resolved_terminal_seq,
            resolved_terminal_control_seq: boundary.resolved_terminal_control_seq,
            requested_turns: selection,
            effective_turns: boundary.effective_turns,
        }
        .into(),
        root_session_id: parent.session_id().clone(),
        path: AgentPath::new(vec![1]).unwrap(),
        task_name: "child".into(),
    };
    let child = parent
        .forked_child(
            SessionId::new("limited-child").unwrap(),
            2,
            origin,
            ModelSelection::baseline(parent.settings()),
            None,
        )
        .unwrap();
    append(&store, &child, 0, vec![accepted("child")]).await;
    let text = collect(
        store,
        child,
        options("m,lpr,last-provider-response", ExportFormat::Json),
    )
    .await;
    let value: Value = serde_json::from_str(&text).unwrap();
    assert!(!text.contains("outside the selection"));
    assert_eq!(
        value["last_provider_request"]["availability"],
        "unavailable"
    );
    assert_eq!(
        value["last_provider_request"]["evidence"]["availability"],
        "available"
    );
    assert_eq!(
        value["last_provider_response"]["effect_id"],
        "selected-call"
    );
    assert!(
        value["last_provider_request"]["detail"]
            .as_str()
            .unwrap()
            .contains("selected parent interval")
    );
}

fn framed(text: &str) -> Vec<Result<ExportEvent>> {
    vec![
        Ok(ExportEvent::Start {
            session_id: header().session_id().clone(),

            through_seq: "1".into(),
            options: ExportOptions::default(),
            filename: "export.md".into(),
        }),
        Ok(ExportEvent::Chunk {
            offset: "0".into(),
            text: text.into(),
        }),
        Ok(ExportEvent::Complete {
            bytes: text.len().to_string(),
        }),
    ]
}

#[tokio::test]
async fn tools_media_usage_and_provider_private_replay_are_projected_without_payload_loss() {
    use rsi_tools_protocol::{ToolResult, ToolResultIdentity};
    let store = Arc::new(MemoryStore::new());
    let header = header();
    let identity = ToolResultIdentity::new("owner", "tool-effect", "call", "b".repeat(64)).unwrap();
    let media = rsi_media_protocol::MediaRef {
        id: rsi_media_protocol::MediaId::new("c".repeat(64)).unwrap(),
        mime: "image/png".into(),
        bytes: 123,
        width: 2,
        height: 2,
    };
    let replay = ProviderExtension::new("test", 1, json!({"private":"opaque-secret"})).unwrap();
    append(
        &store,
        &header,
        0,
        vec![
            accepted("tools"),
            intent("one", evidence()),
            settlement(
                "one",
                [
                    LanguageEvent::ContentStarted {
                        index: 0,
                        content: ContentStart::ToolCall {
                            id: "call".into(),
                            name: "lookup".into(),
                            kind: ToolCallKind::Function,
                        },
                    },
                    LanguageEvent::ContentDelta {
                        index: 0,
                        delta: ContentDelta::ToolArguments(
                            "{\"replay\":\"ordinary tool data\"}".into(),
                        ),
                    },
                    LanguageEvent::ContentFinished { index: 0 },
                    LanguageEvent::Usage {
                        usage: TokenUsage::new(10, 20, None, None, None).unwrap(),
                    },
                    LanguageEvent::Finished {
                        reason: FinishReason::ToolCalls,
                        replay: Some(replay),
                    },
                ],
            ),
            SessionFactBody::ToolIntent {
                turn_id: turn(),
                effect_id: EffectId::new("tool-effect").unwrap(),
                origin: rsi_agent_session_protocol::ToolOrigin::Model {
                    effect_id: EffectId::new("one").unwrap(),
                },
                program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
                identity: identity.clone(),
                name: "lookup".into(),
                arguments: json!({"replay":"ordinary tool data"}),
                approval: None,
                parallel_safe: false,
            },
            SessionFactBody::ToolResult {
                turn_id: turn(),
                effect_id: EffectId::new("tool-effect").unwrap(),
                identity,
                result: ToolResult::new(json!({"evidence":"saved result"}), vec![], false).unwrap(),
                conclusion: None,
            },
            SessionFactBody::ImageOutput {
                turn_id: turn(),
                effect_id: EffectId::new("image-effect").unwrap(),
                index: 0,
                media: media.clone(),
            },
        ],
    )
    .await;
    for format in [ExportFormat::Json, ExportFormat::Markdown] {
        let text = collect(
            store.clone(),
            header.clone(),
            options("r,last-provider-response", format),
        )
        .await;
        assert!(
            text.contains("ordinary tool data")
                && text.contains("saved result")
                && text.contains(&media.id.to_string())
        );
        assert!(text.contains("input_tokens") && text.contains("20"));
        assert!(!text.contains("opaque-secret"));
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn compaction_does_not_hide_original_history_or_replace_last_conversation() {
    use rsi_agent_context::{ContextLimits, ContextPage, DefaultContextBuilder, ModelContextState};
    let store = Arc::new(MemoryStore::new());
    let header = header();
    let mut bodies = vec![
        accepted(&"original task ".repeat(5000)),
        prepared(turn(), &[1]),
        intent("conversation", evidence()),
        settlement(
            "conversation",
            [
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Text((&"original answer ".repeat(7000)).into()),
                },
                LanguageEvent::ContentFinished { index: 0 },
                LanguageEvent::Finished {
                    reason: FinishReason::Stop,
                    replay: None,
                },
            ],
        ),
        SessionFactBody::TurnTerminal {
            turn_id: turn(),
            outcome: TurnOutcome::Completed,
            result: None,
        },
    ];
    let current = TurnId::new("current").unwrap();
    let mut accepted = accepted("continue");
    if let SessionFactBody::TurnAccepted { turn_id, .. } = &mut accepted {
        *turn_id = current.clone();
    }
    bodies.push(accepted);
    bodies.push(prepared(current.clone(), &[bodies.len() as u64]));
    let end = append(&store, &header, 0, bodies).await;
    let facts: Vec<_> = store
        .read_facts(
            header.session_id(),
            0,
            32,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap()
        .facts
        .into_iter()
        .map(Arc::new)
        .collect();
    let mut state = ModelContextState::open(
        Arc::new(DefaultContextBuilder::default()),
        header.clone(),
        ContextLimits::default(),
        rsi_agent_context::ContextBudget::default(),
    )
    .unwrap();
    state.ingest(ContextPage::Canonical(&facts)).unwrap();
    let profile = LanguageProfile::new(
        100_000,
        1000,
        10_000,
        ToolDialect::Responses,
        true,
        ImageToolResultCapability::No,
        vec![],
    )
    .unwrap();
    let plan = state
        .plan_compaction(
            &LanguageRequestOptions::default(),
            &ModelRef::new("deployment", "model").unwrap(),
            &profile,
            Some(CompactionTrigger::ProviderContextLimit),
            false,
        )
        .unwrap()
        .unwrap()
        .plan;
    let mut summary = vec![
        intent("summary", evidence()),
        settlement(
            "summary",
            [
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Text(("INTERNAL SUMMARY").into()),
                },
                LanguageEvent::ContentFinished { index: 0 },
                LanguageEvent::Finished {
                    reason: FinishReason::Stop,
                    replay: None,
                },
            ],
        ),
    ];
    for body in &mut summary {
        match body {
            SessionFactBody::ModelIntent {
                turn_id, purpose, ..
            } => {
                *turn_id = current.clone();
                *purpose = ModelPurpose::ContextCompaction(Box::new(plan.clone()));
            }
            SessionFactBody::ModelAttemptSettled {
                turn_id, purpose, ..
            } => {
                *turn_id = current.clone();
                *purpose = ModelEventPurpose::ContextCompaction;
            }
            _ => unreachable!(),
        }
    }
    append(&store, &header, end, summary).await;
    let page: Vec<_> = store
        .read_facts(
            header.session_id(),
            end,
            32,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap()
        .facts
        .into_iter()
        .map(Arc::new)
        .collect();
    state.ingest(ContextPage::Canonical(&page)).unwrap();
    assert!(state.summary_installed(&EffectId::new("summary").unwrap()));
    let text = collect(
        store,
        header,
        options("m,lpr,last-provider-response", ExportFormat::Json),
    )
    .await;
    assert!(text.contains("original task") && text.contains("original answer"));
    assert!(!text.contains("INTERNAL SUMMARY"));
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["last_provider_request"]["effect_id"], "conversation");
    assert_eq!(value["last_provider_response"]["effect_id"], "conversation");
}
#[tokio::test]
async fn native_sink_replaces_atomically_and_preserves_old_file_on_failures_and_cancel() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("nested/output.md");
    write_file(
        Box::pin(futures_util::stream::iter(framed("first"))),
        &path,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let mut truncated = framed("truncated");
    truncated.pop();
    let mut wrong_offset = framed("new");
    wrong_offset[1] = Ok(ExportEvent::Chunk {
        offset: "1".into(),
        text: "new".into(),
    });
    let mut wrong_length = framed("new");
    wrong_length[2] = Ok(ExportEvent::Complete { bytes: "4".into() });
    for invalid in [truncated, wrong_offset, wrong_length] {
        assert!(
            write_file(
                Box::pin(futures_util::stream::iter(invalid)),
                &path,
                CancellationToken::new()
            )
            .await
            .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
    }
    let entered = Arc::new(tokio::sync::Notify::new());
    let ready = entered.clone();
    let source = Box::pin(async_stream::stream! {
        let mut events=framed("cancel");events.pop();
        for event in events { yield event; }
        ready.notify_one(); std::future::pending::<()>().await;
    });
    let destination = path.clone();
    let task =
        tokio::spawn(
            async move { write_file(source, &destination, CancellationToken::new()).await },
        );
    entered.notified().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "first");
    assert_eq!(
        std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
        1
    );
    let mut replacement = framed("replacement");
    replacement[1] = Ok(ExportEvent::Chunk {
        offset: "0".into(),
        text: "substituted".into(),
    });
    write_file(
        Box::pin(futures_util::stream::iter(replacement)),
        &path,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "substituted");
    // Rename failure also releases the temporary file.
    assert!(
        write_file(
            Box::pin(futures_util::stream::iter(framed("failure"))),
            path.parent().unwrap(),
            CancellationToken::new(),
        )
        .await
        .is_err()
    );
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn native_cancel_before_commit_preserves_destination() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("output.md");
    std::fs::write(&path, "old").unwrap();
    let stop = CancellationToken::new();
    let token = stop.clone();
    let source = Box::pin(async_stream::stream! {
        for event in framed("new") { yield event; }
        token.cancel();
    });
    assert!(matches!(
        write_file(source, &path, stop).await,
        Err(FileWriteError::Cancelled)
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn admitted_native_commit_reports_actual_result_after_cancellation_or_waiter_drop() {
    for (drop_waiter, fail) in [(false, false), (false, true), (true, false)] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("output.md");
        std::fs::write(&path, "old").unwrap();
        let destination = path.clone();
        let stop = CancellationToken::new();
        let token = stop.clone();
        let (entered, enter) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let (done, finished) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            native::write_file_with(
                Box::pin(futures_util::stream::iter(framed("new"))),
                &destination,
                token,
                move |temporary, destination| {
                    entered.send(()).unwrap();
                    wait.recv().unwrap();
                    let result = if fail {
                        Err(encoding("fixture persist failure"))
                    } else {
                        temporary.persist(destination).map_err(encoding)
                    };
                    let _ = done.send(());
                    result
                },
            )
            .await
        });
        enter.await.unwrap();
        stop.cancel();
        assert!(!task.is_finished());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
        if drop_waiter {
            task.abort();
        }
        release.send(()).unwrap();
        finished.await.unwrap();
        if drop_waiter {
            assert!(task.await.unwrap_err().is_cancelled());
        } else if fail {
            assert!(matches!(
                task.await.unwrap(),
                Err(FileWriteError::Export(_))
            ));
        } else {
            assert_eq!(task.await.unwrap().unwrap(), 3);
        }
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            if fail { "old" } else { "new" }
        );
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}

#[test]
fn program_tool_exports_preserve_exact_origin_and_internal_evidence() {
    let fact = SessionFact::new(
        2,
        1,
        SessionFactBody::ToolIntent {
            turn_id: turn(),
            effect_id: EffectId::new("nested").unwrap(),
            origin: ToolOrigin::Program {
                parent_effect_id: EffectId::new("coordinator").unwrap(),
                ordinal: 4,
            },
            program_role: rsi_tools_protocol::ToolProgramRole::Callable,
            identity: rsi_tools_protocol::ToolResultIdentity::new(
                "owner",
                "nested",
                "call",
                "b".repeat(64),
            )
            .unwrap(),
            name: "file_read".into(),
            arguments: json!({"path":"evidence.txt"}),
            approval: None,
            parallel_safe: true,
        },
    )
    .unwrap();
    let mut projection = projection::Projection::default();
    let record = projection
        .record(header().session_id(), &fact)
        .unwrap()
        .unwrap();
    assert_eq!(
        record["origin"],
        json!({"kind":"program","parent_effect_id":"coordinator","ordinal":4})
    );
    assert_eq!(record["arguments"]["path"], "evidence.txt");
    assert_eq!(record["program_role"], "callable");
    let markdown = projection::Markdown::default().record(record).unwrap();
    assert!(markdown.contains("coordinator") && markdown.contains("evidence.txt"));
    let restored: SessionFact =
        serde_json::from_value(serde_json::to_value(&fact).unwrap()).unwrap();
    assert_eq!(restored, fact);
}

fn authored(role: PreparedInputRole, text: Option<&str>) -> PreparedInputMessage {
    PreparedInputMessage::new(
        role,
        MessageAttribution {
            id: "hook".into(),
            source: json!({"kind":"mod"}),
        },
        text.into_iter()
            .map(|s| AgentMessageContent::Text { text: s.into() })
            .collect(),
    )
    .unwrap()
}

#[tokio::test]
async fn export_follows_only_entered_user_messages_in_final_order() {
    let store = Arc::new(MemoryStore::new());
    let header = header();
    let claim = |seq| InputClaimRef::new(seq, 0).unwrap();
    let mut bodies = vec![accepted("oldest")];
    // Over a page of pending input exercises the fixed-cut reread for the oldest claim.
    for i in 0..35 {
        bodies.push(SessionFactBody::InputMessageClaimed {
            turn_id: turn(),
            step_id: StepId::new("step").unwrap(),
            source: InputMessageSource::Human {
                message_id: MessageId::new(format!("message-{i}")).unwrap(),
                attribution: None,
            },
            content: vec![AgentMessageContent::Text {
                text: format!("unentered-{i}"),
            }],
        });
    }
    bodies.push(SessionFactBody::StepInputsPrepared {
        turn_id: turn(),
        step_id: StepId::new("step").unwrap(),
        decision: StepInputDecision::enter(vec![
            PreparedInput::Added {
                message: authored(PreparedInputRole::Developer, Some("hidden guidance")),
            },
            PreparedInput::Replacement {
                claim: InputClaimRef::preceding(1).unwrap(),
                message: authored(PreparedInputRole::User, Some("replacement")),
            },
            PreparedInput::Claimed { claim: claim(1) },
            PreparedInput::Claimed { claim: claim(1) },
            PreparedInput::Added {
                message: authored(PreparedInputRole::User, None),
            },
        ])
        .unwrap(),
    });
    let cut = append(&store, &header, 0, bodies).await;
    let original = SessionFactBody::InputMessageClaimed {
        turn_id: turn(),
        step_id: StepId::new("step").unwrap(),
        source: InputMessageSource::Human {
            message_id: MessageId::new("rejected").unwrap(),
            attribution: None,
        },
        content: vec![AgentMessageContent::Text {
            text: "never entered".into(),
        }],
    };
    append(
        &store,
        &header,
        cut,
        vec![
            original,
            SessionFactBody::StepInputsPrepared {
                turn_id: turn(),
                step_id: StepId::new("step").unwrap(),
                decision: StepInputDecision::reject(),
            },
        ],
    )
    .await;
    store.take_fact_read_cursors();
    let text = collect(
        store.clone(),
        header.clone(),
        options("m", ExportFormat::Json),
    )
    .await;
    let document: Value = serde_json::from_str(&text).unwrap();
    let rows = document["messages"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0]["content"][0]["text"], "replacement");
    assert_eq!(rows[0]["content_offset"], 1);
    assert_eq!(rows[0]["claim"]["fact_seq"], 36);
    assert_eq!(rows[1]["text"], "oldest");
    assert_eq!(rows[2]["text"], "oldest");
    assert_eq!(rows[3]["content"], json!([]));
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["seq"], cut.to_string());
        assert_eq!(row["input_index"], i + 1);
    }
    assert_eq!(
        store
            .take_fact_read_cursors()
            .into_iter()
            .filter(|after| *after == 0)
            .count(),
        2,
        "one page scan and one reread of the repeated oldest claim"
    );
    let markdown = collect(store, header, options("m", ExportFormat::Markdown)).await;
    for rendered in [text, markdown] {
        assert!(rendered.contains("replacement"));
        for absent in ["never entered", "unentered-", "hidden guidance"] {
            assert!(!rendered.contains(absent));
        }
    }
}

#[tokio::test]
async fn tool_context_messages_follow_the_selected_batch_ordinals() {
    let store = Arc::new(MemoryStore::new());
    let header = header();
    let messages = (0..2)
        .map(|ordinal| SettledToolContext {
            session: header.session_id().clone(),
            effect: EffectId::new("tool").unwrap(),
            ordinal,
            message: rsi_tools_protocol::ToolContextMessage {
                id: format!("tool-message-{ordinal}"),
                source: json!({"tool":ordinal}),
                text: vec![format!("block-{ordinal}"), "tail".into()],
            },
        })
        .collect();
    let entries = [1, 0].map(|ordinal| PreparedInput::Claimed {
        claim: InputClaimRef::new(2, ordinal).unwrap(),
    });
    append(
        &store,
        &header,
        0,
        vec![
            accepted("wakeup"),
            SessionFactBody::ToolContextsClaimed {
                turn_id: turn(),
                step_id: StepId::new("step").unwrap(),
                messages,
            },
            SessionFactBody::StepInputsPrepared {
                turn_id: turn(),
                step_id: StepId::new("step").unwrap(),
                decision: StepInputDecision::enter(entries.into()).unwrap(),
            },
        ],
    )
    .await;
    let text = collect(store, header, options("m", ExportFormat::Json)).await;
    let document: Value = serde_json::from_str(&text).unwrap();
    let rows = document["messages"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for (row, ordinal) in rows.iter().zip([1, 0]) {
        assert_eq!(row["claim"]["ordinal"], ordinal);
        assert_eq!(row["source"]["tool"], ordinal);
        assert_eq!(row["message_id"], format!("tool-message-{ordinal}"));
        assert_eq!(
            row["content"],
            json!([
                {"type":"text","text":format!("block-{ordinal}")}, {"type":"text","text":"tail"}
            ])
        );
    }
}

#[tokio::test]
async fn workflow_completion_notice_is_visible_in_transcript_and_markdown() {
    let source = rsi_agent_session_protocol::InputMessageSource::Program {
        message_id: rsi_agent_session_protocol::MessageId::new("notice").unwrap(),
        source: rsi_agent_session_protocol::ProgramCompletionSource {
            run_id: rsi_agent_session_protocol::ProgramRunId::new("workflow").unwrap(),
            generation: "a".repeat(64),
            terminal_control_seq: 7,
        },
    };
    let fact = SessionFact::new(
        2,
        1,
        SessionFactBody::InputMessageClaimed {
            turn_id: turn(),
            step_id: rsi_agent_session_protocol::StepId::new("step").unwrap(),
            source: source.clone(),
            content: vec![rsi_agent_session_protocol::AgentMessageContent::Text {
                text: "Workflow completed".into(),
            }],
        },
    )
    .unwrap();
    let store = Arc::new(MemoryStore::new());
    let header = header();
    append(
        &store,
        &header,
        0,
        vec![accepted("Wake"), fact.into_body(), prepared(turn(), &[2])],
    )
    .await;
    let text = collect(store, header, options("m", ExportFormat::Json)).await;
    let document: Value = serde_json::from_str(&text).unwrap();
    let record = &document["messages"][0];
    assert_eq!(record["source"], serde_json::to_value(source).unwrap());
    let markdown = projection::Markdown::default()
        .record(record.clone())
        .unwrap();
    assert!(markdown.contains("Workflow completed") && markdown.contains("workflow"));
}

#[tokio::test]
async fn diagnostic_export_uses_shared_admission_and_releases_on_stream_drop() {
    let store = Arc::new(MemoryStore::new());
    let header = header();
    append(
        &store,
        &header,
        0,
        vec![
            accepted("bounded diagnostic"),
            intent("completed", evidence()),
            answer("completed", "done"),
        ],
    )
    .await;
    let budget = rsi_agent_context::ContextBudget::new(1024 * 1024).unwrap();
    let held = budget.reserve(budget.maximum()).unwrap();
    let mut stream = export(
        store.clone(),
        ExportSession::Published(Arc::new(header.clone())),
        options("lpr", ExportFormat::Json),
        CancellationToken::new(),
        budget.clone(),
    )
    .await
    .unwrap();
    let mut verifier = ExportVerifier::default();
    let mut text = String::new();
    while let Some(event) = stream.next().await {
        let event = event.unwrap();
        verifier.accept(&event, None).unwrap();
        if let ExportEvent::Chunk { text: chunk, .. } = event {
            text.push_str(&chunk);
        }
    }
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap()["last_provider_request"]["reason"],
        "context_capacity"
    );
    assert_eq!(budget.used(), budget.maximum());
    drop(stream);
    drop(held);
    let mut stream = export(
        store,
        ExportSession::Published(Arc::new(header)),
        options("lpr", ExportFormat::Json),
        CancellationToken::new(),
        budget.clone(),
    )
    .await
    .unwrap();
    while let Some(event) = stream.next().await {
        if let ExportEvent::Chunk { text, .. } = event.unwrap()
            && text.contains("recorded instructions")
        {
            break;
        }
    }
    assert!(
        budget.used() > 0,
        "serialized diagnostic lost its producer admission"
    );
    drop(stream);
    assert_eq!(budget.used(), 0);
}

#[tokio::test]
async fn reconstruction_capacity_is_reported_after_initial_diagnostic_admission() {
    let store = Arc::new(MemoryStore::new());
    let header = header();
    append(
        &store,
        &header,
        0,
        vec![
            accepted(&"x".repeat(64 * 1024)),
            intent("completed", evidence()),
            answer("completed", "done"),
        ],
    )
    .await;
    let budget = rsi_agent_context::ContextBudget::new(64 * 1024).unwrap();
    let cut = Cut {
        inherited: vec![],
        context_budget: budget.clone(),
        store,
        header: Arc::new(header.clone()),
        through: 3,
        _lease: None,
    };
    let latest = diagnostic::latest(&cut).await.unwrap().unwrap();
    let result = diagnostic::request(&cut, &latest).await.unwrap();
    assert!(
        result.credit.is_some(),
        "initial diagnostic admission must have succeeded"
    );
    assert_eq!(result.value["availability"], "unavailable");
    assert_eq!(result.value["reason"], "context_capacity");
    drop(result);
    assert_eq!(budget.used(), 0);
}
