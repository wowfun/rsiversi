use super::*;

#[tokio::test]
async fn blank_reservation_survives_restart_and_fences_first_publication() {
    let root = private_tempdir();
    let first = test_header("shared-blank");
    let selected = first
        .clone()
        .with_agent_preset_id(AgentPresetId::new("second").unwrap())
        .unwrap();
    let id = first.session_id();
    let store = SqliteStore::open(root.path()).unwrap();
    store.save_blank(first.clone(), None).await.unwrap();
    assert_eq!(
        store.attachment_header(id).await.unwrap(),
        rsi_agent_store_protocol::StoreAttachment::Blank(first.clone())
    );
    store
        .save_blank(selected.clone(), Some(first.agent_preset_id().clone()))
        .await
        .unwrap();
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    let summary = store.session_summary(id).await.unwrap();
    assert!(summary.is_blank());
    assert_eq!(summary.header, selected);
    assert_eq!(
        store.attachment_header(id).await.unwrap(),
        rsi_agent_store_protocol::StoreAttachment::Blank(selected.clone())
    );
    assert!(matches!(
        store.header(id).await,
        Err(StoreError::NotFound(_))
    ));
    let append = |header| AppendBatch {
        session_id: id.clone(),
        expected_seq: 0,
        header,
        facts: vec![Arc::new(test_fact(1))],
    };
    assert!(store.append(append(None)).await.is_err());
    assert!(store.append(append(Some(first.clone()))).await.is_err());
    store.append(append(Some(selected.clone()))).await.unwrap();
    assert_eq!(store.header(id).await.unwrap(), selected);
    assert!(
        store
            .save_blank(first.clone(), Some(selected.agent_preset_id().clone()))
            .await
            .is_err()
    );
    store.validate_session(id).await.unwrap();
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn cold_session_summary_returns_header_and_cuts_in_one_metadata_read() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "single-summary").await;
    let header = store.header(&id).await.unwrap();
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    store.begin_store_measurements();
    let row = store.session_summary(&id).await.unwrap();
    assert_eq!(row.header, header);
    assert_eq!(row.durable_fact_seq, 1);
    assert_eq!(row.durable_control_seq, 0);
    assert!(row.last_activity_ms >= header.created_at_ms());
    let measured = store.take_store_measurements();
    assert!(measured.validation.is_empty());
    assert_eq!(measured.reader.len(), 1);
    assert_eq!(measured.reader[0].operation, StoreOperation::Header);
    assert!(matches!(
        store
            .session_summary(&SessionId::new("absent-summary").unwrap())
            .await,
        Err(StoreError::NotFound(_))
    ));
}

#[tokio::test]
async fn reopened_activity_keeps_inbox_pause_separate_from_header_protection() {
    use rsi_agent_session_protocol::SessionProtectionScope;

    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let protected = test_header("unpaused")
        .with_protection(SessionProtectionScope::new("owner", "private").unwrap())
        .unwrap();
    let ordinary = test_header("paused");
    for (header, paused) in [(&protected, false), (&ordinary, true)] {
        let controls = if paused {
            vec![AgentControlRecord::new(1, 1, AgentControlRecordBody::InboxPaused).unwrap()]
        } else {
            Vec::new()
        };
        store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: header.session_id().clone(),
                    expected_fact_seq: 0,
                    expected_control_seq: 0,
                    header: Some(header.clone()),
                    facts: vec![Arc::new(test_fact(1))],
                    controls,
                }],
                required_active_activations: vec![],
                quiescent_descendants_of: None,
            })
            .await
            .unwrap();
    }
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    let ids = [
        protected.session_id().clone(),
        ordinary.session_id().clone(),
    ];
    let activity = store.session_activity_summaries(&ids).await.unwrap();
    let access = store.session_access(&ids).await.unwrap();
    for (index, header) in [&protected, &ordinary].into_iter().enumerate() {
        let row = activity[index].as_ref().unwrap();
        assert_eq!(&row.session_id, header.session_id());
        assert_eq!(row.durable_fact_seq, 1);
        assert!(
            serde_json::to_value(row)
                .unwrap()
                .get("protected")
                .is_none()
        );
        let inbox = store
            .read_inbox_control_state(&row.session_id, false)
            .await
            .unwrap();
        assert_eq!(inbox.inbox_paused, index == 1);
        assert_eq!(
            access[index].as_ref().unwrap().protection.as_ref(),
            header.protection()
        );
    }
}

#[tokio::test]
async fn activity_decodes_only_selected_metadata_and_still_reports_the_head() {
    use rsi_agent_store_protocol::{ActivityScope, ExecutionLocations};

    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let oldest = seed_session(&store, "a").await;
    let damaged = seed_session(&store, "b").await;
    let newest = seed_session(&store, "c").await;
    let all = ExecutionLocations::all();
    let corrupt = |id: &SessionId| {
        let mut writer = store.test_catalog().writer.lock().unwrap();
        writer.connection.as_mut().unwrap().execute(
            "UPDATE sessions SET meta_json = json_set(meta_json, '$.t', '') WHERE session_id = ?1",
            [id.as_str()],
        ).unwrap();
    };
    corrupt(&damaged);
    let first = store
        .list_session_activity(&all, ActivityScope::All, None, 1)
        .await
        .unwrap();
    assert_eq!(first.sessions[0].session_id, newest);
    assert!(first.has_more);
    let mut cursor = first.sessions[0].cursor();
    assert_eq!(first.newest.as_ref(), Some(&cursor));
    assert!(matches!(
        store
            .list_session_activity(&all, ActivityScope::All, Some(&cursor), 1)
            .await,
        Err(StoreError::Corrupt(_))
    ));

    corrupt(&newest);
    cursor.session_id = damaged;
    let last = store
        .list_session_activity(&all, ActivityScope::All, Some(&cursor), 1)
        .await
        .unwrap();
    assert_eq!(last.sessions[0].session_id, oldest);
    assert!(!last.has_more);
    assert_eq!(last.newest, first.newest);
}

#[tokio::test]
async fn activity_continuation_pins_the_head_while_a_writer_moves_the_next_row() {
    use rsi_agent_store_protocol::{ActivityScope, ExecutionLocations};

    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let older = seed_session(&store, "a").await;
    seed_session(&store, "b").await;
    let all = ExecutionLocations::all();
    let first = store
        .list_session_activity(&all, ActivityScope::All, None, 1)
        .await
        .unwrap();
    let writer = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let mut selects = 0;
    store.test_catalog().readers[0]
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .trace_v2(
            TraceEventCodes::SQLITE_TRACE_STMT,
            Some(move |event: TraceEvent<'_>| {
                if let TraceEvent::Stmt(_, sql) = event
                    && sql.starts_with("SELECT")
                {
                    selects += 1;
                    if selects == 2 {
                        writer
                            .execute(
                                "UPDATE sessions SET last_activity_ms=2 WHERE session_id='a'",
                                [],
                            )
                            .unwrap();
                    }
                }
            }),
        )
        .unwrap();
    let second = store
        .list_session_activity(&all, ActivityScope::All, first.newest.as_ref(), 1)
        .await
        .unwrap();
    assert_eq!(second.newest, first.newest);
    assert_eq!(second.sessions[0].session_id, older);
    assert_eq!(second.sessions[0].last_activity_ms, 1);

    let fresh = store
        .list_session_activity(&all, ActivityScope::All, None, 1)
        .await
        .unwrap();
    assert_eq!(fresh.sessions[0].session_id, older);
    assert_eq!(fresh.sessions[0].last_activity_ms, 2);
}

#[tokio::test]
async fn history_cursor_advances_over_trailing_and_intermediate_blank_rows() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let first = seed_session(&store, "history-a").await;
    let last = seed_session(&store, "history-c").await;
    let blank = test_header("history-b");
    {
        let mut writer = store.test_catalog().writer.lock().unwrap();
        let tx = writer.connection.as_mut().unwrap().transaction().unwrap();
        let refs = reference_index::Writer::new(&tx, blank.session_id()).unwrap();
        append::insert_session(&tx, &blank, &refs).unwrap();
        tx.commit().unwrap();
    }
    let mixed = store.list_history_sources(None, 2).await.unwrap();
    mixed.validate(None, 2).unwrap();
    assert_eq!(mixed.entries.len(), 1);
    assert_eq!(mixed.entries[0].0, first);
    assert_eq!(mixed.last_scanned.as_ref(), Some(blank.session_id()));
    assert!(mixed.has_more);

    let empty = store.list_history_sources(Some(&first), 1).await.unwrap();
    empty.validate(Some(&first), 1).unwrap();
    assert!(empty.entries.is_empty());
    assert_eq!(empty.last_scanned, mixed.last_scanned);
    assert!(empty.has_more);

    let all = store.list_history_sources(None, 3).await.unwrap();
    all.validate(None, 3).unwrap();
    assert_eq!(all.entries.len(), 2);
    assert_eq!(all.entries[1].0, last);
    assert_eq!(all.last_scanned.as_ref(), Some(&last));
    assert!(!all.has_more);
}

#[tokio::test]
async fn history_and_recent_bind_catalog_keys_to_the_immutable_header() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let bad = seed_session(&store, "history-a").await;
    let good = seed_session(&store, "history-b").await;
    let locations = rsi_agent_store_protocol::ExecutionLocations::all();
    store.list_history_sources(None, 2).await.unwrap();

    let replace = |sql: &str| {
        let writer = store.test_catalog().writer.lock().unwrap();
        assert_eq!(
            writer
                .connection
                .as_ref()
                .unwrap()
                .execute(sql, [bad.as_str()])
                .unwrap(),
            1
        );
    };
    replace(
        "UPDATE sessions SET header_json=(SELECT header_json FROM sessions WHERE session_id='history-b') WHERE session_id=?1",
    );
    let page = store.list_history_sources(None, 2).await.unwrap();
    page.validate(None, 2).unwrap();
    assert_eq!(page.entries.len(), 2);
    assert_eq!(page.entries[0].0, bad);
    assert!(matches!(page.entries[0].1, Err(StoreError::Corrupt(_))));
    assert_eq!(
        page.entries[1].1.as_ref().unwrap().header.session_id(),
        &good
    );
    assert_eq!(page.last_scanned.as_ref(), Some(&good));
    let recent = store
        .list_recent_sessions(&locations, None, 1, None)
        .await
        .unwrap();
    assert!(recent.has_more);
    assert_eq!(recent.sessions[0].header.session_id(), &good);
    assert!(matches!(
        store
            .list_recent_sessions(&locations, Some(&recent.sessions[0].cursor()), 1, None)
            .await,
        Err(StoreError::Corrupt(_))
    ));

    // A corrupt key cannot be used even as a cursor for a failed row.
    replace("UPDATE sessions SET session_id=CAST(x'ff' AS TEXT) WHERE session_id=?1");
    assert!(matches!(
        store.list_history_sources(None, 2).await,
        Err(StoreError::Corrupt(_))
    ));
    assert!(matches!(
        store.list_recent_sessions(&locations, None, 2, None).await,
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn access_batch_preserves_blank_and_started_slots_after_a_corrupt_header() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let bad = seed_session(&store, "access-corrupt").await;
    let live = seed_session(&store, "access-live").await;
    let blank = test_header("access-blank");
    store.save_blank(blank.clone(), None).await.unwrap();
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_ref()
        .unwrap()
        .execute(
            "UPDATE sessions SET header_json='{}' WHERE session_id=?1",
            [bad.as_str()],
        )
        .unwrap();
    let missing = SessionId::new("access-missing").unwrap();
    let rows = store
        .session_access(&[
            bad,
            blank.session_id().clone(),
            missing.clone(),
            live.clone(),
        ])
        .await
        .unwrap();
    assert!(matches!(&rows[0], Err(StoreError::Corrupt(_))));
    let reserved = rows[1].as_ref().unwrap();
    assert_eq!(&reserved.session_id, blank.session_id());
    assert!(reserved.before_first_turn);
    assert_eq!(rows[2], Err(StoreError::NotFound(missing.to_string())));
    let started = rows[3].as_ref().unwrap();
    assert_eq!(started.session_id, live);
    assert!(!started.before_first_turn);
}

#[tokio::test]
async fn cuts_keep_per_item_corruption_separate_from_valid_sessions() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let good = seed_session(&store, "cut-good").await;
    let bad = seed_session(&store, "cut-corrupt").await;
    {
        let mut slot = store.test_catalog().writer.lock().unwrap();
        slot.connection
            .as_mut()
            .unwrap()
            .execute(
                "DELETE FROM store_records WHERE record_key >= ?1 AND record_key < ?2",
                params![
                    format!("ot:{}\x01", bad.as_str()),
                    format!("ot:{}\x02", bad.as_str())
                ],
            )
            .unwrap();
    }
    *store.inner.validated_sessions.lock().unwrap() = ValidatedSessionCache::default();
    let missing = SessionId::new("cut-missing").unwrap();
    let rows = store
        .session_activity_cuts(&[bad, good.clone(), missing.clone()])
        .await
        .unwrap();
    assert!(matches!(&rows[0], Err(StoreError::Corrupt(_))));
    assert_eq!(
        rows[1],
        Ok(rsi_agent_store_protocol::StoreActivityCut {
            session_id: good,
            durable_fact_seq: 1,
            has_open_turn: true
        })
    );
    assert_eq!(rows[2], Err(StoreError::NotFound(missing.to_string())));
}

#[tokio::test]
async fn admitted_cut_survives_eviction_without_pinning_or_republishing() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let mut ids = Vec::new();
    for index in 0..64 {
        ids.push(seed_session(&store, &format!("cut-{index}")).await);
    }
    let (entered, started) = tokio::sync::oneshot::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    *store.inner.activity_cut_pause.lock().unwrap() = Some((entered, blocked));
    let worker = store.clone();
    let selected = ids.clone();
    let capture = tokio::spawn(async move { worker.session_activity_cuts(&selected).await });
    started.await.unwrap();
    assert_eq!(store.active_pin_count(), 0);
    for index in 0..VALIDATED_SESSION_CACHE_CAPACITY {
        seed_session(&store, &format!("churn-{index}")).await;
    }
    {
        let mut cache = store.inner.validated_sessions.lock().unwrap();
        assert!(ids.iter().all(|id| !cache.touch(id)));
    }
    let validations = store.inner.validation_runs.load(Ordering::Relaxed);
    release.send(()).unwrap();
    let cuts = capture.await.unwrap().unwrap();
    assert_eq!(cuts.len(), 64);
    assert!(cuts.into_iter().all(|cut| cut.unwrap().has_open_turn));
    assert_eq!(
        store.inner.validation_runs.load(Ordering::Relaxed),
        validations
    );
    store.validate_session(&ids[0]).await.unwrap();
    assert_eq!(
        store.inner.validation_runs.load(Ordering::Relaxed),
        validations + 1,
        "finishing the cut must not republish evicted validation"
    );
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn warm_access_and_cut_batches_have_three_measured_reader_operations() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let mut ids = Vec::new();
    for index in 0..128 {
        ids.push(seed_session(&store, &format!("batch-{index}")).await);
    }
    store.begin_store_measurements();
    let access = store.session_access(&ids).await.unwrap();
    assert_eq!(access.len(), 128);
    assert_eq!(store.session_access(&ids).await.unwrap(), access);
    let hits = store.cold_validation_metrics().cache_hits;
    for batch in ids.chunks(64) {
        assert_eq!(store.session_activity_cuts(batch).await.unwrap().len(), 64);
    }
    assert_eq!(store.cold_validation_metrics().cache_hits, hits + 128);
    let measurements = store.take_store_measurements();
    assert!(measurements.validation.is_empty());
    assert_eq!(
        measurements
            .reader
            .iter()
            .map(|sample| sample.operation)
            .collect::<Vec<_>>(),
        vec![
            StoreOperation::AccessBatch,
            StoreOperation::ActivityCuts,
            StoreOperation::ActivityCuts
        ]
    );
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn appending_to_one_session_keeps_admitted_local_access_for_the_whole_batch() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let ids = [
        seed_session(&store, "unchanged").await,
        seed_session(&store, "changing").await,
    ];
    let access = store.session_access(&ids).await.unwrap();
    assert!(access.iter().all(Result::is_ok));
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: ids[1].clone(),
                expected_fact_seq: 1,
                expected_control_seq: 0,
                header: None,
                facts: vec![],
                controls: vec![
                    AgentControlRecord::new(1, 2, AgentControlRecordBody::InboxPaused).unwrap(),
                ],
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    store.begin_store_measurements();
    assert_eq!(store.session_access(&ids).await.unwrap(), access);
    assert!(store.take_store_measurements().reader.is_empty());
    assert!(
        store
            .read_inbox_control_state(&ids[1], false)
            .await
            .unwrap()
            .inbox_paused
    );
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn access_only_reuses_existing_started_local_proofs() {
    use rsi_agent_session_protocol::{
        ExecutionCoordinates, ExecutionLocation, ExecutionTargetId, SessionProtectionScope,
    };
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let local = seed_session(&store, "proof-local").await;
    let protected = test_header("proof-protected")
        .with_protection(SessionProtectionScope::new("fixture", "owner").unwrap())
        .unwrap();
    let ssh = ExecutionLocation::Ssh {
        target: ExecutionTargetId::parse("e".repeat(32)).unwrap(),
    };
    let remote = SessionHeader::new(
        SessionId::new("proof-ssh").unwrap(),
        1,
        ExecutionCoordinates::new(ssh.clone(), "/workspace").unwrap(),
        protected.agent_preset_id().clone(),
        protected.settings().clone(),
    )
    .unwrap();
    for header in [&protected, &remote] {
        store
            .append(AppendBatch {
                session_id: header.session_id().clone(),
                expected_seq: 0,
                header: Some(header.clone()),
                facts: vec![Arc::new(test_fact(1))],
            })
            .await
            .unwrap();
    }
    let ids = [
        local.clone(),
        protected.session_id().clone(),
        remote.session_id().clone(),
    ];
    store.begin_store_measurements();
    let access = store.session_access(&ids).await.unwrap();
    assert_eq!(
        access[1].as_ref().unwrap().protection.as_ref(),
        protected.protection()
    );
    assert_eq!(access[2].as_ref().unwrap().location, ssh);
    for (id, expected) in ids.iter().zip(&access) {
        assert_eq!(
            &store
                .session_access(std::slice::from_ref(id))
                .await
                .unwrap()[0],
            expected
        );
    }
    assert_eq!(store.take_store_measurements().reader.len(), 3);

    assert!(
        store
            .inner
            .validated_sessions
            .lock()
            .unwrap()
            .proofs
            .remove(&local)
            .is_some()
    );
    store.begin_store_measurements();
    for _ in 0..2 {
        let rows = store
            .session_access(std::slice::from_ref(&local))
            .await
            .unwrap();
        assert_eq!(rows[0], access[0]);
    }
    assert_eq!(store.take_store_measurements().reader.len(), 2);
    assert!(!store.inner.touch_validated_session(&local));
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn cold_catalog_summaries_need_one_reader_without_canonical_history_proofs() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let mut ids = Vec::new();
    for index in 0..64 {
        ids.push(seed_session(&store, &format!("cold-catalog-{index}")).await);
    }
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    store.begin_store_measurements();
    let rows = store.session_activity_summaries(&ids).await.unwrap();
    assert_eq!(rows.len(), ids.len());
    assert!(
        rows.iter()
            .all(|row| row.as_ref().is_some_and(|row| row.durable_fact_seq == 1))
    );
    let summaries = store.take_store_measurements();
    assert_eq!(summaries.reader.len(), 1);
    assert!(summaries.validation.is_empty());

    // Canonical Turn checks have a separate cost and remain available to recovery.
    store.begin_store_measurements();
    let cuts = store.session_activity_cuts(&ids).await.unwrap();
    assert!(
        cuts.iter()
            .all(|cut| cut.as_ref().is_ok_and(|cut| cut.has_open_turn))
    );
    let cuts = store.take_store_measurements();
    eprintln!(
        "64 cold Sessions, metadata reader jobs {}, validations {}; additional activity-cut reader jobs {}, validations {}",
        summaries.reader.len(),
        summaries.validation.len(),
        cuts.reader.len(),
        cuts.validation.len()
    );
}

static ACTIVITY_MEASUREMENT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static ACTIVITY_STATEMENTS: AtomicU64 = AtomicU64::new(0);

fn count_activity_statements(_: TraceEvent<'_>) {
    ACTIVITY_STATEMENTS.fetch_add(1, Ordering::Relaxed);
}

#[tokio::test]
async fn activity_summaries_use_one_query_preserve_order_and_do_not_read_headers() {
    let _measurement = ACTIVITY_MEASUREMENT.lock().await;
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let a = seed_session(&store, "a").await;
    let b = seed_session(&store, "b").await;
    Connection::open(root.path().join("sessions.sqlite3"))
        .unwrap()
        .execute("UPDATE sessions SET header_json = 'invalid header'", [])
        .unwrap();
    let mut requested = (0..62)
        .map(|index| SessionId::new(format!("missing-{index}")).unwrap())
        .collect::<Vec<_>>();
    requested.insert(3, b.clone());
    requested.insert(60, a.clone());
    let (release, first) = admission::hold_reader(&store).await;
    store.with_reader(|_| Ok(())).await.unwrap();
    release.send(()).unwrap();
    first.await.unwrap().unwrap();
    trace_readers(
        &store,
        TraceEventCodes::SQLITE_TRACE_PROFILE,
        Some(count_activity_statements),
    );
    ACTIVITY_STATEMENTS.store(0, Ordering::Relaxed);
    let rows = store.activity_summaries(&requested).await.unwrap();
    assert_eq!(rows.len(), requested.len());
    for (id, row) in requested.iter().zip(&rows) {
        if *id == a || *id == b {
            assert_eq!(&row.as_ref().unwrap().session_id, id);
        } else {
            assert!(row.is_none());
        }
    }
    let queries = ACTIVITY_STATEMENTS.load(Ordering::Relaxed);
    eprintln!(
        "activity summaries: identities={}, SQLite statements={queries}",
        requested.len()
    );
    assert_eq!(
        queries, 1,
        "a bounded summary batch needs one metadata query"
    );
    let (release, first) = admission::hold_reader(&store).await;
    ACTIVITY_STATEMENTS.store(0, Ordering::Relaxed);
    assert_eq!(store.activity_summaries(&requested).await.unwrap(), rows);
    release.send(()).unwrap();
    first.await.unwrap().unwrap();
    assert_eq!(
        ACTIVITY_STATEMENTS.load(Ordering::Relaxed),
        1,
        "the other reader must also be traced"
    );
    ACTIVITY_STATEMENTS.store(0, Ordering::Relaxed);
    assert!(store.activity_summaries(&[]).await.unwrap().is_empty());
    assert!(matches!(
        store.activity_summaries(&[a.clone(), a]).await,
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(ACTIVITY_STATEMENTS.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn a_mixed_access_batch_reads_only_unproven_headers_until_retirement() {
    let _measurement = ACTIVITY_MEASUREMENT.lock().await;
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let cached = seed_session(&store, "known").await;
    let fresh = seed_session(&store, "fresh").await;
    let missing = SessionId::new("missing").unwrap();
    let ids = [fresh, cached.clone(), missing.clone()];
    let known = store
        .session_access(std::slice::from_ref(&cached))
        .await
        .unwrap();
    trace_readers(
        &store,
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(count_activity_statements),
    );
    ACTIVITY_STATEMENTS.store(0, Ordering::Relaxed);
    let result = store.session_access(&ids).await.unwrap();
    assert_eq!(result[0].as_ref().unwrap().session_id, ids[0]);
    assert_eq!(result[1], known[0]);
    assert_eq!(result[2], Err(StoreError::NotFound(missing.to_string())));
    let first = ACTIVITY_STATEMENTS.swap(0, Ordering::Relaxed);
    assert_eq!(store.session_access(&ids).await.unwrap(), result);
    let next = ACTIVITY_STATEMENTS.swap(0, Ordering::Relaxed);
    store
        .inner
        .retirement_started
        .store(true, Ordering::Release);
    assert_eq!(store.session_access(&ids).await.unwrap(), result);
    let retired = ACTIVITY_STATEMENTS.load(Ordering::Relaxed);
    assert_eq!(
        (first, next, retired),
        (4, 3, 5),
        "BEGIN and COMMIT surround the unproven Header reads"
    );
}

#[tokio::test]
async fn validated_activity_cuts_read_all_members_in_one_statement() {
    let _measurement = ACTIVITY_MEASUREMENT.lock().await;
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let ids = [
        seed_session(&store, "second").await,
        seed_session(&store, "first").await,
    ];
    let expected = store.activity_cuts(&ids).await.unwrap();
    assert!(expected.iter().all(Result::is_ok));
    trace_readers(
        &store,
        TraceEventCodes::SQLITE_TRACE_PROFILE,
        Some(count_activity_statements),
    );
    ACTIVITY_STATEMENTS.store(0, Ordering::Relaxed);
    assert_eq!(store.activity_cuts(&ids).await.unwrap(), expected);
    assert_eq!(ACTIVITY_STATEMENTS.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn activity_and_log_share_one_session_update_even_for_older_input() {
    static UPDATES: AtomicU64 = AtomicU64::new(0);
    fn count(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(statement, _) = event
            && statement.sql().trim_start().starts_with("UPDATE sessions")
        {
            UPDATES.fetch_add(1, Ordering::Relaxed);
        }
    }
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "append-activity").await;
    store
        .with_writer(|db| {
            db.trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(count))
                .map_err(sql_error)
        })
        .await
        .unwrap();
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 1,
            header: None,
            facts: vec![
                SessionFact::new(2, 100, test_fact(2).body().clone())
                    .unwrap()
                    .into(),
            ],
        })
        .await
        .unwrap();
    assert_eq!(UPDATES.swap(0, Ordering::Relaxed), 1);
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: id.clone(),
                expected_fact_seq: 2,
                expected_control_seq: 0,
                header: None,
                facts: vec![test_fact(3).into()],
                controls: vec![],
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    assert_eq!(UPDATES.load(Ordering::Relaxed), 1);
    let rows = store.activity_summaries(&[id]).await.unwrap();
    let row = rows[0].as_ref().unwrap();
    assert_eq!((row.durable_fact_seq, row.last_activity_ms), (3, 100));
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn repeated_attachments_share_only_the_last_published_header() {
    use rsi_agent_store_protocol::StoreAttachment;
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "current").await;
    let other = seed_session(&store, "other").await;
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    store.begin_store_measurements();
    let header = store.header(&id).await.unwrap();
    for _ in 0..3 {
        assert_eq!(
            store.attachment_header(&id).await.unwrap(),
            StoreAttachment::Published(header.clone())
        );
        assert_eq!(store.header(&id).await.unwrap(), header);
    }
    assert_eq!(store.take_store_measurements().reader.len(), 1);
    store.begin_store_measurements();
    assert_eq!(
        store.session_summary(&id).await.unwrap().durable_fact_seq,
        1
    );
    let second = store.attachment_header(&other).await.unwrap();
    assert_eq!(
        second,
        StoreAttachment::Published(store.header(&other).await.unwrap())
    );
    assert_eq!(store.header(&id).await.unwrap(), header);
    assert_eq!(store.take_store_measurements().reader.len(), 3);
}
