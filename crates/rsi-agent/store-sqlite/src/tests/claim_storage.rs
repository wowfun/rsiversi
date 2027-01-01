use super::claim_admission::{accepted_append, claim_append};
use super::log_tamper::{load_raw_records, mutate_index, rewrite_raw_records};
use super::*;
use rsi_agent_session_protocol::{
    ActivationOutcome, AgentMessageContent, ContributionId, ForkPoint, ForkTurnSelection,
    HistoryOrigin, InputMessageSource, MessageAttribution, MessageOptions, StepOutcome,
    TurnOutcome,
};
use rsi_agent_store_protocol::{
    MAXIMUM_STORE_FACT_PAGE_BYTES, MaintenanceOperationId, PurgeRequest, PurgeTarget,
    StoreMaintenance,
};

fn commit(append: AtomicSessionAppend) -> AtomicAgentCommit {
    AtomicAgentCommit {
        sessions: vec![append],
        required_active_activations: vec![],
        quiescent_descendants_of: None,
    }
}

pub(super) async fn seed(store: &SqliteStore, together: bool) -> (SessionHeader, Vec<SessionFact>) {
    seed_claim(
        store,
        together,
        format!("ONE_COPY_BODY:{}", "字\n\"\\".repeat(4096)),
    )
    .await
}

async fn seed_claim(
    store: &SqliteStore,
    together: bool,
    text: String,
) -> (SessionHeader, Vec<SessionFact>) {
    let header = test_header("claim-storage");
    let message = AgentMessage {
        message_id: MessageId::new("input").unwrap(),
        source: AgentMessageSource::Human {
            attribution: Some(MessageAttribution {
                id: "source-ownership".into(),
                source: serde_json::json!({"kind":"plugin:test", "nested":["保留",true]}),
            }),
        },
        content: vec![AgentMessageContent::Text { text }],
        options: MessageOptions::default(),
    };
    let mut acceptance = accepted_append(header.clone(), &message);
    let mut claim = claim_append(header.session_id(), &message, 3, true);
    claim.facts.push(Arc::new(
        SessionFact::new(
            4,
            2,
            SessionFactBody::InputMessageClaimed {
                turn_id: TurnId::new("turn").unwrap(),
                step_id: StepId::new("step").unwrap(),
                source: InputMessageSource::PluginContext {
                    contribution_id: ContributionId::new("fixture-context").unwrap(),
                    tool: None,
                },
                content: vec![AgentMessageContent::Text {
                    text: "inline context without mailbox acceptance".into(),
                }],
            },
        )
        .unwrap(),
    ));
    let expected = claim
        .facts
        .iter()
        .map(|fact| fact.as_ref().clone())
        .collect();
    if together {
        acceptance.facts = claim.facts;
        acceptance.controls.extend(claim.controls);
        store.commit_agent(commit(acceptance)).await.unwrap();
    } else {
        store.commit_agent(commit(acceptance)).await.unwrap();
        store.commit_agent(commit(claim)).await.unwrap();
    }
    (header, expected)
}

#[tokio::test]
async fn history_projects_canonical_intervals_without_granting_execution_proofs() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let clean = seed_session(&store, "clean").await;
    let missing_index = seed_session(&store, "missing-index").await;
    let bad_fact = seed_session(&store, "bad-fact").await;
    drop(store);
    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    assert_eq!(
        db.execute(
            "DELETE FROM store_records WHERE record_key = ?1",
            [catalog_records::ot_key(missing_index.as_str(), 1)]
        )
        .unwrap(),
        1
    );
    mutate_index(&db, &bad_fact, |index| {
        let length = &mut index.tail.facts[0].0;
        *length = (length.get() + 1).try_into().unwrap();
    });
    drop(db);

    let store = SqliteStore::open(root.path()).unwrap();
    let windows = store
        .read_history_fact_windows(
            vec![
                (clean.clone(), 0),
                (bad_fact, 0),
                (missing_index.clone(), 0),
            ],
            1,
            MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    let [first, damaged, last]: [_; 3] = windows.try_into().unwrap();
    assert_eq!(first.unwrap().facts, [test_fact(1)]);
    assert!(matches!(damaged, Err(StoreError::Corrupt(_))));
    assert_eq!(last.unwrap().facts, [test_fact(1)]);
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 0);
    store.validate_session(&clean).await.unwrap();
    assert!(matches!(
        store.validate_session(&missing_index).await,
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn skipping_inline_context_still_checks_the_exact_indexed_length() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (header, _) = seed(&store, true).await;
    drop(store);
    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    mutate_index(&db, header.session_id(), |index| {
        let skipped = index
            .segments
            .iter_mut()
            .flat_map(|segment| &mut segment.facts)
            .chain(&mut index.tail.facts)
            .nth(3)
            .unwrap();
        skipped.0 = (skipped.0.get() + 1).try_into().unwrap();
    });
    drop(db);

    let store = SqliteStore::open(root.path()).unwrap();
    let page = store
        .read_history_fact_windows(
            vec![(header.session_id().clone(), 3)],
            1,
            MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert!(matches!(page.as_slice(), [Err(StoreError::Corrupt(_))]));
}

#[tokio::test]
async fn history_batch_reads_preserve_selection_and_slots() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "history-selection").await;
    let maximum = MAXIMUM_STORE_FACT_PAGE_BYTES;
    assert!(
        store
            .read_history_fact_windows(vec![], 1, maximum)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        store.history_sources_by_id(vec![]).await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        store
            .history_sources_by_id(vec![id.clone(), id.clone()])
            .await,
        Err(StoreError::Invalid(_))
    ));
    let missing = SessionId::new("absent-source").unwrap();
    let headers = store
        .history_sources_by_id(vec![missing.clone(), id.clone()])
        .await
        .unwrap();
    let [absent, live]: [_; 2] = headers.try_into().unwrap();
    assert!(matches!(absent, Err(StoreError::NotFound(_))));
    let live = live.unwrap();
    assert_eq!(live.header.session_id(), &id);
    assert_eq!(live.durable_fact_seq, 1);
    let excess = rsi_agent_store_protocol::MAXIMUM_ACCESS_SESSIONS + 1;
    assert!(matches!(
        store
            .read_history_fact_windows(vec![(id, 0); excess], 1, maximum)
            .await,
        Err(StoreError::Invalid(_))
    ));
}

async fn check_reads(store: &SqliteStore, id: &SessionId, expected: &[SessionFact]) {
    let maximum = MAXIMUM_STORE_FACT_PAGE_BYTES;
    // On reopen, run the projections before another indexed read warms the proof.
    let projections = store
        .read_history_fact_windows(vec![(id.clone(), 0), (id.clone(), 2)], 64, maximum)
        .await
        .unwrap();
    assert_eq!(projections.len(), 2);
    for (after, result) in [0, 2].into_iter().zip(projections) {
        let window = result.unwrap();
        assert_eq!((window.through_seq, window.durable_seq), (4, 4));
        assert_eq!(window.facts, expected[2..3]);
        assert!(window.omitted.is_empty());
        assert_eq!(
            window.encoded_bytes,
            expected[after..]
                .iter()
                .map(SessionFact::encoded_len)
                .sum::<usize>()
        );
    }
    let _lease = store.prepare_session(id).await.unwrap();
    let first = store.read_review_facts(id, 0, 2, maximum).await.unwrap();
    assert_eq!(first.through_seq, 2);
    assert!(first.facts.is_empty());
    let inputs = store
        .read_review_facts(id, first.through_seq, 2, maximum)
        .await
        .unwrap();
    assert_eq!(inputs.through_seq, 4);
    assert_eq!(inputs.facts, expected[2..]);
    assert_eq!(
        store.read_facts(id, 0, 64, maximum).await.unwrap().facts,
        expected
    );
    assert_eq!(
        store
            .read_facts_before(id, 0, 64, maximum)
            .await
            .unwrap()
            .facts,
        expected
    );
    assert_eq!(
        store
            .read_turn_facts(id, &TurnId::new("turn").unwrap(), 0, 64, maximum)
            .await
            .unwrap()
            .facts,
        expected
    );
    assert_eq!(
        store
            .read_fact_window(id, 0, 64, maximum)
            .await
            .unwrap()
            .facts,
        expected
    );
    assert_eq!(
        store.read_fact_suffix(id, 64, maximum).await.unwrap().facts,
        expected
    );
    check_read_limits(store, id, expected).await;
}

async fn check_read_limits(store: &SqliteStore, id: &SessionId, expected: &[SessionFact]) {
    let bound = expected[2].encoded_len();
    // The second source's first Fact fits a fresh batch, but not this batch's remainder.
    let projections = store
        .read_history_fact_windows(vec![(id.clone(), 2), (id.clone(), 2)], 1, bound + 1)
        .await
        .unwrap();
    assert_eq!(projections.len(), 1);
    let first = projections.into_iter().next().unwrap().unwrap();
    assert_eq!(first.facts, expected[2..3]);
    assert_eq!(first.encoded_bytes, bound);
    assert!(first.omitted.is_empty());
    let shared_bound = expected[..3].iter().map(SessionFact::encoded_len).sum();
    let review = store
        .read_review_facts(id, 0, 64, shared_bound - 1)
        .await
        .unwrap();
    assert_eq!(review.through_seq, 2);
    assert!(review.facts.is_empty());
    assert!(matches!(
        store.read_review_facts(id, 2, 64, bound - 1).await,
        Err(StoreError::ReadRequiresCapacity { minimum_bytes }) if minimum_bytes == bound
    ));
    let missing = SessionId::new("absent-source").unwrap();
    let windows = store
        .read_history_fact_windows(
            vec![(id.clone(), 3), (missing, 0), (id.clone(), 0)],
            64,
            shared_bound,
        )
        .await
        .unwrap();
    let [tail, unavailable, prefix]: [_; 3] = windows.try_into().unwrap();
    let context_only = tail.unwrap();
    assert!(context_only.facts.is_empty() && context_only.omitted.is_empty());
    assert_eq!(context_only.through_seq, 4);
    assert_eq!(context_only.encoded_bytes, expected[3].encoded_len());
    assert!(matches!(unavailable, Err(StoreError::NotFound(_))));
    let prefix = prefix.unwrap();
    assert_eq!((prefix.through_seq, prefix.durable_seq), (2, 4));
    assert!(prefix.omitted.is_empty());
    assert!(prefix.facts.is_empty());

    assert_eq!(
        store.read_facts(id, 2, 64, bound).await.unwrap().facts,
        expected[2..3]
    );
    assert!(matches!(
        store.read_facts(id, 2, 64, bound - 1).await,
        Err(StoreError::ReadRequiresCapacity { minimum_bytes }) if minimum_bytes == bound
    ));
    store
        .inner
        .fact_materializations
        .store(0, Ordering::Relaxed);
    let window = store.read_fact_window(id, 2, 64, bound - 1).await.unwrap();
    assert_eq!(window.facts, expected[3..]);
    assert_eq!(window.omitted.len(), 1);
    assert_eq!(
        (window.omitted[0].seq, window.omitted[0].encoded_bytes),
        (3, bound)
    );
    assert_eq!(store.inner.fact_materializations.load(Ordering::Relaxed), 1);
    let suffix = store.read_fact_suffix(id, 64, bound - 1).await.unwrap();
    assert!(suffix.byte_limited);
    assert_eq!(suffix.facts, expected[3..]);
}

#[tokio::test]
async fn history_can_resolve_a_later_acceptance_in_the_same_frame() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (header, expected) = seed_claim(&store, true, "inline text".repeat(64)).await;
    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let state = session_log::load_live_session_log_state(&db, header.session_id()).unwrap();
    assert!(state.index.segments.is_empty());
    check_read_limits(&store, header.session_id(), &expected).await;
}

#[tokio::test]
async fn later_acceptance_reads_only_the_requested_tail_interval() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (header, expected) = seed_claim(&store, true, "inline".into()).await;
    let id = header.session_id();
    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let damage = |prefix: &[u8]| {
        super::log_tamper::mutate_index_blob(&db, id, |tail, index| {
            let mut raw = session_log::decompress_frame(tail, index.tail.raw_len as usize).unwrap();
            let at = memchr::memmem::find(&raw, prefix).unwrap();
            raw[at + 2] = b'x';
            super::log_tamper::catalog_blob(&session_log::compress_frame(&raw).unwrap(), &index)
        });
    };
    // Fact 3 refers to control 1 after the Facts of the same commit.
    damage(br#"{"k":"f","s":1,"#);
    damage(br#":4,"ms":"#);
    damage(br#"{"k":"c","s":2,"#);
    let limit = MAXIMUM_STORE_FACT_PAGE_BYTES;
    let page = store.read_facts(id, 2, 1, limit).await.unwrap();
    assert_eq!(page.facts, expected[2..3]);
    let mut history = store
        .read_history_fact_windows(vec![(id.clone(), 2)], 1, limit)
        .await
        .unwrap();
    assert_eq!(history.pop().unwrap().unwrap().facts, page.facts);
    damage(br#"{"k":"c","s":1,"#);
    assert!(matches!(
        store.read_facts(id, 2, 1, limit).await,
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn a_physical_tail_acceptance_still_needs_an_indexed_coordinate() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (header, _) = seed_claim(&store, true, "compact".into()).await;
    let id = header.session_id();
    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    super::log_tamper::mutate_index_blob(&db, id, |tail, mut index| {
        assert_eq!(index.tail.controls.len(), 3);
        let raw = session_log::decompress_frame(tail, index.tail.raw_len as usize).unwrap();
        // Keep the physical controls contiguous but move all three past the index.
        let mut text = String::from_utf8(raw).unwrap();
        for seq in 1..=3 {
            text = text.replace(
                &format!(r#""k":"c","s":{seq},"#),
                &format!(r#""k":"c","s":{},"#, seq + 3),
            );
        }
        text = text.replace(r#""accepted_control_seq":1"#, r#""accepted_control_seq":4"#);
        index.tail.facts[2].2 = 4;
        let frame = session_log::compress_frame(text.as_bytes()).unwrap();
        super::log_tamper::catalog_blob(&frame, &index)
    });
    let window = store
        .read_fact_window(id, 2, 1, MAXIMUM_STORE_FACT_PAGE_BYTES)
        .await;
    assert!(
        matches!(window, Err(StoreError::Corrupt(message)) if message.contains("missing canonical control"))
    );
}

#[tokio::test]
async fn sealed_history_reads_begin_at_the_requested_coordinates() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (header, expected) = seed(&store, true).await;
    let id = header.session_id();
    let path = store.inner.root.clone();
    store
        .with_writer(move |db| session_log::seal_all_open_tails(db, &path))
        .await
        .unwrap();
    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let state = session_log::load_live_session_log_state(&db, id).unwrap();
    assert!(state.index.tail.is_empty());
    session_log::PARSED.set(0);
    let facts = session_log::read_facts_admitted(
        &mut session_log::FactReader::new(root.path(), &db),
        id,
        state.view(),
        &mut crate::session_index_pages::PagedIndexCache::default(),
        [4],
    )
    .unwrap();
    assert_eq!(facts, expected[3..]);
    assert_eq!(session_log::PARSED.get(), 1);
    let mut reader = session_log::ControlReader::new(root.path(), &db, id);
    let last = reader
        .locate(
            state.view(),
            state.control_seq,
            MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .unwrap();
    let (page, _) = reader.read_page(state.view(), &[last]).unwrap();
    assert_eq!(page[0].seq(), state.control_seq);
    assert_eq!(session_log::PARSED.get(), 2);
    assert_eq!(
        reader
            .read(
                state.view(),
                state.control_seq,
                MAXIMUM_STORE_FACT_PAGE_BYTES
            )
            .unwrap(),
        page[0]
    );
    assert_eq!(session_log::PARSED.get(), 3);
}

#[tokio::test]
async fn sparse_fact_selection_respects_the_physical_frame_order() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (header, expected) = seed(&store, false).await;
    let id = header.session_id();
    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let mut state = session_log::load_live_session_log_state(&db, id).unwrap();
    let read = |state: &session_log::SessionLogState| {
        session_log::read_facts_admitted(
            &mut session_log::FactReader::new(root.path(), &db),
            id,
            state.view(),
            &mut crate::session_index_pages::PagedIndexCache::default(),
            [1, 3],
        )
    };
    assert_eq!(
        read(&state).unwrap(),
        [expected[0].clone(), expected[2].clone()]
    );
    let Some(session_log::TailFrame::Stored(frame)) = &state.tail_frame else {
        panic!("missing durable tail")
    };
    let raw = session_log::decompress_frame(frame, state.index.tail.raw_len as usize).unwrap();
    let reordered: Vec<u8> = raw
        .split_inclusive(|b| *b == b'\n')
        .rev()
        .flatten()
        .copied()
        .collect();
    state.tail_frame = Some(session_log::TailFrame::Stored(
        session_log::compress_frame(&reordered).unwrap(),
    ));
    assert!(matches!(read(&state), Err(StoreError::Corrupt(_))));
}

#[tokio::test]
async fn queued_claims_store_one_body_and_preserve_every_logical_reader() {
    for together in [false, true] {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        let (header, expected) = seed(&store, together).await;
        let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        let (facts, controls) = load_raw_records(root.path(), &db, header.session_id());
        assert!(facts[2].json.len() < 512);
        assert!(!facts[2].json.contains("content") && !facts[2].json.contains("source"));
        assert_eq!(facts[2].acceptance, 1);
        assert_eq!(facts[2].logical_bytes as usize, expected[2].encoded_len());
        let length = controls[0].encoded_bytes as usize;
        let canonical = controls[0].json.as_str();
        assert_eq!(canonical.matches("ONE_COPY_BODY:").count(), 1);
        let total_copies: usize = facts
            .iter()
            .map(|f| f.json.matches("ONE_COPY_BODY:").count())
            .sum::<usize>()
            + controls
                .iter()
                .map(|c| c.json.matches("ONE_COPY_BODY:").count())
                .sum::<usize>();
        assert_eq!(total_copies, 1);
        let sqlite_bytes: i64 = db
            .query_row(
                "SELECT length(log_blob) FROM sessions WHERE session_id = ?1",
                [header.session_id().as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            usize::try_from(sqlite_bytes).unwrap() < length / 2,
            "compressed stream + index must stay compact: {sqlite_bytes} vs {length}"
        );
        let page = store
            .read_controls(header.session_id(), 0, 1, length)
            .await
            .unwrap();
        assert_eq!(serde_json::to_string(&page.records[0]).unwrap(), canonical);
        assert!(
            matches!(store.read_controls(header.session_id(), 0, 1, length - 1).await,
            Err(StoreError::ReadRequiresCapacity {minimum_bytes}) if minimum_bytes == length)
        );
        assert_eq!(facts[3].acceptance, 0);
        assert!(facts[3].json.contains("inline context"));
        drop(db);
        check_reads(&store, header.session_id(), &expected).await;
        let id = header.session_id().clone();
        let root_path = root.path().to_path_buf();
        let point = store
            .with_reader(move |db| session_log::read_fact_at(&root_path, db, &id, 3))
            .await
            .unwrap();
        assert_eq!(point, expected[2]);
        drop(store);
        SqliteStore::verify(root.path()).unwrap();
        SqliteStore::rebuild_reference_index(root.path()).unwrap();
        let reopened = SqliteStore::open(root.path()).unwrap();
        check_reads(&reopened, header.session_id(), &expected).await;
    }
}

async fn finish(store: &SqliteStore, header: &SessionHeader) -> PurgeRequest {
    let turn = TurnId::new("turn").unwrap();
    let step = SessionFact::new(
        5,
        3,
        SessionFactBody::StepEnded {
            turn_id: turn.clone(),
            step_id: StepId::new("step").unwrap(),
            outcome: StepOutcome::Completed,
        },
    )
    .unwrap();
    let terminal = SessionFact::new(
        6,
        3,
        SessionFactBody::TurnTerminal {
            turn_id: turn.clone(),
            outcome: TurnOutcome::Completed,
            result: None,
        },
    )
    .unwrap();
    store
        .commit_agent(commit(AtomicSessionAppend {
            session_id: header.session_id().clone(),
            header: None,
            expected_fact_seq: 4,
            expected_control_seq: 3,
            facts: vec![Arc::new(step), Arc::new(terminal)],
            controls: vec![
                AgentControlRecord::new(
                    4,
                    3,
                    AgentControlRecordBody::ActivationSettled {
                        activation_id: ActivationId::new("activation").unwrap(),
                        outcome: ActivationOutcome::Completed { result: None },
                    },
                )
                .unwrap(),
                AgentControlRecord::new(
                    5,
                    3,
                    AgentControlRecordBody::TurnBoundaryRecorded {
                        turn_id: turn,
                        terminal_fact_seq: 6,
                    },
                )
                .unwrap(),
            ],
        }))
        .await
        .unwrap();
    PurgeRequest {
        operation_id: MaintenanceOperationId::new("purge-claims").unwrap(),
        targets: vec![PurgeTarget {
            session_id: header.session_id().clone(),
            header_sha256: header.fingerprint().to_owned(),
            fact_seq: 6,
            control_seq: 5,
        }],
    }
}

#[tokio::test]
async fn normalized_claim_coverage_survives_purge_and_reopen() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (header, _) = seed(&store, true).await;
    let request = finish(&store, &header).await;
    store.begin_purge(request.clone()).await.unwrap().unwrap();
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(
        store
            .purge_batch(request.operation_id.as_str())
            .await
            .unwrap()
            .complete
    );
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
}

#[tokio::test]
async fn normalized_claim_preserves_selected_fork_history_after_reopen() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (header, expected) = seed(&store, true).await;
    finish(&store, &header).await;
    let point = ForkPoint::through(&TurnId::new("turn").unwrap());
    let boundary = store
        .resolve_fork_boundary(
            header.session_id(),
            &point,
            ForkTurnSelection::Last(std::num::NonZeroU64::MIN),
        )
        .await
        .unwrap();
    let facts = store
        .read_facts(header.session_id(), 0, 64, MAXIMUM_STORE_FACT_PAGE_BYTES)
        .await
        .unwrap()
        .facts;
    assert_eq!(boundary.resolved_fact_seq, facts.last().unwrap().seq());
    let child = header
        .forked_independent(
            SessionId::new("selected-fork").unwrap(),
            4,
            HistoryOrigin {
                parent_session_id: header.session_id().clone(),
                parent_header_fingerprint: header.fingerprint().to_owned(),
                point,
                resolved_after_seq: boundary.resolved_after_seq,
                resolved_fact_seq: boundary.resolved_fact_seq,
                resolved_control_seq: boundary.resolved_control_seq,
                requested_turns: ForkTurnSelection::Last(std::num::NonZeroU64::MIN),
                effective_turns: boundary.effective_turns,
            },
        )
        .unwrap();
    store
        .commit_agent(commit(AtomicSessionAppend {
            session_id: child.session_id().clone(),
            header: Some(child.clone()),
            expected_fact_seq: 0,
            expected_control_seq: 0,
            facts: vec![Arc::new(test_fact(1))],
            controls: vec![],
        }))
        .await
        .unwrap();
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    let child = store.header(child.session_id()).await.unwrap();
    let inherited = rsi_agent_store_protocol::capture_inherited_intervals(&store, &child)
        .await
        .unwrap();
    assert_eq!(inherited.len(), 1);
    let interval = &inherited[0];
    assert_eq!(interval.parent, header);
    let origin = interval.source.history_origin().unwrap();
    let page = store
        .read_facts(
            &origin.parent_session_id,
            origin.resolved_after_seq,
            64,
            MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(page.facts, facts);
    assert_eq!(page.facts[2], expected[2]);
    assert_eq!(page.facts.last().unwrap().seq(), origin.resolved_fact_seq);
}

#[tokio::test]
async fn normalized_claim_rejects_broken_references_and_false_byte_projections() {
    for case in 0..10_u8 {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        let (header, _) = seed(&store, true).await;
        let id = header.session_id();
        drop(store);
        let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        let (mut facts, mut controls) = load_raw_records(root.path(), &db, id);
        match case {
            0 => facts[2].acceptance = 2,
            1 => facts[2].logical_bytes -= 1,
            2 => {
                let mut f3: serde_json::Value = serde_json::from_str(&facts[2].json).unwrap();
                f3["accepted_control_seq"] = serde_json::json!(2);
                facts[2].json = serde_json::to_string(&f3).unwrap();
            }
            3 => {
                controls.remove(0);
            }
            4 => controls[0].json = "\0".repeat(controls[0].json.len()),
            5 => facts[2].logical_bytes = 1, // shorter than the envelope
            6 => {
                let mut c1: serde_json::Value = serde_json::from_str(&controls[0].json).unwrap();
                c1["wake_required"] = serde_json::json!(false);
                controls[0].replace_json(serde_json::to_string(&c1).unwrap());
            }
            8 => facts[2].logical_bytes += 1,
            _ => {} // Damage the segment metadata after rebuilding the frames.
        }
        rewrite_raw_records(root.path(), &db, id, true, facts, controls);
        if case == 7 {
            // A zero length is only representable in the untrusted wire index.
            super::log_tamper::mutate_index_blob(&db, id, |tail, index| {
                assert!(tail.is_empty());
                let mut raw = serde_json::to_value(index).unwrap();
                raw["segments"][2]["facts"][0][0] = 0.into();
                let mut blob = Vec::new();
                session_log::append_log_index(&mut blob, &serde_json::to_vec(&raw).unwrap())
                    .unwrap();
                blob
            });
        } else if case == 9 {
            mutate_index(&db, id, |idx| {
                for seg in &mut idx.segments {
                    if seg.first_control_seq == 1 {
                        seg.raw_len += 1;
                    }
                }
            });
        }
        drop(db);
        assert!(
            matches!(
                SqliteStore::verify(root.path()),
                Err(StoreError::Corrupt(_))
            ),
            "case {case}"
        );
        let store = SqliteStore::open(root.path()).unwrap();
        let page = store
            .read_facts(id, 0, 64, MAXIMUM_STORE_FACT_PAGE_BYTES)
            .await;
        if case == 6 {
            // Routing is execution state; changing it does not change the claimed payload.
            assert_eq!(page.unwrap().facts.len(), 4);
            assert!(
                matches!(store.prepare_session(id).await, Err(StoreError::Corrupt(_))),
                "prepared case {case}"
            );
        } else {
            assert!(matches!(page, Err(StoreError::Corrupt(_))), "case {case}");
        }
    }
}

#[tokio::test]
async fn cold_verification_rejects_a_claim_pointing_to_activation_start() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (header, _) = seed(&store, true).await;
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    mutate_index(&db, header.session_id(), |index| {
        let entry = &mut index.settled_messages[0];
        assert_eq!(entry.settled_control_seq, 3);
        entry.settled_control_seq = 2;
    });
    drop(db);
    let result = SqliteStore::verify(root.path());
    assert!(
        matches!(result, Err(StoreError::Corrupt(_))),
        "claim settlement: {result:?}"
    );
}
