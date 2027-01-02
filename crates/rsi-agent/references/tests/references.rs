use rsi_agent_references::{CaptureContext, ReferenceError, References};
use rsi_agent_session_protocol::*;
use rsi_agent_store_protocol::{AppendBatch, SessionStore};
use rsi_agent_testkit::{MemoryStore, append_history_fixture};
use rsi_ai_protocol::ModelRef;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

fn header(id: &str) -> SessionHeader {
    SessionHeader::new_local(
        SessionId::new(id).unwrap(),
        1,
        "/workspace",
        AgentPresetId::new("test").unwrap(),
        FrozenAgentSettings::new(
            "default",
            "",
            ModelRef::new("test", "model").unwrap(),
            rsi_sandbox::SandboxMode::ReadOnly,
            false,
        )
        .unwrap(),
    )
    .unwrap()
}
fn capture_context(source: ReferenceSource, target: SessionHeader) -> CaptureContext {
    CaptureContext::new(
        source,
        header("source").coordinates().clone(),
        target,
        (),
        || true,
    )
    .unwrap()
}
fn selected_context(binding: &ReferenceBinding, target: SessionHeader) -> CaptureContext {
    capture_context(
        ReferenceSource::Native {
            binding: binding.clone(),
        },
        target,
    )
}

#[tokio::test]
async fn suffix_capture_rechecks_retained_admission_and_exact_source_header() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let runtime = rsi_meta::Runtime::default();
    let store = Arc::new(MemoryStore::default());
    let source = header("suffix-source");
    append(
        &*store,
        &source,
        0,
        vec![accepted("seed", "saved original"), terminal("seed")],
    )
    .await;
    let owner = References::new(store, runtime.execution().clone());
    let allowed = Arc::new(AtomicBool::new(true));
    let current = allowed.clone();
    let binding = ReferenceBinding {
        session_id: source.session_id().clone(),
        header_sha256: source.fingerprint().to_owned(),
    };
    let context = CaptureContext::new(
        ReferenceSource::Native {
            binding: binding.clone(),
        },
        source.coordinates().clone(),
        header("suffix-target"),
        allowed.clone(),
        move || current.load(Ordering::SeqCst),
    )
    .unwrap();
    allowed.store(false, Ordering::SeqCst);
    assert!(matches!(
        owner.capture(context, CancellationToken::new()).await,
        Err(ReferenceError::Cancelled)
    ));
    let wrong = ReferenceBinding {
        header_sha256: "a".repeat(64),
        ..binding
    };
    assert!(matches!(
        owner
            .capture(
                selected_context(&wrong, header("suffix-target")),
                CancellationToken::new()
            )
            .await,
        Err(ReferenceError::Invalid(_))
    ));
    owner.close().await;
    assert!(runtime.shutdown().await.is_clean());
}
fn accepted(turn: &str, text: &str) -> SessionFactBody {
    SessionFactBody::TurnAccepted {
        turn_id: TurnId::new(turn).unwrap(),
        text: text.into(),
        model: None,
        reasoning_effort: None,
        sandbox: rsi_sandbox::SandboxMode::ReadOnly,
        require_approval: false,
    }
}
fn terminal(turn: &str) -> SessionFactBody {
    SessionFactBody::TurnTerminal {
        turn_id: TurnId::new(turn).unwrap(),
        outcome: TurnOutcome::Completed,
        result: None,
    }
}
async fn append(
    store: &dyn SessionStore,
    header: &SessionHeader,
    after: u64,
    bodies: Vec<SessionFactBody>,
) {
    let facts = bodies
        .into_iter()
        .enumerate()
        .map(|(index, body)| Arc::new(SessionFact::new(after + index as u64 + 1, 1, body).unwrap()))
        .collect();
    append_history_fixture(
        store,
        AppendBatch {
            session_id: header.session_id().clone(),
            expected_seq: after,
            header: (after == 0).then(|| header.clone()),
            facts,
        },
    )
    .await
    .unwrap();
}
fn inherited(parent: &SessionHeader, after: u64, terminal: u64) -> SessionHeader {
    parent
        .forked_child(
            SessionId::new("child").unwrap(),
            2,
            ForkOrigin {
                parent: rsi_agent_session_protocol::HistoryOrigin {
                    parent_session_id: parent.session_id().clone(),
                    parent_header_fingerprint: parent.fingerprint().to_owned(),
                    point: rsi_agent_session_protocol::ForkPoint::BeforeTurn {
                        turn_id: TurnId::new("prepared-turn").unwrap(),
                    },
                    resolved_after_seq: after,
                    resolved_fact_seq: terminal,
                    resolved_control_seq: 1,
                    requested_turns: ForkTurnSelection::All,
                    effective_turns: 1,
                }
                .into(),
                root_session_id: parent.session_id().clone(),
                path: AgentPath::new(vec![1]).unwrap(),
                task_name: "child".into(),
            },
            ModelSelection::baseline(parent.settings()),
            None,
        )
        .unwrap()
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "One owner scenario follows capture, mutation, lineage and cancellation."
)]
async fn capture_is_immutable_target_bound_and_only_recorded_references_cross_the_actual_fork_interval()
 {
    let runtime = rsi_meta::Runtime::default();
    let store = Arc::new(MemoryStore::default());
    let source = header("source");
    let target = header("target");
    append(
        &*store,
        &source,
        0,
        vec![accepted("first", "最初的材料"), terminal("first")],
    )
    .await;
    let owner = References::new(store.clone(), runtime.execution().clone());
    let frozen = owner
        .capture(
            selected_context(
                &ReferenceBinding {
                    session_id: source.session_id().clone(),
                    header_sha256: source.fingerprint().to_owned(),
                },
                target.clone(),
            ),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(frozen.metadata.through_seq(), 2);
    assert!(frozen.preview.contains("最初的材料"));
    owner
        .verify(target.clone(), frozen.clone(), CancellationToken::new())
        .await
        .unwrap();
    append(
        &*store,
        &source,
        2,
        vec![accepted("later", "later-new-text"), terminal("later")],
    )
    .await;
    let again = owner
        .capture(
            selected_context(
                &ReferenceBinding {
                    session_id: source.session_id().clone(),
                    header_sha256: source.fingerprint().to_owned(),
                },
                target.clone(),
            ),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_ne!(again.snapshot, frozen.snapshot);
    let original = owner
        .preview(
            target.clone(),
            frozen.clone(),
            0,
            65536,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!original.text.contains("later-new-text"));
    assert_eq!(original.reference, frozen);
    let mut modified = frozen.clone();
    modified.preview.push('x');
    assert!(
        owner
            .verify(target.clone(), modified, CancellationToken::new())
            .await
            .is_err()
    );
    let mut modified = frozen.clone();
    let rsi_agent_session_protocol::ReferenceSource::Native { binding } =
        &mut modified.metadata.source
    else {
        panic!("native")
    };
    binding.session_id = SessionId::new("forged").unwrap();
    assert!(
        owner
            .verify(target.clone(), modified, CancellationToken::new())
            .await
            .is_err()
    );
    let mut modified = frozen.clone();
    modified.snapshot.byte_len += 1;
    assert!(
        owner
            .verify(target.clone(), modified, CancellationToken::new())
            .await
            .is_err()
    );
    assert!(
        owner
            .verify(
                header("foreign-target"),
                frozen.clone(),
                CancellationToken::new()
            )
            .await
            .is_err()
    );
    append(
        &*store,
        &target,
        0,
        vec![
            accepted("target-turn", "read selected material"),
            SessionFactBody::InputMessageClaimed {
                turn_id: TurnId::new("target-turn").unwrap(),
                step_id: StepId::new("step").unwrap(),
                source: InputMessageSource::Human {
                    attribution: None,
                    message_id: MessageId::new("message").unwrap(),
                },
                content: vec![AgentMessageContent::Reference {
                    reference: Box::new(frozen.clone()),
                }],
            },
            terminal("target-turn"),
        ],
    )
    .await;
    let request = ReferenceReadRequest {
        recorded_session_id: target.session_id().clone(),
        fact_seq: 2,
        content_index: 0,
        offset: 0,
        maximum: 4,
    };
    let page = owner
        .read_recorded(target.clone(), request.clone(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(page.recorded, Some(request.clone()));
    assert!(page.has_more);
    // Prepared input can contain several bounded messages. Its flattened
    // content index is bounded by the selected Fact, not by one message's 64 blocks.
    let prepared_turn = TurnId::new("prepared-turn").unwrap();
    let prepared_step = StepId::new("prepared-step").unwrap();
    let added = |id: &str, content| PreparedInput::Added {
        message: PreparedInputMessage::new(
            PreparedInputRole::User,
            MessageAttribution {
                id: id.into(),
                source: serde_json::json!({"kind":"plugin"}),
            },
            content,
        )
        .unwrap(),
    };
    append(
        &*store,
        &target,
        3,
        vec![
            accepted("prepared-turn", "prepare reference"),
            SessionFactBody::StepStarted {
                turn_id: prepared_turn.clone(),
                step_id: prepared_step.clone(),
            },
            SessionFactBody::StepInputsPrepared {
                turn_id: prepared_turn.clone(),
                step_id: prepared_step.clone(),
                decision: StepInputDecision::enter(vec![
                    added(
                        "text",
                        vec![
                            AgentMessageContent::Text {
                                text: "prefix".into()
                            };
                            64
                        ],
                    ),
                    added(
                        "reference",
                        vec![AgentMessageContent::Reference {
                            reference: Box::new(frozen.clone()),
                        }],
                    ),
                ])
                .unwrap(),
            },
            SessionFactBody::StepEnded {
                turn_id: prepared_turn,
                step_id: prepared_step,
                outcome: StepOutcome::Completed,
            },
            terminal("prepared-turn"),
        ],
    )
    .await;
    let prepared_request = ReferenceReadRequest {
        fact_seq: 6,
        content_index: 64,
        ..request.clone()
    };
    let recorded = store
        .read_facts(
            target.session_id(),
            5,
            1,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    let roots = rsi_agent_store_protocol::fact_references(&recorded.facts[0]).unwrap();
    assert!(roots.iter().eq([&DurableReference::Cas {
        sha256: frozen.snapshot.sha256.clone(),
        byte_len: frozen.snapshot.byte_len,
    }]));
    let prepared_page = owner
        .read_recorded(
            target.clone(),
            prepared_request.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(prepared_page.text, page.text);
    assert_eq!(prepared_page.recorded, Some(prepared_request.clone()));
    assert!(
        owner
            .read_recorded(
                target.clone(),
                ReferenceReadRequest {
                    content_index: 65,
                    ..prepared_request
                },
                CancellationToken::new()
            )
            .await
            .is_err()
    );
    let child = inherited(&target, 0, 3);
    assert_eq!(
        owner
            .read_recorded(child, request.clone(), CancellationToken::new())
            .await
            .unwrap()
            .text,
        page.text
    );
    let excluded = inherited(&target, 2, 3);
    assert!(matches!(
        owner
            .read_recorded(excluded, request.clone(), CancellationToken::new())
            .await,
        Err(ReferenceError::Invalid(_))
    ));
    let foreign = ReferenceReadRequest {
        recorded_session_id: source.session_id().clone(),
        ..request.clone()
    };
    assert!(
        owner
            .read_recorded(target.clone(), foreign, CancellationToken::new())
            .await
            .is_err()
    );
    assert!(
        owner
            .read_recorded(
                target.clone(),
                ReferenceReadRequest {
                    content_index: 1,
                    ..request
                },
                CancellationToken::new()
            )
            .await
            .is_err()
    );
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        owner
            .capture(
                selected_context(
                    &ReferenceBinding {
                        session_id: source.session_id().clone(),
                        header_sha256: source.fingerprint().to_owned()
                    },
                    target
                ),
                cancelled
            )
            .await,
        Err(ReferenceError::Cancelled)
    ));
    owner.close().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "One causal source lifecycle checks old selection, tampering and immutable growth"
)]
async fn exact_old_selection_is_reread_and_frozen_across_growth_with_unicode_and_source_fencing() {
    use sha2::{Digest as _, Sha256};
    let runtime = rsi_meta::Runtime::default();
    let store = Arc::new(MemoryStore::default());
    let source = header("old-source");
    let target = header("selected-target");
    let text = "old 🦀精确 selected evidence";
    append(
        &*store,
        &source,
        0,
        vec![accepted("old", text), terminal("old")],
    )
    .await;
    // The original is over 1024 Facts behind the durable horizon.
    for index in 0..520 {
        let turn = format!("later-{index}");
        append(
            &*store,
            &source,
            2 + index * 2,
            vec![accepted(&turn, "later"), terminal(&turn)],
        )
        .await;
    }
    let window = store
        .read_fact_window(source.session_id(), 0, 1, MAXIMUM_REFERENCE_SCAN_BYTES)
        .await
        .unwrap();
    let selection = ReferenceSelection {
        record: ReferenceRecord {
            sequence: 1,
            kind: ReferenceContentKind::Human,
            content_index: 0,
        },
        through_seq: window.durable_seq,
        start: 4,
        end: 14,
        text_sha256: hex::encode(Sha256::digest(text.as_bytes())),
        scanned_bytes: window.encoded_bytes,
    };
    let binding = ReferenceBinding {
        session_id: source.session_id().clone(),
        header_sha256: source.fingerprint().to_owned(),
    };
    let owner = References::new(store.clone(), runtime.execution().clone());
    let mut remote = serde_json::to_value(&target).unwrap();
    remote["coordinates"]["location"] = serde_json::json!({"kind":"ssh","target":"a".repeat(32)});
    assert!(
        owner
            .capture_selected(
                text.len(),
                CaptureContext::new(
                    ReferenceSource::Native {
                        binding: binding.clone()
                    },
                    serde_json::from_value::<SessionHeader>(remote)
                        .unwrap()
                        .coordinates()
                        .clone(),
                    target.clone(),
                    (),
                    || true
                )
                .unwrap(),
                selection.clone(),
                CancellationToken::new()
            )
            .await
            .is_err(),
        "equal path on another machine must not authorize the original"
    );
    assert!(
        owner
            .capture_selected(
                text.len() - 1,
                selected_context(&binding, target.clone()),
                selection.clone(),
                CancellationToken::new(),
            )
            .await
            .is_err(),
        "a forged full length is invalid even when the selection fits"
    );
    let before = store.history_read_counts();
    let frozen = owner
        .capture_selected(
            text.len(),
            selected_context(&binding, target.clone()),
            selection.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(store.history_read_counts().2 - before.2, 1);
    assert_eq!(frozen.preview, "🦀精确");
    assert_eq!(frozen.metadata.retained_interval(), (1, 1));
    for changed in [
        ReferenceSelection {
            start: 5,
            ..selection.clone()
        },
        ReferenceSelection {
            text_sha256: "b".repeat(64),
            ..selection.clone()
        },
        ReferenceSelection {
            scanned_bytes: selection.scanned_bytes + 1,
            ..selection.clone()
        },
        ReferenceSelection {
            through_seq: selection.through_seq + 1,
            ..selection.clone()
        },
        ReferenceSelection {
            record: ReferenceRecord {
                kind: ReferenceContentKind::ToolEvidence,
                ..selection.record.clone()
            },
            ..selection.clone()
        },
    ] {
        assert!(
            owner
                .capture_selected(
                    text.len(),
                    selected_context(&binding, target.clone()),
                    changed,
                    CancellationToken::new()
                )
                .await
                .is_err()
        );
    }
    let foreign = SessionHeader::new_local(
        SessionId::new("foreign").unwrap(),
        1,
        "/foreign",
        target.agent_preset_id().clone(),
        target.settings().clone(),
    )
    .unwrap();
    assert!(
        owner
            .capture_selected(
                text.len(),
                selected_context(&binding, foreign),
                selection.clone(),
                CancellationToken::new()
            )
            .await
            .is_ok(),
        "independently admitted cross-workspace target accepts verified source bytes"
    );
    append(
        &*store,
        &source,
        window.durable_seq,
        vec![accepted("growth", "new"), terminal("growth")],
    )
    .await;
    let again = owner
        .capture_selected(
            text.len(),
            selected_context(&binding, target.clone()),
            selection,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_ne!(again.snapshot.capture_id, frozen.snapshot.capture_id);
    assert_eq!(again.snapshot.sha256, frozen.snapshot.sha256);
    assert_eq!(again.snapshot.byte_len, frozen.snapshot.byte_len);
    assert_eq!(again.metadata, frozen.metadata);
    assert_eq!(again.preview, frozen.preview);
    let page = owner
        .preview(target, frozen, 0, 65536, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(page.text, "🦀精确");
    owner.close().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn observed_capture_never_claims_native_facts_and_checks_original_bytes() {
    use rsi_agent_references::ObservedReferenceText;
    use sha2::{Digest as _, Sha256};
    let runtime = rsi_meta::Runtime::default();
    let owner = References::new(
        Arc::new(MemoryStore::default()),
        runtime.execution().clone(),
    );
    let selection = ReferenceSelection {
        record: ReferenceRecord {
            sequence: 8,
            kind: ReferenceContentKind::Assistant,
            content_index: 0,
        },
        through_seq: 10,
        start: 0,
        end: 8,
        text_sha256: hex::encode(Sha256::digest(b"observed")),
        scanned_bytes: 128,
    };
    let source = ReferenceSource::Observed {
        owner: "acp".into(),
        id: "external-id".into(),
        epoch: 3,
    };
    let remote_coordinates = rsi_agent_session_protocol::ExecutionCoordinates::new(
        rsi_agent_session_protocol::ExecutionLocation::Ssh {
            target: serde_json::from_value(serde_json::json!("a".repeat(32))).unwrap(),
        },
        "/workspace",
    )
    .unwrap();
    assert!(
        owner
            .capture_observed(
                ObservedReferenceText {
                    source: source.clone(),
                    coordinates: remote_coordinates,
                    text: "observed".into(),
                    selection: selection.clone(),
                },
                capture_context(source.clone(), header("target")),
                CancellationToken::new()
            )
            .await
            .is_err()
    );
    let frozen = owner
        .capture_observed(
            ObservedReferenceText {
                source: source.clone(),
                coordinates: header("target").coordinates().clone(),
                text: "observed".into(),
                selection: selection.clone(),
            },
            capture_context(source.clone(), header("target")),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(frozen.metadata.source, source);
    assert!(
        owner
            .capture_observed(
                ObservedReferenceText {
                    source: source.clone(),
                    coordinates: rsi_agent_session_protocol::ExecutionCoordinates::new(
                        rsi_agent_session_protocol::ExecutionLocation::Local,
                        "/different"
                    )
                    .unwrap(),
                    text: "observed".into(),
                    selection
                },
                capture_context(source.clone(), header("target")),
                CancellationToken::new()
            )
            .await
            .is_err()
    );
    let mut old_envelope = serde_json::json!({"version":2,"metadata":frozen.metadata,"preview":"observed","text":"observed"});
    assert!(
        serde_json::from_value::<ReferenceSnapshotEnvelope>(old_envelope.clone())
            .unwrap()
            .validate()
            .is_err()
    );
    old_envelope["version"] = ReferenceSnapshotEnvelope::VERSION.into();
    serde_json::from_value::<ReferenceSnapshotEnvelope>(old_envelope)
        .unwrap()
        .validate()
        .unwrap();
    owner.close().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn undelivered_captures_retain_admission_and_release_slots_and_publications() {
    use rsi_agent_references::ObservedReferenceText;
    use rsi_agent_store_protocol::StoreMaintenance;
    use sha2::{Digest as _, Sha256};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context, Wake, Waker};
    use tokio::sync::Notify;

    struct Ready(Notify);
    impl Wake for Ready {
        fn wake(self: Arc<Self>) {
            self.0.notify_one();
        }
    }

    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(rsi_agent_store_sqlite::SqliteStore::open(root.path()).unwrap());
    let owner = References::new(
        store.clone(),
        rsi_meta::Execution::native(tokio::runtime::Handle::current()),
    );
    let source = ReferenceSource::Observed {
        owner: "acp".into(),
        id: "source".into(),
        epoch: 1,
    };
    let target = header("target");
    // Alternate caller cancellation and access revocation past the four-slot limit.
    for cancel in [false, true, false, true, false, true] {
        let cancellation = CancellationToken::new();
        let allowed = Arc::new(AtomicBool::new(true));
        let current = allowed.clone();
        let held = Arc::new(());
        let context = CaptureContext::new(
            source.clone(),
            target.coordinates().clone(),
            target.clone(),
            held.clone(),
            move || current.load(Ordering::SeqCst),
        )
        .unwrap();
        let mut capture = std::pin::pin!(owner.capture_observed(
            ObservedReferenceText {
                source: source.clone(),
                coordinates: target.coordinates().clone(),
                text: "observed".into(),
                selection: ReferenceSelection {
                    record: ReferenceRecord {
                        sequence: 1,
                        kind: ReferenceContentKind::Assistant,
                        content_index: 0,
                    },
                    through_seq: 1,
                    start: 0,
                    end: 8,
                    text_sha256: hex::encode(Sha256::digest(b"observed")),
                    scanned_bytes: 128,
                },
            },
            context,
            cancellation.clone(),
        ));
        // On this single-thread runtime only the worker runs between polls.
        let ready = Arc::new(Ready(Notify::new()));
        let waker = Waker::from(ready.clone());
        assert!(
            capture
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        tokio::time::timeout(std::time::Duration::from_secs(5), ready.0.notified())
            .await
            .unwrap();
        let owners = Arc::strong_count(&held);
        if cancel {
            cancellation.cancel();
        } else {
            allowed.store(false, Ordering::SeqCst);
        }
        assert!(matches!(capture.await, Err(ReferenceError::Cancelled)));
        assert_eq!(owners, 2);
        assert_eq!(Arc::strong_count(&held), 1);
        assert!(!owner.has_pending(target.session_id()));
    }
    let object = store.preview_cas_gc(1).await.unwrap().pop().unwrap();
    assert!(
        store
            .collect_cas("undelivered", object)
            .await
            .unwrap()
            .complete
    );
    owner.close().await;
}

#[tokio::test]
async fn verified_reference_retains_sqlite_publication_after_capture_owner_closes() {
    use rsi_agent_store_protocol::StoreMaintenance;
    let runtime = rsi_meta::Runtime::default();
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(rsi_agent_store_sqlite::SqliteStore::open(root.path()).unwrap());
    let source = header("source");
    let target = header("target");
    append(
        &*store,
        &source,
        0,
        vec![accepted("seed", "reference proof"), terminal("seed")],
    )
    .await;
    let owner = References::new(store.clone(), runtime.execution().clone());
    let binding = ReferenceBinding {
        session_id: source.session_id().clone(),
        header_sha256: source.fingerprint().to_owned(),
    };
    let frozen = owner
        .capture(
            selected_context(&binding, target.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let duplicate = owner
        .capture(
            selected_context(&binding, target.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(frozen.snapshot.sha256, duplicate.snapshot.sha256);
    assert_ne!(frozen.snapshot.capture_id, duplicate.snapshot.capture_id);
    owner.release_pending(target.session_id(), &frozen.snapshot);
    owner.release_pending(target.session_id(), &frozen.snapshot);
    let selected = store.preview_cas_gc(1).await.unwrap().pop().unwrap();
    assert!(matches!(
        store.collect_cas("duplicate-still-owned", selected).await,
        Err(rsi_agent_store_protocol::StoreError::ReadCapacity)
    ));
    drop(
        owner
            .verify(target.clone(), duplicate.clone(), CancellationToken::new())
            .await
            .unwrap(),
    );
    owner.release_pending(target.session_id(), &duplicate.snapshot);
    owner.close().await;
    let owner = References::new(store.clone(), runtime.execution().clone());
    let payload = root.path().join("cas").join(&frozen.snapshot.sha256);
    let original = std::fs::read_to_string(&payload).unwrap();
    let changed = original.replace("reference proof", "Reference proof");
    assert_ne!(original, changed);
    std::fs::write(&payload, changed).unwrap();
    assert!(matches!(
        owner
            .verify(target.clone(), frozen.clone(), CancellationToken::new())
            .await,
        Err(rsi_agent_references::ReferenceError::Store(
            rsi_agent_store_protocol::StoreError::Corrupt(_)
        ))
    ));
    std::fs::write(&payload, original).unwrap();
    let publication = owner
        .verify(target.clone(), frozen.clone(), CancellationToken::new())
        .await
        .unwrap();
    let selected = store.preview_cas_gc(1).await.unwrap().pop().unwrap();
    assert!(matches!(
        store.collect_cas("gc-verified", selected.clone()).await,
        Err(rsi_agent_store_protocol::StoreError::ReadCapacity)
    ));
    drop(publication);
    assert!(
        store
            .collect_cas("gc-verified", selected)
            .await
            .unwrap()
            .complete
    );
    // A decoded cache hit cannot resurrect the removed publication.
    assert!(
        owner
            .verify(target, frozen, CancellationToken::new())
            .await
            .is_err()
    );
    owner.close().await;
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn cold_grandchild_reads_a_recorded_quote_across_two_retirements() {
    use rsi_agent_store_protocol::{
        MaintenanceOperationId, PurgeRequest, PurgeTarget, StoreMaintenance,
    };
    use rsi_agent_store_sqlite::SqliteStore;
    let runtime = rsi_meta::Runtime::default();
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(SqliteStore::open(root.path()).unwrap());
    let owner = References::new(store.clone(), runtime.execution().clone());
    let source = header("source");
    append(
        &*store,
        &source,
        0,
        vec![accepted("seed", "reference proof"), terminal("seed")],
    )
    .await;
    let a = header("a");
    let frozen = owner
        .capture(
            selected_context(
                &ReferenceBinding {
                    session_id: source.session_id().clone(),
                    header_sha256: source.fingerprint().to_owned(),
                },
                a.clone(),
            ),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let turn = TurnId::new("quoted").unwrap();
    let step = StepId::new("input").unwrap();
    append(
        &*store,
        &a,
        0,
        vec![
            accepted("quoted", "read the selection"),
            SessionFactBody::StepStarted {
                turn_id: turn.clone(),
                step_id: step.clone(),
            },
            SessionFactBody::StepInputsPrepared {
                turn_id: turn.clone(),
                step_id: step.clone(),
                decision: StepInputDecision::enter(vec![PreparedInput::Added {
                    message: PreparedInputMessage::new(
                        PreparedInputRole::User,
                        MessageAttribution {
                            id: "selection".into(),
                            source: serde_json::json!({"kind":"plugin"}),
                        },
                        vec![AgentMessageContent::Reference {
                            reference: Box::new(frozen),
                        }],
                    )
                    .unwrap(),
                }])
                .unwrap(),
            },
            SessionFactBody::StepEnded {
                turn_id: turn,
                step_id: step,
                outcome: StepOutcome::Completed,
            },
            terminal("quoted"),
            accepted("later", "after cut"),
            terminal("later"),
        ],
    )
    .await;
    let request = ReferenceReadRequest {
        recorded_session_id: a.session_id().clone(),
        fact_seq: 3,
        content_index: 0,
        offset: 0,
        maximum: 1024,
    };
    let expected = owner
        .read_recorded(a.clone(), request.clone(), CancellationToken::new())
        .await
        .unwrap();
    owner.close().await;
    drop(owner);
    let fork = |parent: &SessionHeader, id: &str, point: ForkPoint, cut: u64| {
        parent
            .forked_independent(
                SessionId::new(id).unwrap(),
                2,
                HistoryOrigin {
                    parent_session_id: parent.session_id().clone(),
                    parent_header_fingerprint: parent.fingerprint().to_owned(),
                    point,
                    requested_turns: ForkTurnSelection::All,
                    resolved_after_seq: 0,
                    resolved_fact_seq: cut,
                    resolved_control_seq: 1,
                    effective_turns: 1,
                },
            )
            .unwrap()
    };
    let b = fork(
        &a,
        "b",
        ForkPoint::BeforeTurn {
            turn_id: TurnId::new("later").unwrap(),
        },
        5,
    );
    append(
        &*store,
        &b,
        0,
        vec![accepted("b", "follow up"), terminal("b")],
    )
    .await;
    let c = fork(&b, "c", ForkPoint::through(&TurnId::new("b").unwrap()), 2);
    append(
        &*store,
        &c,
        0,
        vec![accepted("c", "continue"), terminal("c")],
    )
    .await;
    for parent in [&source, &a, &b] {
        let id = parent.session_id();
        let cut = store.read_watermarks(id).await.unwrap();
        let mut receipt = store
            .begin_purge(PurgeRequest {
                operation_id: MaintenanceOperationId::new(format!("retire-{id}")).unwrap(),
                targets: vec![PurgeTarget {
                    session_id: id.clone(),
                    header_sha256: parent.fingerprint().into(),
                    fact_seq: cut.durable_fact_seq,
                    control_seq: cut.durable_control_seq,
                }],
            })
            .await
            .unwrap()
            .unwrap();
        while !receipt.complete {
            receipt = store
                .purge_batch(receipt.operation_id.as_str())
                .await
                .unwrap();
        }
        assert!(store.header(id).await.is_err());
    }
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
    SqliteStore::rebuild_reference_index(root.path()).unwrap();
    let store = Arc::new(SqliteStore::open(root.path()).unwrap());
    let owner = References::new(store, runtime.execution().clone());
    let page = owner
        .read_recorded(c, request, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(page.text, expected.text);
    owner.close().await;
    assert!(runtime.shutdown().await.is_clean());
}
