use super::*;
use crate::session_index_pages::TestSpillThresholdGuard;
use crate::session_log::{session_checkpoint_path, session_digest_hex, session_log_path};
use rsi_agent_session_protocol::{
    EffectId, EvidenceUnavailable, ForkPoint, ForkTurnSelection, ModelPurpose, RequestEvidence,
    ToolOrigin, TurnOutcome,
};
use rsi_agent_store_protocol::{
    MaintenanceOperationId, PurgeRequest, PurgeTarget, StoreMaintenance as _,
};
use rsi_ai_protocol::{AiCapability, PreparedCallSnapshot, RetryPolicy};
use rsi_tools_protocol::{ToolContent, ToolProgramRole, ToolResult, ToolResultIdentity};
use std::sync::atomic::Ordering;

#[test]
fn exclusive_recovery_drains_only_superseded_checkpoint_generations() {
    let root = tempfile::tempdir().unwrap();
    let mut db = Connection::open_in_memory().unwrap();
    crate::validation::initialize_or_validate_schema(&mut db, true).unwrap();
    let session = SessionId::new("retired-files").unwrap();
    db.execute(
        "INSERT INTO store_records (record_key, payload) VALUES ('po:purge', ?1)",
        [serde_json::json!({"req": "{}", "loc": "[]", "sha": "0".repeat(64), "c": 0, "dr": 0, "db": 0}).to_string()],
    )
    .unwrap();
    let enqueue = |generation: u64, operation: Option<&str>| {
        db.execute(
            "INSERT INTO store_records (record_key, payload) VALUES (?1, ?2)",
            params![
                format!("fr:{}\x01{generation:016x}", session.as_str()),
                operation.unwrap_or(""),
            ],
        )
    };
    enqueue(0, Some("purge")).unwrap();
    enqueue(1, None).unwrap();
    enqueue(2, None).unwrap();
    let log = session_log_path(root.path(), &session);
    let first = session_checkpoint_path(root.path(), &session, 1);
    let second = session_checkpoint_path(root.path(), &session, 2);
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, b"purge owns this file").unwrap();
    std::fs::write(&first, b"superseded").unwrap();
    std::fs::create_dir(&second).unwrap();

    assert!(crate::session_log::drain_null_operation_reclamations(&db, root.path()).is_err());
    assert_eq!(
        crate::session_log::pending_reclamations(&db, None)
            .unwrap()
            .len(),
        2
    );
    std::fs::remove_dir(&second).unwrap();
    assert_eq!(
        crate::session_log::drain_null_operation_reclamations(&db, root.path()).unwrap(),
        2
    );
    assert!(!first.exists());
    assert!(log.exists());
    assert_eq!(
        crate::session_log::pending_reclamations(&db, Some("purge")).unwrap(),
        [(session, 0)]
    );
}

fn large_tool_result_fact(seq: u64, turn_id: &TurnId, effect: &str, bytes: usize) -> SessionFact {
    SessionFact::new(
        seq,
        seq,
        SessionFactBody::ToolResult {
            turn_id: turn_id.clone(),
            effect_id: EffectId::new(effect).unwrap(),
            identity: ToolResultIdentity::new(
                "owner",
                effect,
                format!("call-{effect}"),
                "a".repeat(64),
            )
            .unwrap(),
            result: ToolResult {
                content: vec![ToolContent::Text {
                    text: "z".repeat(bytes),
                }],
                value: serde_json::Value::Null,
                spills: Vec::new(),
                is_error: false,
                metadata: None,
                concludes_turn: false,
                enforcement: Vec::new(),
                additional_contexts: Vec::new(),
            },
            conclusion: None,
        },
    )
    .unwrap()
}

fn tool_intent_fact(seq: u64, turn_id: &TurnId, effect: &str) -> SessionFact {
    SessionFact::new(
        seq,
        seq,
        SessionFactBody::ToolIntent {
            turn_id: turn_id.clone(),
            effect_id: EffectId::new(effect).unwrap(),
            origin: ToolOrigin::Model {
                effect_id: EffectId::new("model-0").unwrap(),
            },
            program_role: ToolProgramRole::Unavailable,
            identity: ToolResultIdentity::new(
                "owner",
                effect,
                format!("call-{effect}"),
                "a".repeat(64),
            )
            .unwrap(),
            name: "echo".into(),
            arguments: serde_json::json!({}),
            approval: None,
            parallel_safe: true,
        },
    )
    .unwrap()
}

/// R4 + R5: Multi-session `commit_agent` rollback cleans up uncommitted sealed `.log.zst` bytes
/// so offline `SqliteStore::verify` succeeds without manual intervention, and crash-orphaned
/// `.intent` files reconcile excess uncommitted bytes while rejecting truncated committed prefixes.
#[tokio::test]
async fn rollback_and_crash_intents_reconcile_uncommitted_log_bytes_without_masking_truncation() {
    let root = private_tempdir();
    let header_a = test_header("rollback-session-a");
    let header_b = test_child_header(&header_a, "rollback-session-b");
    let id_a = header_a.session_id().clone();
    let id_b = header_b.session_id().clone();
    let turn_a = TurnId::new("turn-1").unwrap();

    // 1. Multi-session commit within one Agent tree where Session A seals > 32 KiB (creating a
    //    `.log.zst` file at `prev_log_bytes == 0`) and Session B fails after Session A extended its log!
    {
        let store = SqliteStore::open(root.path()).unwrap();
        let err = store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![
                    AtomicSessionAppend {
                        session_id: id_a.clone(),
                        expected_fact_seq: 0,
                        expected_control_seq: 0,
                        header: Some(header_a.clone()),
                        facts: vec![
                            test_fact(1).into(),
                            large_tool_result_fact(2, &turn_a, "eff-1", 40 * 1024).into(),
                        ],
                        controls: Vec::new(),
                    },
                    AtomicSessionAppend {
                        session_id: id_b.clone(),
                        expected_fact_seq: 99, // forces failure after Session A extended its log
                        expected_control_seq: 0,
                        header: None,
                        facts: vec![test_fact(100).into()],
                        controls: Vec::new(),
                    },
                ],
                required_active_activations: Vec::new(),
                quiescent_descendants_of: None,
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err, StoreError::Conflict { .. } | StoreError::NotFound(_)),
            "unexpected commit_agent error: {err:?}"
        );
    }
    assert!(
        !session_log_path(root.path(), &id_a).exists(),
        "rollback at prev_log_bytes == 0 must remove the uncommitted .log.zst file"
    );
    SqliteStore::verify(root.path()).unwrap();

    // 2. Commit valid sealed history for Session A, then fail a second multi-session commit that
    //    extends Session A's `.log.zst` past its committed watermark.
    let committed_len = {
        let store = SqliteStore::open(root.path()).unwrap();
        store
            .append(AppendBatch {
                session_id: id_a.clone(),
                expected_seq: 0,
                header: Some(header_a.clone()),
                facts: vec![
                    test_fact(1).into(),
                    large_tool_result_fact(2, &turn_a, "eff-1", 40 * 1024).into(),
                ],
            })
            .await
            .unwrap();
        store
            .append(AppendBatch {
                session_id: id_b.clone(),
                expected_seq: 0,
                header: Some(header_b.clone()),
                facts: vec![test_fact(1).into()],
            })
            .await
            .unwrap();
        let len = std::fs::metadata(session_log_path(root.path(), &id_a))
            .unwrap()
            .len();
        assert!(len > 0);
        let _ = store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![
                    AtomicSessionAppend {
                        session_id: id_a.clone(),
                        expected_fact_seq: 2,
                        expected_control_seq: 0,
                        header: None,
                        facts: vec![large_tool_result_fact(3, &turn_a, "eff-2", 40 * 1024).into()],
                        controls: Vec::new(),
                    },
                    AtomicSessionAppend {
                        session_id: id_b.clone(),
                        expected_fact_seq: 5,
                        expected_control_seq: 0,
                        header: None,
                        facts: vec![test_fact(6).into()],
                        controls: Vec::new(),
                    },
                ],
                required_active_activations: Vec::new(),
                quiescent_descendants_of: None,
            })
            .await
            .unwrap_err();
        len
    };
    assert_eq!(
        std::fs::metadata(session_log_path(root.path(), &id_a))
            .unwrap()
            .len(),
        committed_len,
        "rollback must truncate Session A back to its committed watermark"
    );
    SqliteStore::verify(root.path()).unwrap();

    // 3. Simulate a hard crash between `.log.zst` extension and SQLite commit (leaving `.intent` +
    //    trailing uncommitted bytes): `SqliteStore::verify` reconciles and succeeds!
    let digest = session_digest_hex(&id_a);
    let staging_dir = root.path().join("sessions").join("staging");
    std::fs::create_dir_all(&staging_dir).unwrap();
    let intent_path = staging_dir.join(format!("{digest}.intent"));
    {
        #[cfg(windows)]
        let mut f = crate::filesystem::private_file(&intent_path, true).unwrap();
        #[cfg(not(windows))]
        let mut f = std::fs::File::create(&intent_path).unwrap();
        f.write_all(id_a.as_str().as_bytes()).unwrap();
    }
    {
        let mut log_f = std::fs::OpenOptions::new()
            .append(true)
            .open(session_log_path(root.path(), &id_a))
            .unwrap();
        log_f.write_all(b"uncommitted-crash-suffix").unwrap();
    }
    SqliteStore::verify(root.path()).unwrap();
    assert!(!intent_path.exists());
    assert_eq!(
        std::fs::metadata(session_log_path(root.path(), &id_a))
            .unwrap()
            .len(),
        committed_len
    );

    // A crash before publishing the next intent leaves the committed prefix untouched.
    let temporary = staging_dir.join("intent.tmp");
    {
        #[cfg(windows)]
        let mut file = crate::filesystem::private_file(&temporary, true).unwrap();
        #[cfg(not(windows))]
        let mut file = std::fs::File::create(&temporary).unwrap();
        file.write_all(b"incomplete").unwrap();
    }
    SqliteStore::verify(root.path()).unwrap();
    assert!(!temporary.exists());
    assert_eq!(
        std::fs::metadata(session_log_path(root.path(), &id_a))
            .unwrap()
            .len(),
        committed_len
    );

    // 4. Missing bytes inside the committed prefix still fail closed even when `.intent` exists!
    {
        #[cfg(windows)]
        let mut f = crate::filesystem::private_file(&intent_path, true).unwrap();
        #[cfg(not(windows))]
        let mut f = std::fs::File::create(&intent_path).unwrap();
        f.write_all(id_a.as_str().as_bytes()).unwrap();
    }
    std::fs::OpenOptions::new()
        .write(true)
        .open(session_log_path(root.path(), &id_a))
        .unwrap()
        .set_len(committed_len - 8)
        .unwrap();
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn spilling_keeps_current_turn_requests_and_feedback_suffix() {
    use crate::session_index_pages::{append_session_index, decode_index_page};
    use crate::session_log::SessionIndex;

    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "spill-selection").await;
    store
        .with_writer(move |db| {
            let mut index: SessionIndex = serde_json::from_value(serde_json::json!({
                "segments": [{"byte_offset": 1, "byte_len": 12, "raw_len": 20,
                    "first_fact_seq": 0, "first_control_seq": 1, "controls": [[0,10],[0,10]]}],
                "turns": [{"turn_id":"present","accepted_seq":1}],
                "domain_requests": {
                    "live":{"control_seq":1,"control_bytes":10,"source_turn_id":"present"},
                    "retired":{"control_seq":1,"control_bytes":10,"source_turn_id":"gone"},
                    "unbound":{"control_seq":2,"control_bytes":10},
                    "future":{"control_seq":3,"control_bytes":10}
                },
                "message_feedback":{"1":[1,3],"2":[2],"3":[3]}
            }))
            .unwrap();
            // Cross the production spill threshold with ordinary queue identities.
            index.queue_mutations = (0..8000)
                .map(|i| (format!("queue-mutation-{i}"), 1))
                .collect();
            index.queue_mutations.insert("pending".into(), 3);
            let mut log = Vec::new();
            append_session_index(db, &id, &mut index, &mut log)?;
            let (tail, hot) = crate::catalog_records::decode_log_blob(&log)?;
            assert!(tail.is_none());
            assert_eq!(crate::session_log::decode_session_index(hot)?, index);
            let bytes: Vec<u8> = db
                .query_row(
                    "SELECT page_blob FROM session_index_pages WHERE session_id=?1 AND page_seq=0",
                    [id.as_str()],
                    |row| row.get(0),
                )
                .unwrap();
            let (_bounds, page) = decode_index_page(&bytes)?;
            assert_eq!(page.queue_mutations.len(), 8000);
            assert_eq!(
                index.queue_mutations,
                BTreeMap::from([("pending".into(), 3)])
            );
            assert_eq!(
                page.domain_requests
                    .keys()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                ["retired", "unbound"]
            );
            assert_eq!(
                index
                    .domain_requests
                    .keys()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                ["future", "live"]
            );
            assert_eq!(
                page.message_feedback,
                BTreeMap::from([(1, vec![1]), (2, vec![2])])
            );
            assert_eq!(
                index.message_feedback,
                BTreeMap::from([(1, vec![3]), (3, vec![3])])
            );
            Ok(())
        })
        .await
        .unwrap();
}

/// R6 + S10: Paged `session_index_pages` spills historical metadata cleanly, keeps `sessions.session_index`
/// bounded across reopen/verify/fork, and `ForkTurnSelection::None` resolves without replaying history.
#[tokio::test]
async fn paged_session_index_spills_cleanly_across_reopen_and_none_fork_skips_turn_scan() {
    use rusqlite::trace::{TraceEvent, TraceEventCodes};
    static SPILL_ACTIVATION_LOOKUPS: AtomicU64 = AtomicU64::new(0);
    let root = private_tempdir();
    let header = test_header("paged-index-session");
    let id = header.session_id().clone();
    {
        let _spill_guard = TestSpillThresholdGuard::enter(id.as_str(), 2048);
        let store = SqliteStore::open(root.path()).unwrap();
        store
            .with_writer(|connection| {
                connection
                    .trace_v2(
                        TraceEventCodes::SQLITE_TRACE_STMT,
                        Some(|event: TraceEvent<'_>| {
                            if let TraceEvent::Stmt(_, sql) = event
                                && sql.trim_start().starts_with("SELECT")
                                && sql.contains("FROM store_records WHERE record_key = ?1")
                            {
                                SPILL_ACTIVATION_LOOKUPS.fetch_add(1, Ordering::Relaxed);
                            }
                        }),
                    )
                    .unwrap();
                Ok(())
            })
            .await
            .unwrap();
        let mut expected_seq = 0_u64;
        for turn_idx in 1..=24_u64 {
            let turn_id = TurnId::new(format!("turn-{turn_idx}")).unwrap();
            let accepted = SessionFact::new(
                expected_seq + 1,
                turn_idx * 10,
                SessionFactBody::TurnAccepted {
                    reasoning_effort: None,
                    turn_id: turn_id.clone(),
                    text: format!("prompt {turn_idx}"),
                    model: None,
                    sandbox: SandboxMode::WorkspaceWrite,
                    require_approval: false,
                },
            )
            .unwrap();
            let tool = large_tool_result_fact(
                expected_seq + 2,
                &turn_id,
                &format!("eff-{turn_idx}"),
                36 * 1024,
            );
            let terminal = SessionFact::new(
                expected_seq + 3,
                turn_idx * 10 + 1,
                SessionFactBody::TurnTerminal {
                    turn_id: turn_id.clone(),
                    outcome: TurnOutcome::Completed,
                    result: None,
                },
            )
            .unwrap();
            rsi_agent_testkit::append_history_fixture(
                &store,
                AppendBatch {
                    session_id: id.clone(),
                    expected_seq,
                    header: (expected_seq == 0).then(|| header.clone()),
                    facts: vec![accepted.into(), tool.into(), terminal.into()],
                },
            )
            .await
            .unwrap();
            expected_seq += 3;
        }
        let spilled_pages: i64 = store
            .test_catalog()
            .readers
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .1
            .query_row(
                "SELECT COUNT(*) FROM session_index_pages WHERE session_id = ?1",
                [id.as_str()],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            spilled_pages >= 2,
            "expected historical index entries to spill into session_index_pages, got {spilled_pages}"
        );
        assert_eq!(
            SPILL_ACTIVATION_LOOKUPS.load(Ordering::Relaxed),
            0,
            "{spilled_pages} pages of history without activation controls"
        );
    }

    SqliteStore::verify(root.path()).unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    {
        static LOG_READS: AtomicU64 = AtomicU64::new(0);
        static PAGE_SCANS: AtomicU64 = AtomicU64::new(0);
        let mut connection = Connection::open_with_flags(
            root.path().join("sessions.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        connection
            .trace_v2(
                TraceEventCodes::SQLITE_TRACE_PROFILE,
                Some(|event: TraceEvent<'_>| {
                    if let TraceEvent::Profile(statement, _) = event {
                        let sql = statement.sql();
                        if sql.contains("THEN log_blob END") {
                            LOG_READS.fetch_add(1, Ordering::Relaxed);
                        } else if sql.contains("FROM session_index_pages")
                            && sql.contains("ORDER BY page_seq")
                        {
                            PAGE_SCANS.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }),
            )
            .unwrap();
        crate::reference_index::validate_all(root.path(), &connection).unwrap();
        assert_eq!(
            (
                LOG_READS.load(Ordering::Relaxed),
                PAGE_SCANS.load(Ordering::Relaxed)
            ),
            (1, 1)
        );
    }
    let first_page = store
        .read_facts(
            &id,
            0,
            6,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(first_page.facts.len(), 6);
    for (offset, fact) in first_page.facts.iter().enumerate() {
        assert_eq!(fact.seq(), offset as u64 + 1);
        assert_eq!(
            fact.body().turn_id().unwrap().as_str(),
            format!("turn-{}", offset / 3 + 1)
        );
    }

    // S10: ForkTurnSelection::None resolves the invoking spilled turn with zero Fact decodes.
    store.inner.fact_materializations.store(0, Ordering::SeqCst);
    let boundary = store
        .resolve_fork_boundary(
            &id,
            &ForkPoint::through(&TurnId::new("turn-3").unwrap()),
            ForkTurnSelection::None,
        )
        .await
        .unwrap();
    assert_eq!(boundary.effective_turns, 0);
    assert_eq!(boundary.resolved_fact_seq, 0);
    assert_eq!(store.inner.fact_materializations.load(Ordering::SeqCst), 0);

    // A one-row read ending on an index-page boundary needs only the selected page.
    let end = {
        let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        let state = crate::session_log::load_any_session_log_state(&db, &id).unwrap();
        state.index.page_bounds.iter().find(|b| b.0 > 0).unwrap().1
    };
    static POINT_LOOKUPS: AtomicU64 = AtomicU64::new(0);
    static RANGE_SCANS: AtomicU64 = AtomicU64::new(0);
    trace_readers(
        &store,
        TraceEventCodes::SQLITE_TRACE_ROW,
        Some(|event| {
            if let TraceEvent::Row(statement) = event
                && statement.sql().contains("FROM session_index_pages")
            {
                if statement.sql().contains("ORDER BY page_seq") {
                    RANGE_SCANS.fetch_add(1, Ordering::Relaxed);
                } else {
                    POINT_LOOKUPS.fetch_add(1, Ordering::Relaxed);
                }
            }
        }),
    );
    let bytes = rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES;
    assert_eq!(
        store.read_facts(&id, 0, 1, bytes).await.unwrap().facts[0].seq(),
        1
    );
    let first_forward = POINT_LOOKUPS.swap(0, Ordering::Relaxed);
    assert_eq!(
        store
            .read_fact_window(&id, 0, 1, bytes)
            .await
            .unwrap()
            .through_seq,
        1
    );
    let first_window = POINT_LOOKUPS.swap(0, Ordering::Relaxed);
    assert_eq!([first_forward, first_window], [1, 1]);
    assert_eq!(
        store
            .read_facts(&id, end - 1, 1, bytes)
            .await
            .unwrap()
            .facts[0]
            .seq(),
        end
    );
    let forward = POINT_LOOKUPS.swap(0, Ordering::Relaxed);
    assert_eq!(
        store
            .read_fact_window(&id, end - 1, 1, bytes)
            .await
            .unwrap()
            .through_seq,
        end
    );
    let window = POINT_LOOKUPS.swap(0, Ordering::Relaxed);
    assert_eq!(
        store
            .read_facts_before(&id, end + 2, 1, bytes)
            .await
            .unwrap()
            .facts[0]
            .seq(),
        end + 1
    );
    let backward = POINT_LOOKUPS.load(Ordering::Relaxed);
    assert_eq!(RANGE_SCANS.load(Ordering::Relaxed), 0);
    assert_eq!([forward, window, backward], [2, 2, 1]);

    POINT_LOOKUPS.store(0, Ordering::Relaxed);
    {
        use crate::session_index_pages::{
            PagedIndexCache, visit_fact_metas_backward, visit_fact_metas_forward,
        };
        use std::ops::ControlFlow;
        let readers = store.test_catalog().readers.lock().unwrap();
        let db = &readers.last().unwrap().1;
        let state = crate::session_log::load_any_session_log_state(db, &id).unwrap();
        let mut pages = PagedIndexCache::default();
        let (last, _) = pages.locate_fact(db, &id, &state.index, end).unwrap();
        let mut seen = Vec::new();
        visit_fact_metas_forward(db, &id, &state.index, &mut pages, end, end, |seq, meta| {
            seen.push((seq, meta));
            Ok(ControlFlow::Continue(()))
        })
        .unwrap();
        visit_fact_metas_backward(db, &id, &state.index, &mut pages, end, |seq, meta| {
            seen.push((seq, meta));
            Ok(ControlFlow::Break(()))
        })
        .unwrap();
        assert_eq!(seen, [(end, last); 2]);
    }
    assert_eq!(
        POINT_LOOKUPS.load(Ordering::Relaxed),
        1,
        "reuse the decoded page for both cursors"
    );

    check_paged_forks(&store, &id).await;
    check_spilled_terminal(&store, &id);
}

async fn check_paged_forks(store: &SqliteStore, id: &SessionId) {
    use rusqlite::trace::{TraceEvent, TraceEventCodes};

    store.inner.fact_materializations.store(0, Ordering::SeqCst);
    static FORK_SCANS: AtomicU64 = AtomicU64::new(0);
    store
        .inner
        .validation_reader()
        .unwrap()
        .as_mut()
        .unwrap()
        .trace_v2(
            TraceEventCodes::SQLITE_TRACE_STMT,
            Some(|event: TraceEvent<'_>| {
                if let TraceEvent::Stmt(_, sql) = event
                    && sql.contains("FROM session_index_pages")
                {
                    FORK_SCANS.fetch_add(1, Ordering::Relaxed);
                }
            }),
        )
        .unwrap();
    let latest = TurnId::new("turn-24").unwrap();
    for (point, n, end, scans) in [
        (ForkPoint::through(&latest), 1, 72, 0),
        (ForkPoint::before(&latest), 1, 69, 0),
        (ForkPoint::through(&latest), 3, 72, 0),
        (ForkPoint::through(&latest), 24, 72, 1),
        (ForkPoint::through(&TurnId::new("turn-3").unwrap()), 1, 9, 1),
    ] {
        let selection = ForkTurnSelection::Last(std::num::NonZeroU64::new(n).unwrap());
        let boundary = store
            .resolve_fork_boundary(id, &point, selection)
            .await
            .unwrap();
        assert_eq!(boundary.effective_turns, n);
        assert_eq!(boundary.resolved_fact_seq, end);
        assert_eq!(boundary.resolved_control_seq, end / 3);
        assert_eq!(boundary.resolved_after_seq, end - 3 * n);
        assert_eq!(
            FORK_SCANS.swap(0, Ordering::Relaxed),
            scans,
            "{point:?} Last({n})"
        );
    }
    assert_eq!(store.inner.fact_materializations.load(Ordering::SeqCst), 0);

    // An earlier hot Turn contributes a Fact inside the selected interval.
    // Its global ordinal includes the spilled prefix.
    let selected = TurnId::new("turn-74").unwrap();
    let intervening = SessionFact::new(
        75,
        251,
        SessionFactBody::ModelStarted {
            turn_id: TurnId::new("turn-73").unwrap(),
            effect_id: EffectId::new("intervening").unwrap(),
        },
    )
    .unwrap();
    let terminal = SessionFact::new(
        76,
        252,
        SessionFactBody::TurnTerminal {
            turn_id: selected.clone(),
            outcome: TurnOutcome::Completed,
            result: None,
        },
    )
    .unwrap();
    rsi_agent_testkit::append_history_fixture(
        store,
        AppendBatch {
            session_id: id.clone(),
            expected_seq: 72,
            header: None,
            facts: vec![
                test_fact(73).into(),
                test_fact(74).into(),
                intervening.into(),
                terminal.into(),
            ],
        },
    )
    .await
    .unwrap();
    let result = store
        .resolve_fork_boundary(
            id,
            &ForkPoint::through(&selected),
            ForkTurnSelection::Last(std::num::NonZeroU64::MIN),
        )
        .await;
    assert!(matches!(result, Err(StoreError::Invalid(message)) if message.contains("balanced")));
    assert_eq!(FORK_SCANS.load(Ordering::Relaxed), 0);
}

// Move one Turn without changing the merged contents. The page now claims
// a Turn that finishes after the last Fact and control it covers.
fn check_spilled_terminal(store: &SqliteStore, id: &SessionId) {
    use crate::session_index_pages::{
        decode_index_page, encode_index_page, load_merged_session_index,
    };
    let mut writer = store.test_catalog().writer.lock().unwrap();
    let db = writer.connection.as_mut().unwrap().transaction().unwrap();
    let mut hot = crate::session_log::load_any_session_log_state(&db, id)
        .unwrap()
        .index;
    let last = i64::try_from(hot.page_count - 1).unwrap();
    let blob: Vec<u8> = db
        .query_row(
            "SELECT page_blob FROM session_index_pages WHERE session_id=?1 AND page_seq=?2",
            params![id.as_str(), last],
            |r| r.get(0),
        )
        .unwrap();
    let (bounds, mut page) = decode_index_page(&blob).unwrap();
    page.turns.push(hot.turns.remove(0));
    hot.first_turn_ord += 1;
    db.execute(
        "UPDATE session_index_pages SET page_blob=?3 WHERE session_id=?1 AND page_seq=?2",
        params![id.as_str(), last, encode_index_page(bounds, &page).unwrap()],
    )
    .unwrap();
    assert!(
        matches!(load_merged_session_index(&db, id, hot), Err(StoreError::Corrupt(message)) if message.contains("page boundary"))
    );
}

/// R7: `backup_closed_store` produces a complete verifiable Store copy including `.log.zst`,
/// `.ckpt.zst`, and `cas/` objects, whereas a database-only copy fails `SqliteStore::verify`.
#[tokio::test]
async fn closed_store_backup_copies_logs_checkpoints_and_cas_while_db_only_copy_fails_verify() {
    let root = private_tempdir();
    let header = test_header("backup-session");
    let id = header.session_id().clone();
    let turn = TurnId::new("turn-1").unwrap();
    {
        let store = SqliteStore::open(root.path()).unwrap();
        let f1 = test_fact(1);
        let f2 = large_tool_result_fact(2, &turn, "eff-1", 40 * 1024);
        store
            .append(AppendBatch {
                session_id: id.clone(),
                expected_seq: 0,
                header: Some(header.clone()),
                facts: vec![f1.into(), f2.into()],
            })
            .await
            .unwrap();
        store
            .write_context_checkpoint(WriteContextCheckpoint {
                session_id: id.clone(),
                expected_durable_seq: 2,
                checkpoint: StoredContextCheckpoint {
                    header_fingerprint: header.fingerprint().to_owned(),
                    through_seq: 2,
                    bytes: rsi_api_protocol::ByteBudget::default()
                        .copy(b"checkpoint-payload")
                        .unwrap(),
                },
            })
            .await
            .unwrap();
        let cas_prepared = store
            .put_cas(Arc::from(b"cas-object-bytes".as_slice()))
            .await
            .unwrap();
        store.retain_cas(cas_prepared.reference()).await.unwrap();
    }

    let src_fp = crate::store_footprint(root.path()).unwrap();
    assert!(src_fp.log_bytes > 0 && src_fp.ckpt_bytes > 0);
    assert_eq!(
        src_fp.total_bytes,
        src_fp.db_bytes
            + src_fp.wal_bytes
            + src_fp.log_bytes
            + src_fp.ckpt_bytes
            + src_fp.cas_bytes
    );

    // Database-only copy omits external logs/checkpoints/CAS and MUST fail `SqliteStore::verify`!
    let db_only = private_tempdir();
    {
        let dst_dir =
            rsi_files_native_fs::open_absolute_directory_no_follow(db_only.path()).unwrap();
        let mut dst_db = rsi_files_native_fs::create_relative_private_file_no_follow(
            &dst_dir,
            Path::new("sessions.sqlite3"),
        )
        .unwrap();
        dst_db
            .write_all(&std::fs::read(root.path().join("sessions.sqlite3")).unwrap())
            .unwrap();
        dst_db.sync_all().unwrap();
    }
    assert!(matches!(
        SqliteStore::verify(db_only.path()),
        Err(StoreError::Corrupt(_))
    ));

    // Full `backup_closed_store` copies all external artifacts and passes `SqliteStore::verify`!
    let full_backup = private_tempdir();
    let dst_fp = crate::backup_closed_store(root.path(), full_backup.path()).unwrap();
    assert_eq!(dst_fp.log_bytes, src_fp.log_bytes);
    assert_eq!(dst_fp.ckpt_bytes, src_fp.ckpt_bytes);
    assert_eq!(dst_fp.cas_bytes, src_fp.cas_bytes);
    SqliteStore::verify(full_backup.path()).unwrap();
}

/// R8 + R9 + R12: Purging one session leaves unrelated open tails unsealed, keeps the operation
/// incomplete while `pending_file_reclamations` fails unlink, retries to completion once repaired,
/// and checkpoint replacement reclaims superseded `.ckpt.zst` generations cleanly.
#[tokio::test]
async fn purge_and_checkpoint_reclamation_persist_pending_files_and_preserve_unrelated_tails() {
    let root = private_tempdir();
    let header_target = test_header("purge-target");
    let header_other = test_header("keep-tail-unsealed");
    let id_target = header_target.session_id().clone();
    let id_other = header_other.session_id().clone();
    let turn = TurnId::new("turn-1").unwrap();

    let store = SqliteStore::open(root.path()).unwrap();
    let f1 = test_fact(1);
    let f2 = SessionFact::new(
        2,
        2,
        SessionFactBody::TurnTerminal {
            turn_id: turn.clone(),
            outcome: TurnOutcome::Completed,
            result: None,
        },
    )
    .unwrap();

    store
        .append(AppendBatch {
            session_id: id_target.clone(),
            expected_seq: 0,
            header: Some(header_target.clone()),
            facts: vec![f1.clone().into()],
        })
        .await
        .unwrap();

    // R9: Write checkpoint gen 1, then replace with gen 2 after appending terminal fact!
    store
        .write_context_checkpoint(WriteContextCheckpoint {
            session_id: id_target.clone(),
            expected_durable_seq: 1,
            checkpoint: StoredContextCheckpoint {
                header_fingerprint: header_target.fingerprint().to_owned(),
                through_seq: 1,
                bytes: rsi_api_protocol::ByteBudget::default()
                    .copy(b"ckpt-v1")
                    .unwrap(),
            },
        })
        .await
        .unwrap();
    assert!(session_checkpoint_path(root.path(), &id_target, 1).exists());

    rsi_agent_testkit::append_history_fixture(
        &store,
        AppendBatch {
            session_id: id_target.clone(),
            expected_seq: 1,
            header: None,
            facts: vec![f2.into()],
        },
    )
    .await
    .unwrap();
    store
        .write_context_checkpoint(WriteContextCheckpoint {
            session_id: id_target.clone(),
            expected_durable_seq: 2,
            checkpoint: StoredContextCheckpoint {
                header_fingerprint: header_target.fingerprint().to_owned(),
                through_seq: 2,
                bytes: rsi_api_protocol::ByteBudget::default()
                    .copy(b"ckpt-v2")
                    .unwrap(),
            },
        })
        .await
        .unwrap();
    assert!(!session_checkpoint_path(root.path(), &id_target, 1).exists());
    assert!(session_checkpoint_path(root.path(), &id_target, 2).exists());

    // Append a small open tail to `id_other` (< 32 KiB, stays in `sessions.tail_frame`!).
    store
        .append(AppendBatch {
            session_id: id_other.clone(),
            expected_seq: 0,
            header: Some(header_other.clone()),
            facts: vec![test_fact(1).into()],
        })
        .await
        .unwrap();

    // R12: `begin_purge` seals ONLY `id_target`, leaving `id_other`'s `tail_frame` unsealed!
    let wm = store.read_watermarks(&id_target).await.unwrap();
    let request = PurgeRequest {
        operation_id: MaintenanceOperationId::new("purge-op-r8").unwrap(),
        targets: vec![PurgeTarget {
            session_id: id_target.clone(),
            header_sha256: header_target.fingerprint().to_owned(),
            fact_seq: wm.durable_fact_seq,
            control_seq: wm.durable_control_seq,
        }],
    };
    store.begin_purge(request).await.unwrap().unwrap();
    let other_has_tail: bool = store
        .test_catalog()
        .readers
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .1
        .query_row(
            "SELECT octet_length(log_blob) >= 4 AND substr(log_blob, 1, 4) != X'00000000'
                AND COALESCE(json_extract(meta_json, '$.lb'), 0) = 0
             FROM sessions WHERE session_id = ?1",
            [id_other.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        other_has_tail,
        "begin_purge must seal only target sessions without touching unrelated open tails"
    );

    // R8: Inject a directory at `id_target`'s checkpoint path before `purge_batch` runs unlink
    // so file reclamation fails; the purge operation MUST remain incomplete and resumable!
    let ckpt_path = session_checkpoint_path(root.path(), &id_target, 2);
    std::fs::remove_file(&ckpt_path).unwrap();
    std::fs::create_dir(&ckpt_path).unwrap();
    assert!(store.purge_batch("purge-op-r8").await.is_err());
    let status = store.purge_status("purge-op-r8").await.unwrap().unwrap();
    assert!(
        !status.complete,
        "purge_batch must not mark complete while pending_file_reclamations remain"
    );

    // Repair the obstacle, reopen Store, and retry `purge_batch` -> completes and passes verify!
    std::fs::remove_dir(&ckpt_path).unwrap();
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    let completed = store.purge_batch("purge-op-r8").await.unwrap();
    assert!(completed.complete);
    assert!(!session_log_path(root.path(), &id_target).exists());
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
}

/// R10 + R11: Corrupt oversized segment metadata fails closed with `StoreError::Corrupt` before
/// reserving memory, and appending model lifecycle Facts in a multi-tool open turn decodes zero
/// unrelated Fact bodies.
#[tokio::test]
async fn corrupt_segment_extents_fail_before_allocation_and_model_append_decodes_zero_facts() {
    let root = private_tempdir();
    let header = test_header("model-uniqueness-and-bounds");
    let id = header.session_id().clone();
    let turn = TurnId::new("turn-1").unwrap();

    let store = SqliteStore::open(root.path()).unwrap();
    let mut initial_facts = vec![test_fact(1).into()];
    let mut seq = 2_u64;
    for idx in 0..8_u32 {
        let eff = format!("tool-{idx}");
        initial_facts.push(tool_intent_fact(seq, &turn, &eff).into());
        initial_facts.push(large_tool_result_fact(seq + 1, &turn, &eff, 24 * 1024).into());
        seq += 2;
    }
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 0,
            header: Some(header.clone()),
            facts: initial_facts,
        })
        .await
        .unwrap();

    // R11: Appending ModelIntent + ModelStarted decodes ZERO existing ToolResult Facts!
    store.inner.fact_materializations.store(0, Ordering::SeqCst);
    let eff_id = EffectId::new("model-step-2").unwrap();
    let snapshot = PreparedCallSnapshot {
        call_id: eff_id.as_str().into(),
        deployment_id: "deepseek".into(),
        provider_family: "openai-compatible".into(),
        capability: AiCapability::Language,
        model: "deepseek-chat".into(),
        protocol: "chat-completions".into(),
        transport: "https".into(),
        endpoint_fingerprint: "deepseek".into(),
        config_generation: 1,
        credential_source: None,
        retry_policy: RetryPolicy::default(),
        language_settings: None,
    };
    let intent = SessionFact::new(
        seq,
        seq,
        SessionFactBody::ModelIntent {
            turn_id: turn.clone(),
            effect_id: eff_id.clone(),
            snapshot,
            purpose: ModelPurpose::Conversation,
            price_quote: None,
            evidence: RequestEvidence::Unavailable {
                reason: EvidenceUnavailable::NotCaptured,
            },
        },
    )
    .unwrap();
    let started = SessionFact::new(
        seq + 1,
        seq + 1,
        SessionFactBody::ModelStarted {
            turn_id: turn.clone(),
            effect_id: eff_id.clone(),
        },
    )
    .unwrap();
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: seq - 1,
            header: None,
            facts: vec![intent.into(), started.into()],
        })
        .await
        .unwrap();
    assert_eq!(
        store.inner.fact_materializations.load(Ordering::SeqCst),
        0,
        "appending model lifecycle facts must not replay or decode earlier turn Facts"
    );

    let before = |model_intent_seq| ForkPoint::BeforeStep {
        turn_id: turn.clone(),
        model_intent_seq,
    };
    let cut = store
        .resolve_fork_boundary(&id, &before(seq), ForkTurnSelection::All)
        .await
        .unwrap();
    assert_eq!(cut.resolved_fact_seq, seq - 1);
    assert_eq!(cut.effective_turns, 0);
    for invalid in [0, seq - 1, seq + 1, seq + 2] {
        assert!(matches!(
            store
                .resolve_fork_boundary(&id, &before(invalid), ForkTurnSelection::All)
                .await,
            Err(StoreError::Invalid(_))
        ));
    }
    assert!(matches!(
        store
            .resolve_fork_boundary(&id, &before(seq), ForkTurnSelection::None)
            .await,
        Err(StoreError::Invalid(_))
    ));

    // Duplicate ModelStarted for the same `(turn_id, effect_id)` still rejects!
    let duplicate = SessionFact::new(
        seq + 2,
        seq + 2,
        SessionFactBody::ModelStarted {
            turn_id: turn.clone(),
            effect_id: eff_id,
        },
    )
    .unwrap();
    assert!(matches!(
        store
            .append(AppendBatch {
                session_id: id.clone(),
                expected_seq: seq + 1,
                header: None,
                facts: vec![duplicate.into()],
            })
            .await,
        Err(StoreError::Invalid(_))
    ));
    drop(store);

    // Seal a real segment before corrupting its extents. Both readers must reject it before allocation.
    SqliteStore::compact(root.path()).unwrap();
    {
        let conn = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        log_tamper::mutate_index(&conn, &id, |idx| {
            idx.segments[0].raw_len = u32::MAX;
            idx.segments[0].byte_len = u32::MAX;
        });
    }
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(_))
    ));
    let reopened = SqliteStore::open(root.path()).unwrap();
    assert!(matches!(
        reopened
            .read_facts(
                &id,
                0,
                4,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
            )
            .await,
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn batch_intent_crash_reconciliation_and_multi_hundred_tail_seal() {
    let root = private_tempdir();
    let id_sealed = SessionId::new("batch-intent-sealed").unwrap();
    let id_unsealed = SessionId::new("batch-intent-unsealed").unwrap();
    let turn = TurnId::new("turn-batch-1").unwrap();

    // 1. Seed one session that already has a committed `.log.zst` (large isolated record)
    //    and one session whose 1-fact tail remains in SQLite (`log_bytes == 0`).
    let committed_len = {
        let store = SqliteStore::open(root.path()).unwrap();
        let header_sealed = test_header(id_sealed.as_str());
        store
            .append(AppendBatch {
                session_id: id_sealed.clone(),
                expected_seq: 0,
                header: Some(header_sealed),
                facts: vec![
                    SessionFact::new(
                        1,
                        1,
                        SessionFactBody::TurnAccepted {
                            turn_id: turn.clone(),
                            text: "sealed seed".into(),
                            model: None,
                            reasoning_effort: None,
                            sandbox: rsi_sandbox::SandboxMode::ReadOnly,
                            require_approval: false,
                        },
                    )
                    .unwrap()
                    .into(),
                    large_tool_result_fact(2, &turn, "eff-batch-1", 40 * 1024).into(),
                ],
            })
            .await
            .unwrap();
        let committed_len = std::fs::metadata(session_log_path(root.path(), &id_sealed))
            .unwrap()
            .len();
        assert!(committed_len > 0);
        drop(store);
        committed_len
    };

    // Reopen and simulate a crash mid-batch while `id_unsealed` has `log_bytes == 0` in SQLite
    // (by inserting a fresh session row via SQLite transaction without sealing) plus a batch.intent.
    {
        let store = SqliteStore::open(root.path()).unwrap();
        let header_unsealed = test_header(id_unsealed.as_str());
        store
            .append(AppendBatch {
                session_id: id_unsealed.clone(),
                expected_seq: 0,
                header: Some(header_unsealed),
                facts: vec![test_fact(1).into()],
            })
            .await
            .unwrap();
        // Force `sessions.sqlite3` WAL commit while keeping `id_unsealed` unsealed (`log_bytes == 0`),
        // then write a crash-simulated `batch.intent` + uncommitted `.log.zst` orphan/suffix before
        // calling `reconcile_staged_log_intents` directly via `with_writer`.
        let sealed_path = session_log_path(root.path(), &id_sealed);
        let unsealed_path = session_log_path(root.path(), &id_unsealed);
        assert!(!unsealed_path.exists());
        std::fs::create_dir_all(unsealed_path.parent().unwrap()).unwrap();
        {
            #[cfg(windows)]
            let mut f = crate::filesystem::private_file(&unsealed_path, true).unwrap();
            #[cfg(not(windows))]
            let mut f = std::fs::File::create(&unsealed_path).unwrap();
            f.write_all(b"uncommitted-new-log-file").unwrap();
        }
        {
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&sealed_path)
                .unwrap();
            f.write_all(b"uncommitted-batch-suffix").unwrap();
        }
        let staging_dir = root.path().join("sessions").join("staging");
        std::fs::create_dir_all(&staging_dir).unwrap();
        let batch_intent_path = staging_dir.join("batch.intent");
        {
            #[cfg(windows)]
            let mut f = crate::filesystem::private_file(&batch_intent_path, true).unwrap();
            #[cfg(not(windows))]
            let mut f = std::fs::File::create(&batch_intent_path).unwrap();
            writeln!(f, "{}\n{}", id_sealed.as_str(), id_unsealed.as_str()).unwrap();
        }
        let temporary = staging_dir.join("intent.tmp");
        {
            #[cfg(windows)]
            let mut file = crate::filesystem::private_file(&temporary, true).unwrap();
            #[cfg(not(windows))]
            let mut file = std::fs::File::create(&temporary).unwrap();
            file.write_all(b"part of an unpublished manifest").unwrap();
        }
        let root_path = root.path().to_path_buf();
        store
            .with_writer(move |db| crate::session_log::reconcile_staged_log_intents(&root_path, db))
            .await
            .unwrap();
        assert!(!batch_intent_path.exists());
        assert!(!temporary.exists());
        assert!(
            !unsealed_path.exists(),
            "batch.intent reconciliation must remove uncommitted log files at committed_log_bytes == 0"
        );
        assert_eq!(
            std::fs::metadata(&sealed_path).unwrap().len(),
            committed_len,
            "batch.intent reconciliation must truncate uncommitted log suffix back to committed_log_bytes"
        );
    }
    SqliteStore::verify(root.path()).unwrap();

    // 2. Seed 300 small sessions, seal across multiple batches via `seal_all_open_tails_with_limit(..., 128)`,
    //    drop the Store cleanly, and verify every session sealed cleanly with zero leftover staging files.
    let multi_root = private_tempdir();
    {
        let store = SqliteStore::open(multi_root.path()).unwrap();
        for i in 0..300_usize {
            let id = SessionId::new(format!("batch-seal-{i:04}")).unwrap();
            let header = test_header(id.as_str());
            store
                .append(AppendBatch {
                    session_id: id,
                    expected_seq: 0,
                    header: Some(header),
                    facts: vec![test_fact(1).into()],
                })
                .await
                .unwrap();
        }
        let multi_path = multi_root.path().to_path_buf();
        let sealed = store
            .with_writer(move |db| {
                crate::session_log::seal_all_open_tails_with_limit(db, &multi_path, 128)
            })
            .await
            .unwrap();
        assert_eq!(
            sealed, 300,
            "multi-batch keyset seal must seal all 300 sessions"
        );
    }
    SqliteStore::verify(multi_root.path()).unwrap();
    let staging = multi_root.path().join("sessions").join("staging");
    if staging.exists() {
        let leftover: Vec<_> = std::fs::read_dir(&staging)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name() != ".rsi-namespace-pin")
            .collect();
        assert!(leftover.is_empty(), "leftover staging files: {leftover:?}");
    }
    for i in [0_usize, 127, 255, 256, 299] {
        let id = SessionId::new(format!("batch-seal-{i:04}")).unwrap();
        assert!(
            session_log_path(multi_root.path(), &id).exists(),
            "session {i} must be sealed on explicit multi-batch seal"
        );
    }

    // 3. Clean Store drop retains sub-4 KiB plain-Zstandard tail frames inline in SQLite without
    //    creating zero-gain tiny `.log.zst` files, and still passes verify + reopen intact.
    let inline_root = private_tempdir();
    let inline_id = SessionId::new("inline-small-tail").unwrap();
    {
        let store = SqliteStore::open(inline_root.path()).unwrap();
        let header = test_header(inline_id.as_str());
        store
            .append(AppendBatch {
                session_id: inline_id.clone(),
                expected_seq: 0,
                header: Some(header),
                facts: vec![test_fact(1).into()],
            })
            .await
            .unwrap();
    }
    assert!(
        !session_log_path(inline_root.path(), &inline_id).exists(),
        "sub-4 KiB plain-Zstandard tail must stay inline in sessions.log_blob on clean drop"
    );
    SqliteStore::verify(inline_root.path()).unwrap();
    {
        let reopened = SqliteStore::open(inline_root.path()).unwrap();
        let page = reopened
            .read_facts(&inline_id, 0, 10, 64 * 1024)
            .await
            .unwrap();
        assert_eq!(page.facts.len(), 1);
    }
}

#[test]
fn close_reclaims_small_overflow_chains_and_bounds_work_on_large_ones() {
    for bytes in [12_000, 100_000] {
        let root = private_tempdir();
        let store = SqliteStore::initialize(root.path()).unwrap();
        let before: u32 = {
            let writer = store.test_catalog().writer.lock().unwrap();
            let db = writer.connection.as_ref().unwrap();
            db.execute(
                "INSERT INTO store_records VALUES('test', hex(zeroblob(?1)))",
                [bytes],
            )
            .unwrap();
            db.execute("DELETE FROM store_records WHERE record_key='test'", [])
                .unwrap();
            db.pragma_query_one(None, "freelist_count").unwrap()
        };
        assert!(before > 0);
        assert_eq!(before > 64, bytes == 100_000);
        drop(store);
        assert_eq!(
            closed_free_pages(root.path()),
            u64::from(before.saturating_sub(64))
        );
    }
}

#[tokio::test]
async fn close_leaves_dictionary_tails_inline_without_reading_session_rows() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    let root = private_tempdir();
    let id = SessionId::new("inline-dictionary-tail").unwrap();
    let log = session_log_path(root.path(), &id);
    let store = SqliteStore::open(root.path()).unwrap();
    let tool_result = large_tool_result_fact(2, &TurnId::new("turn-1").unwrap(), "effect", 8192);
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 0,
            header: Some(test_header(id.as_str())),
            facts: vec![test_fact(1).into(), tool_result.clone().into()],
        })
        .await
        .unwrap();
    assert!(!log.exists());
    let read = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = read.clone();
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_mut()
        .unwrap()
        .authorizer(Some(move |context: AuthContext<'_>| {
            if matches!(
                context.action,
                AuthAction::Read {
                    table_name: "sessions",
                    ..
                }
            ) {
                observed.store(true, Ordering::Relaxed);
            }
            Authorization::Allow
        }))
        .unwrap();
    drop(store);
    assert!(!read.load(Ordering::Relaxed));
    assert!(!log.exists());
    SqliteStore::verify(root.path()).unwrap();
    {
        let store = SqliteStore::open(root.path()).unwrap();
        let page = store.read_facts(&id, 0, 10, 64 * 1024).await.unwrap();
        assert_eq!(page.facts.len(), 2);
        assert_eq!(page.facts[1].body(), tool_result.body());
    }
    assert!(!log.exists());
    SqliteStore::compact(root.path()).unwrap();
    assert!(log.is_file());
    SqliteStore::verify(root.path()).unwrap();
}
