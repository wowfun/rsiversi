use super::*;
use rsi_agent_session_protocol::TurnOutcome;
use rsi_agent_store_protocol::{PurgeRequest, PurgeTarget, StoreMaintenance};

const EXTRA_EDGE: &str = "INSERT INTO reference_edges(source_key,target_key,target_bytes) VALUES(?1 || char(1) || substr(?2, 1, 1) || printf('%016x', ?3),'0:invented',0)";

#[tokio::test]
async fn refused_maintenance_preserves_sessions_and_cas() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let mut request = seed(&store, "refused-policy", 1).await;
    request.targets[0].fact_seq += 1;
    assert!(store.begin_purge(request).await.unwrap().is_err());
    drop(store.put_cas(b"unreferenced".to_vec()).await.unwrap());
    let mut target = store.preview_cas_gc(1).await.unwrap().remove(0);
    target.generation += 1;
    assert!(matches!(
        store.collect_cas("stale-generation", target).await,
        Err(StoreError::Invalid(_))
    ));
    let target = store.preview_cas_gc(1).await.unwrap().remove(0);
    assert!(
        store
            .collect_cas("current-generation", target)
            .await
            .unwrap()
            .complete
    );
    assert!(
        store
            .header(&SessionId::new("refused-policy").unwrap())
            .await
            .is_ok()
    );
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn purging_unreferenced_history_queries_edges_by_range() {
    static QUERIES: AtomicU64 = AtomicU64::new(0);
    fn count(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(stmt, _) = event
            && stmt.sql().contains("reference_edges")
        {
            QUERIES.fetch_add(1, Ordering::Relaxed);
        }
    }
    async fn queries(turns: u64) -> u64 {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        let request = seed(&store, "edge-range", turns).await;
        let id = request.operation_id.clone();
        store.begin_purge(request).await.unwrap().unwrap();
        store
            .with_writer(|writer| {
                writer
                    .trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(count))
                    .unwrap();
                Ok(())
            })
            .await
            .unwrap();
        assert!(store.purge_batch(id.as_str()).await.unwrap().complete);
        QUERIES.swap(0, Ordering::Relaxed)
    }
    let one = queries(1).await;
    assert_ne!(one, 0);
    assert_eq!(queries(50).await, one);
}

#[tokio::test]
async fn extra_edges_on_a_selected_record_roll_back_the_whole_prefix() {
    for (stream, seq) in [("fact", 13), ("control", 8)] {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        let request = seed(&store, "extra-middle", 10).await;
        let id = request.operation_id.clone();
        store.begin_purge(request).await.unwrap().unwrap();
        store
            .with_writer(move |db| {
                db.execute(EXTRA_EDGE, params!["extra-middle", stream, seq])
                    .unwrap();
                Ok(())
            })
            .await
            .unwrap();
        let before = store.purge_status(id.as_str()).await.unwrap().unwrap();
        assert!(matches!(
            store.purge_batch(id.as_str()).await,
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(
            store.purge_status(id.as_str()).await.unwrap().unwrap(),
            before
        );
    }
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn purge_preview_reads_each_target_and_its_incoming_edges_once() {
    static QUERIES: AtomicU64 = AtomicU64::new(0);
    fn count(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(stmt, _) = event
            && stmt.sql().starts_with("SELECT")
        {
            QUERIES.fetch_add(1, Ordering::Relaxed);
        }
    }
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let mut request = seed(&store, "a", 2).await;
    request.targets.extend(seed(&store, "b", 1).await.targets);
    store.validate_references().await.unwrap();
    trace_readers(&store, TraceEventCodes::SQLITE_TRACE_STMT, Some(count));
    assert!(
        store
            .preview_purge(&request)
            .await
            .unwrap()
            .blockers
            .is_empty()
    );
    assert_eq!(QUERIES.load(Ordering::Relaxed), 4);
    request.targets[1].control_seq += 1;
    assert!(
        matches!(&store.preview_purge(&request).await.unwrap().blockers[..],
        [rsi_agent_store_protocol::PurgeBlocker::Changed {session_id}] if session_id==&request.targets[1].session_id)
    );
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn maintenance_reuses_receipts_within_each_transaction() {
    static PURGE: AtomicU64 = AtomicU64::new(0);
    static GC: AtomicU64 = AtomicU64::new(0);
    fn count(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(stmt, _) = event
            && stmt.sql().contains("octet_length(payload)")
            && let Some(sql) = stmt.expanded_sql()
        {
            if sql.contains("'po:purge-") {
                PURGE.fetch_add(1, Ordering::Relaxed);
            } else if sql.contains("'cd:gc-target'") {
                GC.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "maintenance-queries", 1).await;
    let id = request.operation_id.clone();
    store.begin_purge(request).await.unwrap().unwrap();
    drop(store.put_cas(b"gc-target".to_vec()).await.unwrap());
    let target = store.preview_cas_gc(1).await.unwrap().remove(0);
    store.with_reader(|_| Ok(())).await.unwrap();
    trace_readers(&store, TraceEventCodes::SQLITE_TRACE_STMT, Some(count));
    store
        .with_writer(|writer| {
            writer
                .trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(count))
                .unwrap();
            Ok(())
        })
        .await
        .unwrap();

    store.purge_binding(id.as_str()).await.unwrap().unwrap();
    let binding_reads = PURGE.swap(0, Ordering::Relaxed);
    let receipt = store.purge_batch(id.as_str()).await.unwrap();
    assert!(receipt.complete);
    let batch_reads = PURGE.load(Ordering::Relaxed);
    assert!(
        store
            .collect_cas("gc-target", target.clone())
            .await
            .unwrap()
            .complete
    );
    let gc_reads = GC.load(Ordering::Relaxed);
    assert!(
        store
            .collect_cas("gc-target", target)
            .await
            .unwrap()
            .complete
    );
    assert_eq!((binding_reads, batch_reads, gc_reads), (1, 2, 1));
}

#[tokio::test]
async fn completed_purge_retains_only_execution_locations_for_recovery() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let mut request = seed(&store, "minimal-binding", 1).await;
    request
        .targets
        .extend(seed(&store, "second", 2).await.targets);
    store.begin_purge(request.clone()).await.unwrap().unwrap();
    assert!(
        store
            .purge_batch(request.operation_id.as_str())
            .await
            .unwrap()
            .complete
    );
    let (original, locations) = store
        .purge_binding(request.operation_id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(original, request);
    assert_eq!(
        serde_json::to_value(&locations).unwrap(),
        serde_json::json!([{"kind":"local"},{"kind":"local"}])
    );
    let tombstones = store
        .with_reader(|db| {
            let mut stmt = db
                .prepare("SELECT payload FROM store_records WHERE record_key >= 'st:' AND record_key < 'st;'")
                .unwrap();
            let rows = stmt.query_map([], |row| row.get::<_, String>(0)).unwrap();
            Ok(rows
                .map(|raw| serde_json::from_str::<serde_json::Value>(&raw.unwrap()).unwrap())
                .collect::<Vec<_>>())
        })
        .await
        .unwrap();
    assert_eq!(
        tombstones,
        request.targets.iter().map(|t|serde_json::json!({"op":request.operation_id.as_str(),"st":"purged","pf":t.fact_seq,"pc":t.control_seq})).collect::<Vec<_>>()
    );
    drop(store);
    let reopened = SqliteStore::open(root.path()).unwrap();
    assert_eq!(
        reopened
            .purge_binding(request.operation_id.as_str())
            .await
            .unwrap()
            .unwrap(),
        (request, locations)
    );
}

#[tokio::test]
async fn corrupted_retirement_location_binding_refuses_recovery() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "corrupt-binding", 1).await;
    store.begin_purge(request.clone()).await.unwrap().unwrap();
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap().connection
        .as_ref()
        .unwrap()
        .execute(
            "UPDATE store_records SET payload = json_set(payload, '$.loc', '[]') WHERE record_key = ?1",
            [format!("po:{}", request.operation_id.as_str())],
        )
        .unwrap();
    assert!(matches!(
        store.purge_binding(request.operation_id.as_str()).await,
        Err(StoreError::Corrupt(_))
    ));
    assert!(matches!(
        store.purge_batch(request.operation_id.as_str()).await,
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn reference_proof_survives_a_known_refusal_without_writes() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    seed(&store, "proof-refusal", 1).await;
    store.validate_references().await.unwrap();
    let changes = store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_ref()
        .unwrap()
        .total_changes();
    let rejected: Result<()> = store
        .with_writer(|_| Err(StoreError::NotFound("missing".into())))
        .await;
    assert!(matches!(rejected, Err(StoreError::NotFound(_))));
    store.validate_references().await.unwrap();
    assert_eq!(store.inner.reference_audits.load(Ordering::Relaxed), 1);
    assert_eq!(
        store
            .test_catalog()
            .writer
            .lock()
            .unwrap()
            .connection
            .as_ref()
            .unwrap()
            .total_changes(),
        changes
    );
}

#[tokio::test]
async fn canonical_writes_preserve_the_reference_audit() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    seed(&store, "first-proof", 1).await;
    assert!(
        store.inner.reference_audit.get().is_none(),
        "ordinary session creation counted reference maintenance commits before its first audit"
    );
    store.validate_references().await.unwrap();
    drop(store.put_cas(b"complete-only".to_vec()).await.unwrap());
    seed(&store, "next-proof", 1).await;
    store.validate_references().await.unwrap();
    assert_eq!(store.inner.reference_audits.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn access_batch_keeps_retiring_and_purged_errors_in_selection_order() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let retired = seed(&store, "retired-access", 1).await;
    let live = seed(&store, "live-access", 1).await;
    let selection = [
        live.targets[0].session_id.clone(),
        retired.targets[0].session_id.clone(),
    ];
    let point = rsi_agent_session_protocol::ForkPoint::through(&TurnId::new("turn-0").unwrap());
    assert_eq!(
        store
            .resolve_fork_boundary(&selection[1], &point, ForkTurnSelection::All)
            .await
            .unwrap()
            .effective_turns,
        1,
    );
    let live_rows = store.session_access(&selection).await.unwrap();
    assert!(live_rows.iter().all(Result::is_ok));
    assert_eq!(store.session_access(&selection).await.unwrap(), live_rows);
    store.begin_purge(retired.clone()).await.unwrap().unwrap();
    for purged in [false, true] {
        if purged {
            assert!(
                store
                    .purge_batch(retired.operation_id.as_str())
                    .await
                    .unwrap()
                    .complete
            );
        }
        for turns in [
            ForkTurnSelection::All,
            ForkTurnSelection::Last(std::num::NonZeroU64::MIN),
        ] {
            assert!(matches!(
                store.resolve_fork_boundary(&selection[1], &point, turns).await,
                Err(StoreError::NotFound(id)) if id == selection[1].as_str()
            ));
        }
        let rows = store.session_access(&selection).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].as_ref().unwrap().session_id, selection[0]);
        assert!(matches!(&rows[1], Err(StoreError::NotFound(id)) if id == selection[1].as_str()));
        let cuts = store.session_activity_cuts(&selection).await.unwrap();
        assert_eq!(cuts[0].as_ref().unwrap().session_id, selection[0]);
        assert!(matches!(&cuts[1], Err(StoreError::NotFound(id)) if id == selection[1].as_str()));
    }
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn a_tombstone_keeps_unrelated_attachments_warm() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let retired = seed(&store, "retired-header", 1).await;
    let target = retired.targets[0].session_id.clone();
    let live = seed(&store, "live-header", 1)
        .await
        .targets
        .remove(0)
        .session_id;
    let header = store.header(&live).await.unwrap();
    store.begin_purge(retired).await.unwrap().unwrap();
    store.begin_store_measurements();
    assert_eq!(store.header(&live).await.unwrap(), header);
    assert!(store.take_store_measurements().reader.is_empty());
    assert!(matches!(
        store.header(&target).await,
        Err(StoreError::NotFound(_))
    ));
    drop(store);

    let store = SqliteStore::open(root.path()).unwrap();
    store.begin_store_measurements();
    assert_eq!(store.header(&live).await.unwrap(), header);
    assert_eq!(store.header(&live).await.unwrap(), header);
    assert_eq!(store.take_store_measurements().reader.len(), 1);
}

#[tokio::test]
async fn warm_integrity_proof_does_not_dispatch_an_extra_reader_after_purge() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let retired = seed(&store, "retired-proof", 1).await;
    let live = seed(&store, "live-proof", 1).await;
    store
        .validate_session(&live.targets[0].session_id)
        .await
        .unwrap();
    store.begin_purge(retired).await.unwrap().unwrap();
    let _reader = store.inner.reader_admission.acquire().await.unwrap();
    tokio::time::timeout(
        Duration::from_millis(200),
        store.ensure_session_validated(&live.targets[0].session_id),
    )
    .await
    .expect("warm integrity proof must remain in-process")
    .unwrap();
}

#[tokio::test]
async fn point_reads_check_retirement_with_the_selected_row() {
    use rsi_agent_session_protocol::{DomainRequestId, EffectId};
    static READS: AtomicU64 = AtomicU64::new(0);
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "point-reads", 1).await;
    let id = &request.targets[0].session_id;
    let _proof = store.prepare_session(id).await.unwrap();
    let command = DomainRequestId::new("absent").unwrap();
    let turn = TurnId::new("turn-0").unwrap();
    let effect = EffectId::new("no-model").unwrap();
    trace_readers(
        &store,
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(|event: TraceEvent<'_>| {
            if let TraceEvent::Stmt(statement, _) = event
                && statement.sql().starts_with("SELECT")
            {
                READS.fetch_add(1, Ordering::Relaxed);
            }
        }),
    );
    assert!(
        !store
            .contains_model_intent(id, &turn, &effect)
            .await
            .unwrap()
    );
    let intent = READS.swap(0, Ordering::Relaxed);
    assert!(
        store
            .read_domain_request(id, &command)
            .await
            .unwrap()
            .is_none()
    );
    let domain = READS.swap(0, Ordering::Relaxed);
    assert!(
        store
            .manual_compaction_fact(id, &command)
            .await
            .unwrap()
            .is_none()
    );
    let compaction = READS.swap(0, Ordering::Relaxed);
    assert!(store.active_activation(id).await.unwrap().is_none());
    assert_eq!(
        [intent, domain, compaction, READS.load(Ordering::Relaxed)],
        [1; 4]
    );
    let missing = SessionId::new("no-history").unwrap();
    assert!(
        store
            .manual_compaction_fact(&missing, &command)
            .await
            .unwrap()
            .is_none()
    );
    store.begin_purge(request.clone()).await.unwrap().unwrap();
    assert!(matches!(
        store.manual_compaction_fact(id, &command).await,
        Err(StoreError::NotFound(_))
    ));
}

#[tokio::test]
async fn cached_integrity_never_exposes_retiring_secondary_rows() {
    use rsi_agent_session_protocol::{DomainRequestId, QueueOperationId, QueueSlotId};
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "retiring-reads", 200).await;
    let id = &request.targets[0].session_id;
    let _proof = store.prepare_session(id).await.unwrap();
    assert!(store.active_activation(id).await.unwrap().is_none());
    store.begin_purge(request.clone()).await.unwrap().unwrap();
    assert!(
        !store
            .purge_batch(request.operation_id.as_str())
            .await
            .unwrap()
            .complete
    );
    let turn = TurnId::new("turn-0").unwrap();
    macro_rules! unavailable {
        ($read:expr) => {
            assert!(
                matches!($read.await, Err(StoreError::NotFound(_))),
                stringify!($read)
            );
        };
    }
    unavailable!(store.prepare_session(id));
    unavailable!(store.validate_session(id));
    unavailable!(store.read_domain_request(id, &DomainRequestId::new("request").unwrap()));
    unavailable!(store.read_queue_slot(id, &QueueSlotId::new("slot").unwrap()));
    unavailable!(store.read_queue_mutation(id, &QueueOperationId::new("mutation").unwrap()));
    unavailable!(store.queue_mutation_count(id));
    unavailable!(store.active_activation(id));
    unavailable!(store.resolve_fork_boundary(
        id,
        &rsi_agent_session_protocol::ForkPoint::before(&turn),
        ForkTurnSelection::None
    ));
}

#[tokio::test]
async fn record_pages_isolate_families_and_parent_reservations() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let parent = SessionId::new("parent").unwrap();
    {
        let mut slot = store.test_catalog().writer.lock().unwrap();
        let connection = slot.connection.as_mut().unwrap();
        connection
            .execute_batch(
                r#"INSERT INTO store_records VALUES
                ('po:done', '{"c":9}'),
                ('cd:done', '{"st":"deleted"}'),
                ('aa:a', '{"p":"parent","ph":"waiting","rb":1}'),
                ('aa:b', '{"p":"parent","ph":"running"}'),
                ('aa:c', '{"p":"other","ph":"running","rb":1}'),
                ('an:z', '{"p":"parent","t":"task","path":[1]}'),
                ('pm:parent'||char(1)||'user', '{"src":"user"}'),
                ('pm:q'||char(1)||'user', '{"src":"user"}')"#,
            )
            .unwrap();
        assert_eq!(append::mailbox_slots(connection, &parent).unwrap(), 2);
        offline_maintenance::require_settled(connection).unwrap();
        connection
            .execute_batch(
                r#"INSERT INTO store_records VALUES
            ('po:purge', '{"c":0}'), ('cd:collect', '{"st":"deleting"}')"#,
            )
            .unwrap();
        assert!(matches!(
            offline_maintenance::require_settled(connection),
            Err(StoreError::Unsupported(_))
        ));
    }
    let children = store.list_agent_children(&parent, None, 4).await.unwrap();
    assert_eq!(children.children.len(), 1);
    assert_eq!(children.children[0].session_id.as_str(), "z");
    let waiting = store.list_waiting_activations(None, 4).await.unwrap();
    assert_eq!(waiting.sessions, [SessionId::new("a").unwrap()]);
    assert_eq!(store.pending_purges(None, 4).await.unwrap(), ["purge"]);
    assert_eq!(
        store.pending_cas_collections(None, 4).await.unwrap(),
        ["collect"]
    );
}

#[test]
fn pending_recovery_seeks_each_family_in_one_sparse_index() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let mut slot = store.test_catalog().writer.lock().unwrap();
    let connection = slot.connection.as_mut().unwrap();
    let sql = catalog_records::PENDING_KEYS_SQL;
    let mut plan = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .unwrap();
    for (prefix, end) in [("po:", "po;"), ("cd:", "cd;")] {
        let detail = plan
            .query_row(params![prefix, "", end, 256], |row| row.get::<_, String>(3))
            .unwrap();
        assert!(
            detail.contains("INDEX pending_records (record_key>? AND record_key<?)"),
            "{detail}"
        );
    }
}

#[tokio::test]
async fn garbage_collection_disposes_corrupt_unreferenced_bytes() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    for (index, damaged) in [b"different".as_slice(), b"x".as_slice()]
        .into_iter()
        .enumerate()
    {
        drop(
            store
                .put_cas(format!("original-{index}").into_bytes())
                .await
                .unwrap(),
        );
        let target = store.preview_cas_gc(1).await.unwrap().remove(0);
        let path = root.path().join("cas").join(&target.object.sha256);
        std::fs::write(&path, damaged).unwrap();
        let operation = format!("damaged-{index}");
        assert!(
            store
                .collect_cas(&operation, target.clone())
                .await
                .unwrap()
                .complete
        );
        assert!(!path.exists());
        assert!(
            store
                .collect_cas(&operation, target)
                .await
                .unwrap()
                .complete
        );
    }
    assert!(
        store
            .pending_cas_collections(None, 256)
            .await
            .unwrap()
            .is_empty()
    );
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
}

#[tokio::test]
async fn empty_reference_sets_allocate_no_rows_and_ignore_equivalent_header_encoding() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "edge-free", 3).await;
    {
        let slot = store.test_catalog().writer.lock().unwrap();
        let connection = slot.connection.as_ref().unwrap();
        let count: u32 = connection
            .query_row("SELECT COUNT(*) FROM reference_edges", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
        assert_eq!(connection.execute("UPDATE sessions SET header_json=header_json || ' ' WHERE session_id='edge-free'", []).unwrap(), 1);
    }
    assert!(
        store
            .preview_purge(&request)
            .await
            .unwrap()
            .blockers
            .is_empty()
    );
}

#[tokio::test]
async fn rolled_back_writes_preserve_coverage_but_committed_errors_do_not() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    seed(&store, "rollback-proof", 1).await;
    store.validate_references().await.unwrap();
    for _ in 0..3 {
        let result: Result<()> = store
            .with_writer(|connection| {
                let tx = connection.transaction().map_err(sql_error)?;
                tx.execute(EXTRA_EDGE, params!["rollback-proof", "header", 0])
                    .map_err(sql_error)?;
                Err(StoreError::Invalid("rollback after statements".into()))
            })
            .await;
        assert!(matches!(result, Err(StoreError::Invalid(_))));
        store.validate_references().await.unwrap();
    }
    assert_eq!(store.inner.reference_audits.load(Ordering::Relaxed), 1);
    let result: Result<()> = store
        .with_writer(|connection| {
            connection
                .execute(EXTRA_EDGE, params!["rollback-proof", "header", 0])
                .map_err(sql_error)?;
            Err(StoreError::Io("acknowledgement lost".into()))
        })
        .await;
    assert!(result.is_err());
    assert!(matches!(
        store.validate_references().await,
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn proof_stamp_cannot_skip_an_external_commit_between_entry_observations() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    seed(&store, "stamp-gap", 1).await;
    store.validate_references().await.unwrap();
    {
        let mut slot = store.test_catalog().writer.lock().unwrap();
        let connection = slot.connection.as_mut().unwrap();
        let audit = store.inner.reference_audit.get().unwrap();
        audit.check_cached(connection).unwrap();
        let external = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        external
            .execute(EXTRA_EDGE, params!["stamp-gap", "header", 0])
            .unwrap();
        let _newer_observation = audit.stamp(connection).unwrap();
        audit.after_write(connection, true).unwrap();
    }
    assert!(matches!(
        store.preview_cas_gc(1).await,
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
async fn reference_audit_is_not_reused_after_reopen_or_external_database_changes() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    seed(&store, "external-change", 1).await;
    assert!(store.preview_cas_gc(1).await.unwrap().is_empty());
    assert_eq!(store.inner.reference_audits.load(Ordering::Relaxed), 1);
    drop(store);

    let store = SqliteStore::open(root.path()).unwrap();
    assert_eq!(store.inner.reference_audits.load(Ordering::Relaxed), 0);
    assert!(store.preview_cas_gc(1).await.unwrap().is_empty());
    assert_eq!(store.inner.reference_audits.load(Ordering::Relaxed), 1);
    let external = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    assert_eq!(
        external
            .execute(EXTRA_EDGE, params!["external-change", "header", 0],)
            .unwrap(),
        1
    );
    assert!(matches!(
        store.preview_cas_gc(1).await,
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(store.inner.reference_audits.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn reference_audit_is_shared_across_gc_and_strict_appends_but_not_untracked_changes() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    seed(&store, "surviving-history", 30).await;
    for i in 0..16 {
        drop(
            store
                .put_cas(format!("unreferenced-{i}").into_bytes())
                .await
                .unwrap(),
        );
    }
    // Holding the cold-validation lane must not block a maintenance audit.
    let cold = store.inner.validation_admission.acquire().await.unwrap();
    let targets = tokio::time::timeout(Duration::from_secs(3), store.preview_cas_gc(256))
        .await
        .unwrap()
        .unwrap();
    drop(cold);
    assert_eq!(targets.len(), 16);
    for (i, target) in targets.into_iter().enumerate() {
        assert!(
            store
                .collect_cas(&format!("collect-{i}"), target)
                .await
                .unwrap()
                .complete
        );
    }
    seed(&store, "typed-append", 1).await;
    assert!(store.preview_cas_gc(256).await.unwrap().is_empty());
    assert_eq!(store.inner.reference_audits.load(Ordering::Relaxed), 1);
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_ref()
        .unwrap()
        .execute(EXTRA_EDGE, params!["typed-append", "header", 0])
        .unwrap();
    assert!(matches!(
        store.preview_cas_gc(256).await,
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(store.inner.reference_audits.load(Ordering::Relaxed), 2);
}
#[tokio::test]
async fn retirement_refuses_a_preexisting_claim_on_the_selected_log() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "claimed-log", 1).await;
    let operation = request.operation_id.clone();
    store.begin_purge(request).await.unwrap().unwrap();
    store
        .with_writer(|db| {
            db.execute(
                "INSERT INTO store_records VALUES (?1, 'other-operation')",
                [catalog_records::fr_key("claimed-log", 0)],
            )
            .map_err(sql_error)?;
            Ok(())
        })
        .await
        .unwrap();
    let batch = store.purge_batch(operation.as_str()).await;
    assert!(matches!(batch, Err(StoreError::Corrupt(_))), "{batch:?}");
    assert_eq!(
        store
            .purge_status(operation.as_str())
            .await
            .unwrap()
            .unwrap()
            .deleted_records,
        0
    );
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn retiring_index_pages_deletes_one_admitted_prefix_and_resumes_before_the_header() {
    static RECHECKS: AtomicU64 = AtomicU64::new(0);
    static DELETES: AtomicU64 = AtomicU64::new(0);
    fn count(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(statement, _) = event {
            let sql = statement.sql();
            if sql.starts_with("DELETE FROM session_index_pages") {
                DELETES.fetch_add(1, Ordering::Relaxed);
            } else if sql.starts_with("SELECT EXISTS(") && sql.contains("JOIN sessions s") {
                RECHECKS.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "page-prefix", 1).await;
    let operation = request.operation_id.clone();
    store.begin_purge(request).await.unwrap().unwrap();
    // These rows exercise page retirement after all canonical bodies.
    store
        .with_writer(|db| {
            db.execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i<519)
             INSERT INTO session_index_pages SELECT 'page-prefix',i,zeroblob(3) FROM n",
            )
            .unwrap();
            db.trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(count))
                .unwrap();
            Ok(())
        })
        .await
        .unwrap();
    let first = store.purge_batch(operation.as_str()).await.unwrap();
    assert!(!first.complete);
    assert_eq!(first.deleted_records, 512);
    let (remaining, header_bytes) = store
        .with_reader(|db| {
            db.query_row(
                "SELECT count(*),octet_length(s.header_json)
             FROM sessions s JOIN session_index_pages p USING(session_id)
             WHERE session_id='page-prefix'",
                [],
                |row| Ok((row.get::<_, u32>(0)?, row.get::<_, u32>(1)?)),
            )
            .map_err(sql_error)
        })
        .await
        .unwrap();
    assert_eq!(remaining, 11);
    assert_eq!(RECHECKS.load(Ordering::Relaxed), 0);
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    let last = store.purge_batch(operation.as_str()).await.unwrap();
    assert!(last.complete);
    assert_eq!(
        last.deleted_records - first.deleted_records,
        u64::from(remaining) + 1
    );
    assert_eq!(
        last.deleted_payload_bytes - first.deleted_payload_bytes,
        u64::from(3 * remaining + header_bytes)
    );
    assert_eq!(DELETES.load(Ordering::Relaxed), 1);
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn purge_selects_all_active_kinds_in_one_bounded_operation_scan() {
    static SELECTIONS: AtomicU64 = AtomicU64::new(0);
    fn count(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(statement, _) = event
            && statement.sql().starts_with("SELECT r.record_key,")
        {
            SELECTIONS.fetch_add(1, Ordering::Relaxed);
        }
    }
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "target", 1).await;
    let sibling = seed(&store, "target2", 1).await;
    let operation = request.operation_id.clone();
    store.begin_purge(request).await.unwrap().unwrap();
    store.begin_purge(sibling).await.unwrap().unwrap();
    // Isolate key selection. Jobs and inbox entries would block real admission.
    store
        .with_writer(|db| {
            for session in ["target", "target2"] {
                for key in [
                    catalog_records::an_key(session),
                    catalog_records::aa_key(session),
                    catalog_records::ot_key(session, 1),
                    catalog_records::pm_key(session, "message"),
                    catalog_records::dh_key(session, "domain"),
                ] {
                    db.execute("INSERT INTO store_records VALUES(?1,'{}')", [key])
                        .unwrap();
                }
            }
            db.execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<509)
             INSERT INTO store_records SELECT 'dh:target'||char(1)||i,'{}' FROM n",
            )
            .unwrap();
            db.trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(count))
                .unwrap();
            Ok(())
        })
        .await
        .unwrap();
    let first = store.purge_batch(operation.as_str()).await.unwrap();
    assert!(!first.complete);
    assert_eq!(first.deleted_records, 512);
    let last = store.purge_batch(operation.as_str()).await.unwrap();
    assert!(last.complete);
    assert_eq!(last.deleted_records, 514 + 4);
    let active: i64 = store
        .with_reader(|db| {
            db.query_row(
                "SELECT COUNT(*) FROM store_records
                     WHERE substr(record_key,1,3) IN ('aa:','an:','dh:','pm:','ot:')
                       AND substr(record_key,4,7)='target2'",
                [],
                |row| row.get(0),
            )
            .map_err(sql_error)
        })
        .await
        .unwrap();
    assert_eq!(active, 5);
    assert_eq!(SELECTIONS.load(Ordering::Relaxed), 2);
}

#[test]
fn purge_selection_uses_session_and_operation_indexes_without_a_global_sort() {
    use rusqlite::StatementStatus::RePrepare;

    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let mut slot = store.test_catalog().writer.lock().unwrap();
    let connection = slot.connection.as_mut().unwrap();
    for analyzed in [false, true] {
        if analyzed {
            connection.execute_batch("ANALYZE").unwrap();
        }
        let plan = |sql: &str, args: &[&dyn rusqlite::ToSql]| {
            connection
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map(args, |row| row.get::<_, String>(3))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
                .join("\n")
        };
        let active = plan(&crate::maintenance::ACTIVE_RECORDS, &[&"operation"]);
        assert!(active.contains("operation_tombstones"), "{active}");
        assert_eq!(
            active.matches("SEARCH r USING PRIMARY KEY").count(),
            5,
            "{active}"
        );
        let pages = plan(crate::maintenance::INDEX_PAGES, &[&"session", &512]);
        assert!(
            pages.contains("SEARCH session_index_pages USING PRIMARY KEY"),
            "{pages}"
        );
        for sql in [active, pages] {
            assert!(!sql.contains("TEMP B-TREE"), "{sql}");
        }
        let mut active = connection
            .prepare(&crate::maintenance::ACTIVE_RECORDS)
            .unwrap();
        let mut pages = connection.prepare(crate::maintenance::INDEX_PAGES).unwrap();
        for id in ["a", "b", "c"] {
            assert!(!active.exists([id]).unwrap());
            assert!(!pages.exists(params![id, 512]).unwrap());
        }
        assert_eq!(active.get_status(RePrepare), 0);
        assert_eq!(pages.get_status(RePrepare), 0);
    }
}

fn inject_claim(store: &SqliteStore, key: &str, operation: &str) {
    let writer = store.test_catalog().writer.lock().unwrap();
    writer
        .connection
        .as_ref()
        .unwrap()
        .execute(
            "INSERT INTO store_records VALUES(?1,?2)",
            params![key, operation],
        )
        .unwrap();
}

async fn seed_checkpoint(store: &SqliteStore) -> SessionId {
    let target = seed(store, "unselected", 1).await.targets.pop().unwrap();
    store
        .write_context_checkpoint(WriteContextCheckpoint {
            session_id: target.session_id.clone(),
            expected_durable_seq: 2,
            checkpoint: StoredContextCheckpoint {
                header_fingerprint: target.header_sha256,
                through_seq: 2,
                bytes: rsi_api_protocol::ByteBudget::default()
                    .copy(b"current checkpoint")
                    .unwrap(),
            },
        })
        .await
        .unwrap();
    target.session_id
}

#[tokio::test]
async fn recovery_refuses_noncanonical_claims_before_deletion() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "selected", 1).await;
    let id = request.targets[0].session_id.clone();
    let operation = request.operation_id.clone();
    store.begin_purge(request).await.unwrap().unwrap();
    inject_claim(
        &store,
        &format!("fr:{}\x01000000000000000A", id.as_str()),
        operation.as_str(),
    );
    let result = store.purge_batch(operation.as_str()).await;
    assert!(matches!(result, Err(StoreError::Corrupt(_))), "{result:?}");
    assert_eq!(
        store
            .purge_status(operation.as_str())
            .await
            .unwrap()
            .unwrap()
            .deleted_records,
        0
    );
}

#[tokio::test]
async fn purge_recovery_preserves_a_checkpoint_outside_the_selection() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_checkpoint(&store).await;
    let path = session_log::session_checkpoint_path(root.path(), &id, 1);
    let original = std::fs::read(&path).unwrap();
    let request = seed(&store, "selected", 1).await;
    let operation = request.operation_id.clone();
    store.begin_purge(request).await.unwrap().unwrap();
    inject_claim(
        &store,
        &catalog_records::fr_key(id.as_str(), 1),
        operation.as_str(),
    );
    drop(store);
    let reopened = SqliteStore::open(root.path()).unwrap();
    let batch = reopened.purge_batch(operation.as_str()).await;
    assert_eq!(std::fs::read(&path).ok(), Some(original), "{batch:?}");
    assert!(matches!(batch, Err(StoreError::Corrupt(_))));
    assert_eq!(
        reopened
            .purge_status(operation.as_str())
            .await
            .unwrap()
            .unwrap()
            .deleted_records,
        0
    );
}

#[tokio::test]
async fn a_log_owned_by_another_operation_survives_recovery() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "selected", 1).await;
    let operation = request.operation_id.clone();
    store.begin_purge(request).await.unwrap().unwrap();
    let prior = seed(&store, "prior", 1).await;
    let prior_id = prior.operation_id.clone();
    let id = prior.targets[0].session_id.clone();
    store.begin_purge(prior).await.unwrap().unwrap();
    assert!(store.purge_batch(prior_id.as_str()).await.unwrap().complete);
    let path = session_log::session_log_path(root.path(), &id);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"unrelated log").unwrap();
    inject_claim(
        &store,
        &catalog_records::fr_key(id.as_str(), 0),
        operation.as_str(),
    );
    let batch = store.purge_batch(operation.as_str()).await;
    assert!(matches!(batch, Err(StoreError::Corrupt(_))), "{batch:?}");
    assert_eq!(std::fs::read(&path).unwrap(), b"unrelated log");
}

#[tokio::test]
async fn exclusive_recovery_keeps_the_selected_checkpoint() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_checkpoint(&store).await;
    let path = session_log::session_checkpoint_path(root.path(), &id, 1);
    let original = std::fs::read(&path).unwrap();
    inject_claim(&store, &catalog_records::fr_key(id.as_str(), 1), "");
    drop(store);
    let reopened = SqliteStore::open(root.path());
    assert_eq!(std::fs::read(&path).ok(), Some(original));
    assert!(matches!(reopened, Err(StoreError::Corrupt(_))));
}

#[tokio::test]
async fn maximum_checkpoint_purges_in_bounded_batches_and_offline_maintenance_recovers() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let mut request = seed(&store, &"a".repeat(256), 1).await;
    request.operation_id =
        rsi_agent_store_protocol::MaintenanceOperationId::new("checkpoint-max").unwrap();
    request
        .targets
        .extend(seed(&store, "checkpoint-b", 1).await.targets);
    for (index, target) in request.targets.iter().enumerate() {
        let length = if index == 0 {
            MAXIMUM_CONTEXT_CHECKPOINT_BYTES
        } else {
            128 * 1024
        };
        // The purge limit counts physical blob bytes. Keep these fixtures
        // incompressible so their stored payload crosses the transaction limit.
        let reservation = rsi_api_protocol::ByteBudget::new(length)
            .unwrap()
            .reserve(length)
            .unwrap();
        let mut bytes = vec![0; length];
        let mut state = 1_u64;
        for chunk in bytes.chunks_exact_mut(8) {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            chunk.copy_from_slice(&state.to_le_bytes());
        }
        store
            .write_context_checkpoint(WriteContextCheckpoint {
                session_id: target.session_id.clone(),
                expected_durable_seq: 2,
                checkpoint: StoredContextCheckpoint {
                    header_fingerprint: target.header_sha256.clone(),
                    through_seq: 2,

                    bytes: reservation.retain_vec(bytes).unwrap(),
                },
            })
            .await
            .unwrap();
    }
    let mut receipt = store.begin_purge(request.clone()).await.unwrap().unwrap();
    let mut batches = 0;
    let mut largest_batch = 0;
    while !receipt.complete {
        let next = store
            .purge_batch(request.operation_id.as_str())
            .await
            .unwrap();
        assert!(next.deleted_records > receipt.deleted_records);
        assert!(next.deleted_records - receipt.deleted_records <= 512);
        largest_batch =
            largest_batch.max(next.deleted_payload_bytes - receipt.deleted_payload_bytes);
        receipt = next;
        batches += 1;
        assert!(batches < 5);
    }
    assert!(
        batches >= 2,
        "checkpoint payloads must split across transactions"
    );
    assert_eq!(largest_batch, 64 * 1024 * 1024 + 384);
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
    SqliteStore::compact(root.path()).unwrap();
}

#[tokio::test]
async fn turn_outline_keeps_global_numbers_when_a_window_splits_a_cold_turn() {
    use rsi_agent_store_protocol::{MAXIMUM_STORE_FACT_PAGE_BYTES, StoreTurnExcerpt};
    use std::num::NonZeroU64;

    let root = private_tempdir();
    let id = SessionId::new("outline-index").unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    seed(&store, id.as_str(), 45).await;
    let path = root.path().to_owned();
    store
        .with_writer(move |db| session_log::seal_all_open_tails(db, &path))
        .await
        .unwrap();
    log_tamper::spill_history_page(&store, &id).await;
    drop(store);

    let store = SqliteStore::open(root.path()).unwrap();
    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let state = session_log::load_any_session_log_state(&db, &id).unwrap();
    assert_eq!(
        state.index.first_turn_ord, 45,
        "the window must cover archived Turns"
    );
    for (before, expected) in [(0, 43), (5, 0), (6, 1)] {
        let page = store
            .read_conversation_facts_before(&id, before, 3, MAXIMUM_STORE_FACT_PAGE_BYTES)
            .await
            .unwrap();
        assert_eq!(page.earlier_turns, expected);
    }
    for number in [3, 45] {
        let item = store
            .read_turn_excerpt(&id, NonZeroU64::new(number).unwrap())
            .await
            .unwrap();
        assert_eq!(item.seq, number * 2 - 1);
        assert!(
            item.prompt
                .as_ref()
                .is_some_and(StoreTurnExcerpt::is_prompt)
        );
        assert!(item.response.is_none());
    }
    assert!(matches!(
        store
            .read_turn_excerpt(&id, NonZeroU64::new(46).unwrap())
            .await,
        Err(StoreError::Invalid(_))
    ));
}

async fn seed(store: &dyn SessionStore, id: &str, turns: u64) -> PurgeRequest {
    seed_header(store, test_header(id), turns).await
}
async fn seed_header(store: &dyn SessionStore, header: SessionHeader, turns: u64) -> PurgeRequest {
    for index in 0..turns {
        let turn = TurnId::new(format!("turn-{index}")).unwrap();
        let accepted = SessionFact::new(
            index * 2 + 1,
            index * 2 + 1,
            SessionFactBody::TurnAccepted {
                turn_id: turn.clone(),
                text: "maintenance fixture".into(),
                model: None,
                reasoning_effort: None,
                sandbox: SandboxMode::WorkspaceWrite,
                require_approval: false,
            },
        )
        .unwrap();
        let terminal = SessionFact::new(
            index * 2 + 2,
            index * 2 + 2,
            SessionFactBody::TurnTerminal {
                turn_id: turn.clone(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
        )
        .unwrap();
        store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: header.session_id().clone(),
                    expected_fact_seq: index * 2,
                    expected_control_seq: index,
                    header: (index == 0).then(|| header.clone()),
                    facts: vec![Arc::new(accepted), Arc::new(terminal)],
                    controls: vec![
                        AgentControlRecord::new(
                            index + 1,
                            index * 2 + 2,
                            AgentControlRecordBody::TurnBoundaryRecorded {
                                turn_id: turn,
                                terminal_fact_seq: index * 2 + 2,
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
    }
    PurgeRequest {
        operation_id: rsi_agent_store_protocol::MaintenanceOperationId::new(format!(
            "purge-{:x}",
            Sha256::digest(header.session_id().as_str())
        ))
        .unwrap(),
        targets: vec![PurgeTarget {
            session_id: header.session_id().clone(),
            header_sha256: header.fingerprint().to_owned(),
            fact_seq: turns * 2,
            control_seq: turns,
        }],
    }
}
async fn assert_retired_reads(store: &SqliteStore, id: &SessionId) {
    assert!(matches!(
        store.header(id).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        store.attachment_header(id).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        store.prepare_session(id).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        store
            .contains_model_intent(
                id,
                &TurnId::new("turn-0").unwrap(),
                &rsi_agent_session_protocol::EffectId::new("model").unwrap()
            )
            .await,
        Err(StoreError::NotFound(_))
    ));
    assert_eq!(
        store
            .session_activity_summaries(std::slice::from_ref(id))
            .await
            .unwrap(),
        vec![None]
    );
}

#[tokio::test]
async fn purge_restarts_between_bounded_batches_and_rejects_old_proofs_and_resurrection() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "bounded-purge", 200).await;
    let id = request.targets[0].session_id.clone();
    let summaries = store
        .session_activity_summaries(std::slice::from_ref(&id))
        .await
        .unwrap();
    let row = summaries[0].as_ref().unwrap();
    assert_eq!((row.durable_fact_seq, row.durable_control_seq), (400, 200));
    let pin = store.prepare_session(&id).await.unwrap();
    assert!(store.attachment_header(&id).await.is_ok());
    assert!(
        store
            .preview_purge(&request)
            .await
            .unwrap()
            .blockers
            .is_empty()
    );
    assert!(
        !store
            .begin_purge(request.clone())
            .await
            .unwrap()
            .unwrap()
            .complete
    );
    assert_retired_reads(&store, &id).await;
    let mut reused = request.clone();
    reused.targets[0].fact_seq += 1;
    assert!(matches!(
        store.begin_purge(reused).await,
        Err(StoreError::Invalid(_))
    ));
    let first = store
        .purge_batch(request.operation_id.as_str())
        .await
        .unwrap();
    assert_eq!(first.deleted_records, 512);
    assert!(!first.complete);
    drop(pin);
    drop(store);
    let mut expected = first;
    expected.free_pages = closed_free_pages(root.path());
    let store = SqliteStore::open(root.path()).unwrap();
    assert_eq!(
        store.begin_purge(request.clone()).await.unwrap().unwrap(),
        expected
    );
    let final_receipt = store
        .purge_batch(request.operation_id.as_str())
        .await
        .unwrap();
    assert!(final_receipt.complete);
    assert_eq!(
        store
            .purge_batch(request.operation_id.as_str())
            .await
            .unwrap(),
        final_receipt
    );
    let restored = store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 0,
            header: Some(test_header(id.as_str())),
            facts: vec![Arc::new(test_fact(1))],
        })
        .await;
    assert!(matches!(restored, Err(StoreError::NotFound(_))));
    assert_retired_reads(&store, &id).await;
}
#[tokio::test]
async fn purge_refuses_changed_versions_and_extra_reference_edges_before_retirement() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "changed-purge", 1).await;
    assert!(
        store
            .preview_purge(&request)
            .await
            .unwrap()
            .blockers
            .is_empty()
    );
    let mut changed = request.clone();
    changed.targets[0].fact_seq += 1;
    assert!(
        !store
            .preview_purge(&changed)
            .await
            .unwrap()
            .blockers
            .is_empty()
    );
    store.test_catalog().writer.lock().unwrap().connection.as_ref().unwrap().execute("INSERT INTO reference_edges(source_key,target_key,target_bytes) VALUES('changed-purge' || char(1) || 'h0000000000000000','0:invented',0)",[]).unwrap();
    assert!(matches!(
        store.begin_purge(request.clone()).await,
        Err(StoreError::Corrupt(_))
    ));
    assert!(
        store
            .purge_status(request.operation_id.as_str())
            .await
            .unwrap()
            .is_none()
    );
    assert!(store.header(&request.targets[0].session_id).await.is_ok());
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "One fixture checks independent blockers and absence of retirement side effects."
)]
async fn purge_blockers_are_exact_and_refusals_do_not_latch_cached_proof_checks() {
    use rsi_agent_session_protocol::{
        AgentPath, ForkOrigin, ForkTurnSelection, SessionProtectionScope,
    };
    use rsi_agent_store_protocol::PurgeBlocker;
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let parent = seed(&store, "parent", 1).await;
    let child_header = test_header("child")
        .with_fork_origin(ForkOrigin {
            parent: rsi_agent_session_protocol::HistoryOrigin {
                parent_session_id: parent.targets[0].session_id.clone(),
                parent_header_fingerprint: parent.targets[0].header_sha256.clone(),
                point: rsi_agent_session_protocol::ForkPoint::BeforeTurn {
                    turn_id: TurnId::new("turn-0").unwrap(),
                },
                resolved_after_seq: 0,
                resolved_fact_seq: 0,
                resolved_control_seq: 0,
                requested_turns: ForkTurnSelection::None,
                effective_turns: 0,
            }
            .into(),
            root_session_id: parent.targets[0].session_id.clone(),
            path: AgentPath::new(vec![1]).unwrap(),
            task_name: "child".into(),
        })
        .unwrap();
    let child = seed_header(&store, child_header, 1).await;
    let referenced = vec![PurgeBlocker::Referenced {
        source: Some(child.targets[0].session_id.clone()),
        target: parent.targets[0].session_id.clone(),
    }];
    assert_eq!(
        store.preview_purge(&parent).await.unwrap().blockers,
        referenced
    );
    assert_eq!(
        store
            .begin_purge(parent.clone())
            .await
            .unwrap()
            .unwrap_err()
            .blockers,
        referenced
    );
    let protected = seed_header(
        &store,
        test_header("protected")
            .with_protection(SessionProtectionScope::new("fixture", "owner").unwrap())
            .unwrap(),
        1,
    )
    .await;
    assert_eq!(
        store
            .begin_purge(protected.clone())
            .await
            .unwrap()
            .unwrap_err()
            .blockers,
        vec![PurgeBlocker::ProductOwned {
            session_id: protected.targets[0].session_id.clone()
        }]
    );
    let header = test_header("busy");
    store
        .append(AppendBatch {
            session_id: header.session_id().clone(),
            expected_seq: 0,
            header: Some(header.clone()),
            facts: vec![Arc::new(test_fact(1))],
        })
        .await
        .unwrap();
    let busy = PurgeRequest {
        operation_id: rsi_agent_store_protocol::MaintenanceOperationId::new("busy-purge").unwrap(),
        targets: vec![PurgeTarget {
            session_id: header.session_id().clone(),
            header_sha256: header.fingerprint().to_owned(),
            fact_seq: 1,
            control_seq: 0,
        }],
    };
    assert_eq!(
        store.begin_purge(busy).await.unwrap().unwrap_err().blockers,
        vec![PurgeBlocker::Busy {
            session_id: header.session_id().clone()
        }]
    );
    assert!(
        !store
            .inner
            .retirement_started
            .load(std::sync::atomic::Ordering::Acquire)
    );
    assert!(
        store
            .purge_status(parent.operation_id.as_str())
            .await
            .unwrap()
            .is_none()
    );
    let mut together = parent;
    together.targets.extend(child.targets);
    together
        .targets
        .sort_by(|a, b| a.session_id.cmp(&b.session_id));
    assert!(store.begin_purge(together).await.unwrap().is_ok());
    assert!(
        store
            .inner
            .retirement_started
            .load(std::sync::atomic::Ordering::Acquire)
    );
}

#[tokio::test]
async fn cas_collection_respects_publication_ownership_and_old_receipts_cannot_delete_republication()
 {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let bytes = b"retained publication".to_vec();
    let prepared = store.put_cas(bytes.clone()).await.unwrap();
    let target = store.preview_cas_gc(8).await.unwrap().remove(0);
    assert_eq!(target.object, *prepared.reference());
    assert!(matches!(
        store.collect_cas("collect-first", target.clone()).await,
        Err(StoreError::ReadCapacity)
    ));
    let read = store.retain_cas(&target.object).await.unwrap();
    drop(prepared);
    assert!(matches!(
        store.collect_cas("collect-first", target.clone()).await,
        Err(StoreError::ReadCapacity)
    ));
    drop(read);
    let receipt = store
        .collect_cas("collect-first", target.clone())
        .await
        .unwrap();
    assert!(receipt.complete);
    assert!(!root.path().join("cas").join(&target.object.sha256).exists());
    assert!(matches!(
        store.retain_cas(&target.object).await,
        Err(StoreError::NotFound(_))
    ));
    let next = store.put_cas(bytes).await.unwrap();
    let next_target = store.preview_cas_gc(8).await.unwrap().remove(0);
    assert!(next_target.generation > target.generation);
    assert_eq!(
        store.collect_cas("collect-first", target).await.unwrap(),
        receipt
    );
    assert!(store.retain_cas(&next).await.is_ok());
}
#[tokio::test]
async fn interrupted_cas_deletion_rejects_readers_and_publishers_and_resumes_after_restart() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let bytes = b"deleting".to_vec();
    let prepared = store.put_cas(bytes.clone()).await.unwrap();
    drop(prepared);
    let target = store.preview_cas_gc(8).await.unwrap().remove(0);
    store.test_catalog().writer.lock().unwrap().connection.as_ref().unwrap().execute("INSERT INTO store_records(record_key,payload) VALUES('cd:interrupted',?1)",[serde_json::json!({"sha": target.object.sha256, "len": target.object.byte_len, "gen": target.generation, "st": "deleting"}).to_string()]).unwrap();
    seed(&store, "unrelated-gc", 1).await;
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_ref()
        .unwrap()
        .execute(EXTRA_EDGE, params!["unrelated-gc", "header", 0])
        .unwrap();
    assert!(matches!(
        store.preview_cas_gc(8).await,
        Err(StoreError::Corrupt(_))
    ));
    assert!(matches!(
        store.retain_cas(&target.object).await,
        Err(StoreError::ReadCapacity)
    ));
    assert!(matches!(
        store.put_cas(bytes).await,
        Err(StoreError::ReadCapacity)
    ));
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(
        store
            .collect_cas("interrupted", target)
            .await
            .unwrap()
            .complete
    );
}
#[tokio::test]
async fn interrupted_purge_revalidates_surviving_reference_edges() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "retiring-corruption", 200).await;
    store.begin_purge(request.clone()).await.unwrap().unwrap();
    let receipt = store
        .purge_batch(request.operation_id.as_str())
        .await
        .unwrap();
    assert!(!receipt.complete);
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_ref()
        .unwrap()
        .execute(EXTRA_EDGE, params!["retiring-corruption", "header", 0])
        .unwrap();
    assert!(matches!(
        store.purge_batch(request.operation_id.as_str()).await,
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(
        store
            .purge_status(request.operation_id.as_str())
            .await
            .unwrap()
            .unwrap(),
        receipt
    );
}

#[tokio::test]
async fn reference_rebuild_and_compact_are_explicit_and_exclusive() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "rebuild", 12).await;
    assert!(matches!(
        SqliteStore::compact(root.path()),
        Err(StoreError::WriterLocked)
    ));
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_ref()
        .unwrap()
        .execute(EXTRA_EDGE, params!["rebuild", "header", 0])
        .unwrap();
    assert!(matches!(
        store.preview_purge(&request).await,
        Err(StoreError::Corrupt(_))
    ));
    drop(store);
    assert_eq!(
        SqliteStore::rebuild_reference_index(root.path()).unwrap(),
        37
    );
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(
        store
            .preview_purge(&request)
            .await
            .unwrap()
            .blockers
            .is_empty()
    );
    store.begin_purge(request.clone()).await.unwrap().unwrap();
    assert!(
        store
            .purge_batch(request.operation_id.as_str())
            .await
            .unwrap()
            .complete
    );
    drop(store);
    let compact = SqliteStore::compact(root.path()).unwrap();
    assert!(compact.after_bytes <= compact.before_bytes);
    SqliteStore::verify(root.path()).unwrap();
}

#[tokio::test]
async fn generated_memory_sqlite_paging_and_reopen_agree() {
    let mut random = 0x7465_726d_696e_616c_u64;
    for case in 0..32 {
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        let turns = 1 + (random >> 32) % 16;
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        let memory = rsi_agent_testkit::MemoryStore::default();
        let id = format!("generated-{case}");
        let request = seed(&store, &id, turns).await;
        seed(&memory, &id, turns).await;
        drop(store);
        let store = SqliteStore::open(root.path()).unwrap();
        let id = &request.targets[0].session_id;
        assert_eq!(
            store.header(id).await.unwrap(),
            memory.header(id).await.unwrap()
        );
        assert_eq!(
            store.read_watermarks(id).await.unwrap(),
            memory.read_watermarks(id).await.unwrap()
        );
        for after in [0, turns / 2, turns, turns * 2] {
            let size = 1 + usize::try_from(random % 7).unwrap();
            assert_eq!(
                store
                    .read_facts(
                        id,
                        after,
                        size,
                        rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
                    )
                    .await
                    .unwrap(),
                memory
                    .read_facts(
                        id,
                        after,
                        size,
                        rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
                    )
                    .await
                    .unwrap()
            );
            assert_eq!(
                store
                    .read_controls(
                        id,
                        after.min(turns),
                        size,
                        rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
                    )
                    .await
                    .unwrap(),
                memory
                    .read_controls(
                        id,
                        after.min(turns),
                        size,
                        rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
                    )
                    .await
                    .unwrap()
            );
        }
    }
}
#[tokio::test]
async fn cas_unlink_failure_keeps_deleting_and_missing_namespace_resume_is_idempotent() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let prepared = store.put_cas(b"gc-fault".to_vec()).await.unwrap();
    drop(prepared);
    let target = store.preview_cas_gc(1).await.unwrap().remove(0);
    let path = root.path().join("cas").join(&target.object.sha256);
    // A non-file entry cannot be turned into a successful deletion/publication.
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(store.collect_cas("fault", target.clone()).await.is_err());
    assert!(
        !store
            .cas_gc_status("fault")
            .await
            .unwrap()
            .unwrap()
            .complete
    );
    assert!(store.retain_cas(&target.object).await.is_err());
    // Crash after unlink but before metadata acknowledgement is also resumable.
    std::fs::remove_dir(path).unwrap();
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(store.collect_cas("fault", target).await.unwrap().complete);
}

#[tokio::test]
async fn mixed_domain_references_validate_rebuild_and_preserve_cas_roots() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (id, _, _) = super::inspection::seed_domain_references(&store).await;
    let header = store.header(&id).await.unwrap();
    let self_edges: u32 = store.test_catalog().writer.lock().unwrap().connection.as_ref().unwrap().query_row(
        "SELECT COUNT(*) FROM reference_edges WHERE substr(target_key, 1, 2) = '0:' AND substr(target_key, 3) = substr(source_key, 1, instr(source_key, char(1)) - 1)",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!(self_edges, 0, "the owner cannot block its own purge");
    assert!(store.preview_cas_gc(256).await.unwrap().is_empty());
    let watermarks = store.read_watermarks(header.session_id()).await.unwrap();
    let request = PurgeRequest {
        operation_id: rsi_agent_store_protocol::MaintenanceOperationId::new("mixed-preview")
            .unwrap(),
        targets: vec![PurgeTarget {
            session_id: header.session_id().clone(),
            header_sha256: header.fingerprint().to_owned(),
            fact_seq: watermarks.durable_fact_seq,
            control_seq: watermarks.durable_control_seq,
        }],
    };
    assert!(store.preview_purge(&request).await.unwrap().blockers.iter().any(|blocker| matches!(blocker, rsi_agent_store_protocol::PurgeBlocker::Busy { session_id } if session_id == &id)));
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
    {
        let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        assert!(
            connection
                .execute(
                    "DELETE FROM reference_edges WHERE substr(target_key, 1, 2) = '1:'",
                    []
                )
                .unwrap()
                > 0
        );
    }
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(_))
    ));
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(matches!(
        store.preview_cas_gc(256).await,
        Err(StoreError::Corrupt(_))
    ));
    drop(store);
    assert!(SqliteStore::rebuild_reference_index(root.path()).unwrap() > 0);
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(store.preview_cas_gc(256).await.unwrap().is_empty());
}

#[tokio::test]
async fn offline_verify_explicitly_refuses_pending_retirement() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "pending-verify", 1).await;
    store.begin_purge(request).await.unwrap().unwrap();
    drop(store);
    assert!(
        matches!(SqliteStore::verify(root.path()), Err(StoreError::Unsupported(message)) if message.contains("pending retirements"))
    );
    let inspected = SqliteStore::inspect_cas(
        root.path(),
        CasInspectionMode::Metadata,
        &tokio_util::sync::CancellationToken::new(),
        |_| std::ops::ControlFlow::Continue(()),
    );
    assert!(
        matches!(inspected.unwrap_err().source, StoreError::Unsupported(message) if message.contains("pending retirements"))
    );
}

#[tokio::test]
async fn purge_batches_do_not_replay_unrelated_history_and_reject_extra_retiring_coverage() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(matches!(
        store.purge_batch("unknown").await,
        Err(StoreError::NotFound(_))
    ));
    let request = seed(&store, "selected", 200).await;
    seed(&store, "unrelated", 32).await;
    store.begin_purge(request.clone()).await.unwrap().unwrap();
    let before = store
        .inner
        .control_decodes
        .load(std::sync::atomic::Ordering::Relaxed);
    let first = store
        .purge_batch(request.operation_id.as_str())
        .await
        .unwrap();
    assert!(!first.complete);
    assert_eq!(
        store
            .inner
            .control_decodes
            .load(std::sync::atomic::Ordering::Relaxed),
        before,
        "no live-history replay on a retiring batch"
    );
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_ref()
        .unwrap()
        .execute(EXTRA_EDGE, params!["selected", "fact", 999])
        .unwrap();
    assert!(matches!(
        store.purge_batch(request.operation_id.as_str()).await,
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(
        store
            .purge_status(request.operation_id.as_str())
            .await
            .unwrap()
            .unwrap(),
        first
    );
}

#[tokio::test]
async fn batches_defer_unselected_corruption_and_failed_barriers_preserve_session() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "bounded-verification", 600).await;
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_ref()
        .unwrap()
        .execute(EXTRA_EDGE, params!["bounded-verification", "header", 0])
        .unwrap();
    assert!(matches!(
        store.begin_purge(request.clone()).await,
        Err(StoreError::Corrupt(_))
    ));
    store
        .test_catalog().writer
        .lock()
        .unwrap().connection
        .as_ref()
        .unwrap()
        .execute(
            "DELETE FROM reference_edges WHERE source_key = 'bounded-verification' || char(1) || 'h0000000000000000' AND target_key = '0:invented'",
            [],
        )
        .unwrap();
    store.begin_purge(request.clone()).await.unwrap().unwrap();
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_ref()
        .unwrap()
        .execute(EXTRA_EDGE, params!["bounded-verification", "fact", 1200])
        .unwrap();
    // Only the selected rows may be decoded; later corruption fails its own batch.
    let mut previous = store
        .purge_batch(request.operation_id.as_str())
        .await
        .unwrap();
    assert_eq!(previous.deleted_records, 512);
    loop {
        match store.purge_batch(request.operation_id.as_str()).await {
            Ok(receipt) => {
                assert!(!receipt.complete);
                previous = receipt;
            }
            Err(StoreError::Corrupt(_)) => break,
            Err(error) => panic!("unexpected batch error: {error}"),
        }
    }
    assert_eq!(
        store
            .purge_status(request.operation_id.as_str())
            .await
            .unwrap()
            .unwrap(),
        previous
    );
}

#[tokio::test]
async fn cas_lease_checks_metadata_without_payload_io_and_read_still_authenticates() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let prepared = store.put_cas(b"verified".to_vec()).await.unwrap();
    let object = prepared.reference().clone();
    drop(prepared);
    std::fs::write(root.path().join("cas").join(&object.sha256), b"tampered").unwrap();
    let lease = store.retain_cas(&object).await.unwrap();
    rsi_agent_testkit::assert_metadata_only_cas_retention(&store, &object).await;
    let target = store.preview_cas_gc(1).await.unwrap().remove(0);
    assert!(matches!(
        store.collect_cas("leased", target).await,
        Err(StoreError::ReadCapacity)
    ));
    drop(lease);
}

#[test]
fn tombstone_not_in_uses_the_existing_primary_key_without_materialization() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let mut slot = store.test_catalog().writer.lock().unwrap();
    let connection = slot.connection.as_mut().unwrap();
    let mut statement = connection.prepare("EXPLAIN QUERY PLAN SELECT meta_json FROM sessions WHERE session_id=?1 AND NOT EXISTS (SELECT 1 FROM store_records WHERE record_key = 'st:' || ?1)").unwrap();
    let plan = statement
        .query_map(["selected"], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
        .join("\n");
    assert!(plan.contains("USING PRIMARY KEY (record_key=?)"), "{plan}");
    assert!(
        !plan.contains("SCAN store_records") && !plan.contains("LIST SUBQUERY"),
        "{plan}"
    );
    println!("{plan}");
}

#[tokio::test]
async fn pending_operations_can_be_discovered_paged_and_resumed_after_restart() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    for id in ["a", "b"] {
        let request = seed(&store, id, 1).await;
        store.begin_purge(request).await.unwrap().unwrap();
    }
    let object = store
        .put_cas(b"lost-operation".to_vec())
        .await
        .unwrap()
        .reference()
        .clone();
    store.test_catalog().writer.lock().unwrap().connection.as_ref().unwrap().execute("INSERT INTO store_records(record_key,payload) VALUES('cd:lost-gc',?1)", [serde_json::json!({"sha": object.sha256, "len": object.byte_len, "gen": 1, "st": "deleting"}).to_string()]).unwrap();
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    for limit in [0, 257] {
        assert!(matches!(
            store.pending_purges(None, limit).await,
            Err(StoreError::Invalid(_))
        ));
    }
    assert!(matches!(
        store.pending_cas_collections(Some(""), 1).await,
        Err(StoreError::Invalid(_))
    ));
    let first = store.pending_purges(None, 1).await.unwrap();
    assert_eq!(first.len(), 1);
    let second = store.pending_purges(Some(&first[0]), 1).await.unwrap();
    assert_eq!(second.len(), 1);
    assert!(first[0] < second[0]);
    assert!(
        store
            .pending_purges(Some(&second[0]), 1)
            .await
            .unwrap()
            .is_empty()
    );
    for id in first.into_iter().chain(second) {
        assert!(store.purge_binding(&id).await.unwrap().is_some());
        assert!(store.purge_batch(&id).await.unwrap().complete);
    }
    assert!(store.pending_purges(None, 256).await.unwrap().is_empty());
    let ids = store.pending_cas_collections(None, 256).await.unwrap();
    assert_eq!(ids, vec!["lost-gc"]);
    let receipt = store.cas_gc_status(&ids[0]).await.unwrap().unwrap();
    assert!(
        store
            .collect_cas(&ids[0], receipt.target)
            .await
            .unwrap()
            .complete
    );
    assert!(
        store
            .pending_cas_collections(None, 256)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn retirement_binding_checks_the_exact_selection_in_one_indexed_range() {
    for without_rowid in [false, true] {
        check_retirement_range(without_rowid).await;
    }
}

async fn check_retirement_range(without_rowid: bool) {
    use rusqlite::StatementStatus;
    static QUERIES: AtomicU64 = AtomicU64::new(0);
    static SCANS: AtomicI64 = AtomicI64::new(0);
    fn count(event: TraceEvent<'_>) {
        if let TraceEvent::Profile(statement, _) = event {
            QUERIES.fetch_add(1, Ordering::Relaxed);
            SCANS.fetch_add(
                i64::from(statement.get_status(StatementStatus::FullscanStep)),
                Ordering::Relaxed,
            );
        }
    }

    let root = private_tempdir();
    if without_rowid {
        install_session_layout(root.path(), ",WITHOUT ROWID");
    }
    let store = SqliteStore::open(root.path()).unwrap();
    let mut request = seed(&store, "a", 1).await;
    request.targets.extend(seed(&store, "b", 1).await.targets);
    let id = request.operation_id.clone();
    store.begin_purge(request).await.unwrap().unwrap();
    let mut slot = store.test_catalog().writer.lock().unwrap();
    let db = slot.connection.as_mut().unwrap();
    let raw: String = db
        .query_row(
            "SELECT payload FROM store_records WHERE record_key='po:' || ?1",
            [id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    let record = catalog_records::PurgeOperationRecord::decode(Some(&raw)).unwrap();
    let validate = |db: &Connection| {
        reference_index::validate_retirement_binding(db, id.as_str(), &record, &[])
    };
    db.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<512)
         INSERT INTO store_records
         SELECT 'st:old'||i, json_object('op','other'||i,'st','purged') FROM n;",
    )
    .unwrap();
    for analyzed in [false, true] {
        if analyzed {
            db.execute_batch("ANALYZE").unwrap();
        }
        db.trace_v2(TraceEventCodes::SQLITE_TRACE_PROFILE, Some(count))
            .unwrap();
        validate(db).unwrap();
        db.trace_v2(TraceEventCodes::empty(), None::<fn(TraceEvent<'_>)>)
            .unwrap();
        assert_eq!(QUERIES.swap(0, Ordering::Relaxed), 1, "analyzed={analyzed}");
        assert_eq!(SCANS.swap(0, Ordering::Relaxed), 0, "analyzed={analyzed}");
    }
    db.execute(
        "UPDATE store_records SET record_key='st:c' WHERE record_key='st:b'",
        [],
    )
    .unwrap();
    assert!(matches!(validate(db), Err(StoreError::Corrupt(_))));
}

#[cfg(unix)]
#[tokio::test]
async fn retirement_cannot_delete_controls_outside_the_admitted_tail() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "more-controls", 1).await;
    let id = request.targets[0].session_id.clone();
    let operation = request.operation_id.clone();
    store.begin_purge(request).await.unwrap().unwrap();
    let later = AgentControlRecord::new(2, 2, AgentControlRecordBody::InboxPaused).unwrap();
    {
        let writer = store.test_catalog().writer.lock().unwrap();
        let db = writer.connection.as_ref().unwrap();
        log_tamper::append_raw_control(
            root.path(),
            db,
            &id,
            2,
            2,
            &serde_json::to_string(&later).unwrap(),
        );
    }
    assert_retirement_refused(&store, operation.as_str()).await;
}

#[tokio::test]
async fn retirement_cannot_skip_controls_before_finishing_facts() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "control-cursor", 1).await;
    let operation = request.operation_id.clone();
    store.begin_purge(request).await.unwrap().unwrap();
    store.with_writer(|db| {
        db.execute(
            "UPDATE store_records SET payload=json_set(payload, '$.pc', 1) WHERE record_key='st:control-cursor'",
            [],
        ).unwrap();
        Ok(())
    }).await.unwrap();
    assert_retirement_refused(&store, operation.as_str()).await;
}

async fn assert_retirement_refused(store: &SqliteStore, operation: &str) {
    let before = store.purge_status(operation).await.unwrap().unwrap();
    let result = store.purge_batch(operation).await;
    assert!(matches!(result, Err(StoreError::Corrupt(_))), "{result:?}");
    assert_eq!(
        store.purge_status(operation).await.unwrap().unwrap(),
        before
    );
}

#[tokio::test]
async fn batch_rejects_tombstone_receipt_disagreement_before_mutation() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let request = seed(&store, "state-mismatch", 1).await;
    let original = store.begin_purge(request.clone()).await.unwrap().unwrap();
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap().connection
        .as_ref()
        .unwrap()
        .execute(
            "UPDATE store_records SET payload = json_set(payload, '$.st', 'purged') WHERE substr(record_key, 1, 3) = 'st:'",
            [],
        )
        .unwrap();
    let before = store
        .purge_status(request.operation_id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(before.complete, original.complete);
    assert_eq!(before.deleted_records, original.deleted_records);
    assert_eq!(before.deleted_payload_bytes, original.deleted_payload_bytes);
    assert!(matches!(
        store.purge_batch(request.operation_id.as_str()).await,
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(
        store
            .purge_status(request.operation_id.as_str())
            .await
            .unwrap()
            .unwrap(),
        before
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cold_audit_queues_a_concurrent_writer_and_publishes_before_releasing_it() {
    let root = private_tempdir();
    let store = Arc::new(SqliteStore::open(root.path()).unwrap());
    seed(store.as_ref(), "busy-audit", 2).await;
    let (started, entered) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let mut started = Some(started);
    let observed = Arc::downgrade(&store.inner);
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_mut()
        .unwrap()
        .progress_handler(
            1,
            Some(move || {
                if let Some(owner) = observed.upgrade()
                    && owner.reference_audits.load(Ordering::Relaxed) == 1
                    && let Some(started) = started.take()
                {
                    started.send(()).unwrap();
                    wait.recv().unwrap();
                }
                false
            }),
        )
        .unwrap();
    let audit = tokio::spawn({
        let store = store.clone();
        async move { store.validate_references().await }
    });
    entered.await.unwrap();
    let writer = tokio::spawn({
        let store = store.clone();
        async move {
            store
                .with_writer(|connection| {
                    connection
                        .execute("UPDATE sessions SET last_activity_ms=last_activity_ms", [])
                        .map_err(sql_error)?;
                    Ok(())
                })
                .await
        }
    });
    tokio::task::yield_now().await;
    assert!(!writer.is_finished());
    release.send(()).unwrap();
    audit.await.unwrap().unwrap();
    writer.await.unwrap().unwrap();
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_mut()
        .unwrap()
        .progress_handler(0, None::<fn() -> bool>)
        .unwrap();
    assert_eq!(store.inner.reference_audits.load(Ordering::Relaxed), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_purge_admission_does_not_release_the_writer_after_cold_audit() {
    let root = private_tempdir();
    let store = Arc::new(SqliteStore::open(root.path()).unwrap());
    let request = seed(store.as_ref(), "atomic-audit", 2).await;
    let (started, entered) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let mut started = Some(started);
    let observed = Arc::downgrade(&store.inner);
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_mut()
        .unwrap()
        .progress_handler(
            1,
            Some(move || {
                if let Some(owner) = observed.upgrade()
                    && owner.reference_audits.load(Ordering::Relaxed) == 1
                    && let Some(started) = started.take()
                {
                    started.send(()).unwrap();
                    wait.recv().unwrap();
                }
                false
            }),
        )
        .unwrap();
    let audit = tokio::spawn({
        let store = store.clone();
        async move { store.begin_purge(request).await }
    });
    entered.await.unwrap();
    let writer = tokio::spawn({
        let store = store.clone();
        async move {
            store
                .with_writer(|connection| {
                    connection
                        .execute("UPDATE sessions SET last_activity_ms=last_activity_ms", [])
                        .map_err(sql_error)?;
                    Ok(())
                })
                .await
        }
    });
    tokio::task::yield_now().await;
    assert!(!writer.is_finished());
    release.send(()).unwrap();
    audit.await.unwrap().unwrap().unwrap();
    writer.await.unwrap().unwrap();
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_mut()
        .unwrap()
        .progress_handler(0, None::<fn() -> bool>)
        .unwrap();
    assert_eq!(store.inner.reference_audits.load(Ordering::Relaxed), 1);
}

fn independent(parent: &SessionHeader, name: &str, all: bool) -> SessionHeader {
    use rsi_agent_session_protocol::{ForkPoint, ForkTurnSelection, HistoryOrigin};
    parent
        .forked_independent(
            SessionId::new(name).unwrap(),
            1,
            HistoryOrigin {
                parent_session_id: parent.session_id().clone(),
                parent_header_fingerprint: parent.fingerprint().into(),
                point: ForkPoint::ThroughTurn {
                    turn_id: TurnId::new("turn-0").unwrap(),
                },
                requested_turns: if all {
                    ForkTurnSelection::All
                } else {
                    ForkTurnSelection::None
                },
                resolved_after_seq: 0,
                resolved_fact_seq: if all { 2 } else { 0 },
                resolved_control_seq: u64::from(all),
                effective_turns: u64::from(all),
            },
        )
        .unwrap()
}

#[tokio::test]
async fn retained_all_chain_survives_reopen_rebuild_and_prunes_at_the_first_non_all_cut() {
    use rsi_agent_store_protocol::{InheritedCursor, capture_inherited_intervals};
    for all in [true, false] {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        let a = test_header("a");
        let b = independent(&a, "b", true);
        let c = independent(&b, "c", all);
        let a_request = seed_header(&store, a.clone(), 1).await;
        let b_request = seed_header(&store, b.clone(), 1).await;
        let c_request = seed_header(&store, c.clone(), 1).await;
        let purge = |store: SqliteStore, request: PurgeRequest| async move {
            let op = request.operation_id.clone();
            let mut receipt = store.begin_purge(request).await.unwrap().unwrap();
            while !receipt.complete {
                receipt = store.purge_batch(op.as_str()).await.unwrap();
            }
            receipt
        };
        let receipt = purge(store.clone(), a_request.clone()).await;
        assert_eq!(receipt.retained_lineage_sessions, 1);
        assert!(receipt.retained_lineage_bytes > 0);
        assert!(store.header(a.session_id()).await.is_err());
        purge(store.clone(), b_request).await;
        drop(store);
        SqliteStore::verify(root.path()).unwrap();
        SqliteStore::rebuild_reference_index(root.path()).unwrap();
        SqliteStore::verify(root.path()).unwrap();
        let store = SqliteStore::open(root.path()).unwrap();
        let intervals = capture_inherited_intervals(&store, &c).await.unwrap();
        assert_eq!(intervals.len(), if all { 2 } else { 1 });
        if all {
            let access = &intervals[0].access;
            for cursor in [InheritedCursor::After(0), InheritedCursor::Before(3)] {
                assert!(matches!(
                    store.read_inherited_facts(access, cursor, 32, 1).await,
                    Err(StoreError::ReadRequiresCapacity { minimum_bytes }) if minimum_bytes > 1
                ));
            }
            let read = store
                .read_inherited_facts(
                    &intervals[0].access,
                    InheritedCursor::After(0),
                    32,
                    1024 * 1024,
                )
                .await
                .unwrap();
            assert_eq!(read.len(), 2);
            assert_eq!(intervals[0].parent.session_id(), a.session_id());
        }
        let remaining = |store: SqliteStore| async move {
            store
                .with_reader(|db| {
                    db.query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0))
                        .map_err(sql_error)
                })
                .await
                .unwrap()
        };
        assert_eq!(remaining(store.clone()).await, if all { 3 } else { 2 });
        purge(store.clone(), c_request).await;
        assert_eq!(remaining(store.clone()).await, 0);
        assert!(
            store
                .read_inherited_facts(
                    &intervals[0].access,
                    InheritedCursor::After(0),
                    32,
                    1024 * 1024
                )
                .await
                .is_err()
        );
        let frozen = store
            .purge_status(a_request.operation_id.as_str())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            receipt.retained_lineage_sessions,
            frozen.retained_lineage_sessions
        );
        assert_eq!(
            receipt.retained_lineage_bytes,
            frozen.retained_lineage_bytes
        );
        drop(store);
        SqliteStore::verify(root.path()).unwrap();
    }
}

#[tokio::test]
async fn an_orphan_grant_cannot_pin_a_log_during_retirement() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let a = test_header("source");
    let request = seed_header(&store, a.clone(), 1).await;
    seed_header(&store, independent(&a, "child", true), 1).await;
    store
        .with_writer(|db| {
            let inserted = db
                .execute(
                    "INSERT INTO store_records SELECT 'ig:source'||char(1)||'orphan',payload
             FROM store_records WHERE record_key='ig:source'||char(1)||'child'",
                    [],
                )
                .unwrap();
            assert_eq!(inserted, 1);
            Ok(())
        })
        .await
        .unwrap();
    assert!(matches!(
        store.begin_purge(request).await,
        Err(StoreError::Corrupt(_))
    ));
    assert!(store.header(a.session_id()).await.is_ok());
    drop(store);
    assert!(SqliteStore::verify(root.path()).is_err());
    assert!(SqliteStore::rebuild_reference_index(root.path()).is_err());
}

#[tokio::test]
async fn independent_fork_257_is_refused_before_publication() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let a = test_header("parent");
    seed_header(&store, a.clone(), 1).await;
    for n in 0..=256 {
        let child = independent(&a, &format!("fork-{n}"), true);
        let id = child.session_id().clone();
        let result = store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: id.clone(),
                    expected_fact_seq: 0,
                    expected_control_seq: 0,
                    header: Some(child),
                    facts: vec![],
                    controls: vec![
                        AgentControlRecord::new(
                            1,
                            1,
                            AgentControlRecordBody::WorkingDirectoryChanged {
                                cwd: "/workspace".into(),
                            },
                        )
                        .unwrap(),
                    ],
                }],
                required_active_activations: vec![],
                quiescent_descendants_of: None,
            })
            .await;
        if n == 256 {
            assert!(matches!(result, Err(StoreError::Capacity)), "{result:?}");
            assert!(store.header(&id).await.is_err());
        } else {
            result.unwrap();
        }
    }
    use rusqlite::trace::{TraceEvent, TraceEventCodes};
    static COUNTS: AtomicU64 = AtomicU64::new(0);
    fn count(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(stmt, _) = event
            && stmt
                .sql()
                .contains("COUNT(*) FROM store_records WHERE record_key>=")
        {
            COUNTS.fetch_add(1, Ordering::Relaxed);
        }
    }
    let root = root.path().to_path_buf();
    store
        .with_writer(move |db| {
            db.trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(count))
                .unwrap();
            crate::reference_index::verify_database(&root, db)?;
            assert_eq!(COUNTS.load(Ordering::Relaxed), 0);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn retained_log_claim_survives_interrupted_unlink_and_reopens_without_grants() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let a = test_header("retained");
    let b = independent(&a, "last-child", true);
    let parent = seed_header(&store, a.clone(), 1).await;
    let child = seed_header(&store, b, 1).await;
    let op = parent.operation_id.clone();
    store.begin_purge(parent).await.unwrap().unwrap();
    let frozen = store.purge_batch(op.as_str()).await.unwrap();
    assert!(frozen.complete);
    let path = session_log::session_log_path(root.path(), a.session_id());
    drop(store);

    let store = SqliteStore::open(root.path()).unwrap();
    let child_op = child.operation_id.clone();
    store.begin_purge(child).await.unwrap().unwrap();
    // Interrupt acknowledgement after durable rf publication and unlink.
    let original = std::fs::read(&path).unwrap();
    {
        let mut slot = store.test_catalog().writer.lock().unwrap();
        slot.connection
            .as_mut()
            .unwrap()
            .execute_batch(
                "CREATE TEMP TRIGGER interrupt_ack BEFORE DELETE ON store_records
             WHEN OLD.record_key LIKE 'rf:%' BEGIN SELECT RAISE(ABORT,'lost ack'); END;",
            )
            .unwrap();
    }
    assert!(store.purge_batch(child_op.as_str()).await.is_err());
    assert!(!path.exists());
    let claimed = store
        .with_reader(|db| {
            db.query_row(
                "SELECT count(*) FROM store_records WHERE record_key LIKE 'rf:%'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map_err(sql_error)
        })
        .await
        .unwrap();
    assert_eq!(claimed, 1);
    drop(store);
    // The file may reappear after a crash before directory sync.
    std::fs::write(&path, original).unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(!path.exists());
    assert_eq!(
        store.purge_status(op.as_str()).await.unwrap().unwrap(),
        frozen
    );
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
}
