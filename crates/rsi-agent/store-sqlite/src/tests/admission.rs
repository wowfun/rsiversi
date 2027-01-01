use super::*;

fn active_batch(id: &str, seq: u64) -> AppendBatch {
    let header = test_header(id);
    let fact = if seq == 1 {
        test_fact(1)
    } else {
        SessionFact::new(
            seq,
            seq,
            SessionFactBody::CancelRequested {
                turn_id: TurnId::new("turn-1").unwrap(),
                reason: None,
            },
        )
        .unwrap()
    };
    AppendBatch {
        session_id: header.session_id().clone(),
        expected_seq: seq - 1,
        header: (seq == 1).then_some(header),
        facts: vec![fact.into()],
    }
}

fn multi_frame_batch() -> AppendBatch {
    let mut batch = active_batch("active", 1);
    for seq in 2..=9 {
        let mut body = test_fact(seq).body().clone();
        let SessionFactBody::TurnAccepted { text, .. } = &mut body else {
            unreachable!()
        };
        *text = "x".repeat(28 * 1024);
        batch
            .facts
            .push(SessionFact::new(seq, seq, body).unwrap().into());
    }
    batch
}

#[tokio::test]
async fn crash_during_multi_frame_seal_recovers_the_committed_tail() {
    const CHILD: &str = "RSI_TEST_CRASH_DURING_SEAL";
    let id = SessionId::new("active").unwrap();
    if let Some(root) = std::env::var_os(CHILD) {
        let root = std::path::Path::new(&root);
        let store = SqliteStore::open(root).unwrap();
        let mut writer = store.test_catalog().writer.lock().unwrap();
        let tx = writer.connection.as_mut().unwrap().transaction().unwrap();
        let mut journal = session_log::LogRollbackJournal::default();
        session_log::seal_open_tail_in_tx(&tx, root, &id, &mut journal).unwrap();
        // Neither SQLite COMMIT nor the journal's rollback destructor runs.
        std::process::exit(86);
    }

    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let batch = multi_frame_batch();
    let expected = batch.facts.clone();
    store.append(batch).await.unwrap();
    drop(store);

    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::admission::crash_during_multi_frame_seal_recovers_the_committed_tail",
        ])
        .env(CHILD, root.path())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(86));
    let log = session_log::session_log_path(root.path(), &id);
    assert!(std::fs::metadata(&log).unwrap().len() > 0);
    let store = SqliteStore::open(root.path()).unwrap();
    let page = store.read_facts(&id, 0, 64, 1 << 20).await.unwrap();
    assert!(page.caught_up());
    assert!(page.facts.iter().eq(expected.iter().map(AsRef::as_ref)));
    assert!(!log.exists() || std::fs::metadata(log).unwrap().len() == 0);
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
}

#[tokio::test]
async fn sealing_rechecks_restored_prefixes_even_after_an_active_append() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let batch = multi_frame_batch();
    let id = batch.session_id.clone();
    let next = batch.expected_seq + batch.facts.len() as u64 + 1;
    store.append(batch).await.unwrap();
    let check = |restored| {
        let mut writer = store.test_catalog().writer.lock().unwrap();
        let active = writer.append.active.take();
        let tx = writer.connection.as_mut().unwrap().transaction().unwrap();
        let state = session_log::query_write_state(&tx, &id, active, |_, _| Ok(()))
            .unwrap()
            .unwrap();
        assert!(matches!(
            state.tail_frame,
            Some(session_log::TailFrame::Active(_))
        ));
        let records = state.index.tail.facts.len() + state.index.tail.controls.len();
        assert!(records > 0);
        session_log::PARSED.set(0);
        let staged = session_log::stage_session_log(&tx, &id, state, Vec::new(), None, 0).unwrap();
        assert!(staged.is_some());
        assert_eq!(
            session_log::PARSED.get(),
            if restored { records } else { 0 }
        );
        tx.rollback().unwrap();
    };
    check(false);
    // The rollback discarded the active buffers. Append to the durable tail,
    // then seal the new cache hit containing that restored prefix.
    store.append(active_batch("active", next)).await.unwrap();
    check(true);
}

#[tokio::test]
async fn active_tail_is_published_only_after_commit_and_replaced_by_the_next_session() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let first = multi_frame_batch();
    let head = first.facts.last().unwrap().seq();
    let id = first.session_id.clone();
    store.append(first).await.unwrap();
    {
        let mut writer = store.test_catalog().writer.lock().unwrap();
        let active = writer.append.active.take();
        let state = session_log::query_write_state(
            writer.connection.as_ref().unwrap(),
            &id,
            active,
            |_, _| Ok(()),
        )
        .unwrap()
        .unwrap();
        let Some(session_log::TailFrame::Active(hit)) = state.tail_frame else {
            panic!("committed tail was not reused")
        };
        writer.append.active = Some(hit);
        // The row update succeeds. Only COMMIT sees this missing parent.
        writer.connection.as_ref().unwrap().execute_batch(
            "CREATE TEMP TABLE parent (id INTEGER PRIMARY KEY);
             CREATE TEMP TABLE child (p INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED);
             CREATE TEMP TRIGGER fail_commit AFTER UPDATE OF log_blob ON sessions
             BEGIN INSERT INTO child VALUES(1); END;"
        ).unwrap();
    }
    let failure = store
        .append(active_batch("active", head + 1))
        .await
        .unwrap_err();
    assert!(
        matches!(&failure, StoreError::Io(message) if message.contains("FOREIGN KEY")),
        "{failure}"
    );
    {
        let writer = store.test_catalog().writer.lock().unwrap();
        assert!(writer.append.active.is_none());
        let connection = writer.connection.as_ref().unwrap();
        connection
            .execute_batch("DROP TRIGGER fail_commit;")
            .unwrap();
        assert_eq!(
            session_log::load_live_session_log_state(connection, &id)
                .unwrap()
                .durable_seq,
            head
        );
    }
    store
        .append(active_batch("active", head + 1))
        .await
        .unwrap();
    store.append(active_batch("other", 1)).await.unwrap();
    {
        let mut writer = store.test_catalog().writer.lock().unwrap();
        let active = writer.append.active.take().unwrap();
        let state = session_log::query_write_state(
            writer.connection.as_ref().unwrap(),
            &id,
            Some(active),
            |_, _| Ok(()),
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            state.tail_frame,
            Some(session_log::TailFrame::Stored(_))
        ));
    }
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
}

#[tokio::test]
async fn appending_preserves_shared_index_snapshots() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let first = active_batch("first", 1);
    let second = active_batch("second", 1);
    let a = first.session_id.clone();
    let b = second.session_id.clone();
    store.append(first).await.unwrap();
    store.append(second).await.unwrap();
    let held = {
        let writer = store.test_catalog().writer.lock().unwrap();
        session_log::load_live_session_index(writer.connection.as_ref().unwrap(), &a).unwrap()
    };
    // The sessions have identical index bytes. The writer can take a cache
    // entry, while an outstanding reader still owns its original snapshot.
    store.append(active_batch("second", 2)).await.unwrap();
    assert_eq!(held.index.stream_ends().unwrap(), (1, 0));
    assert_eq!(store.read_domain_watermarks(&a).await.unwrap().fact_seq, 1);
    assert_eq!(store.read_domain_watermarks(&b).await.unwrap().fact_seq, 2);
}

#[tokio::test]
async fn index_reads_check_the_current_tail_after_warming_the_index() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let mut batch = active_batch("same-index", 1);
    let id = batch.session_id.clone();
    batch
        .facts
        .extend((2..=128).map(|seq| test_fact(seq).into()));
    store.append(batch).await.unwrap();
    for _ in 0..8 {
        assert_eq!(
            store.read_domain_watermarks(&id).await.unwrap().fact_seq,
            128
        );
    }
    let original: Vec<u8> = store
        .with_writer(|db| {
            db.query_row("SELECT log_blob FROM sessions", [], |r| r.get(0))
                .map_err(sql_error)
        })
        .await
        .unwrap();
    let (frame, index) = crate::catalog_records::decode_log_blob(&original).unwrap();
    let mut decoded = Arc::unwrap_or_clone(session_log::decode_session_index(index).unwrap());
    let limit = session_log::max_zstd_frame_bytes(decoded.tail.raw_len as usize);
    let invalid_frame = |len: u32| {
        let mut blob = len.to_le_bytes().to_vec();
        blob.resize(4 + len as usize, 0);
        blob.extend_from_slice(index);
        blob
    };
    decoded.tail.raw_len += 1;
    for broken in [
        invalid_frame(0),
        invalid_frame(u32::try_from(limit + 1).unwrap()),
        log_tamper::catalog_blob(frame.unwrap(), &decoded),
    ] {
        store
            .with_writer(move |db| {
                db.execute("UPDATE sessions SET log_blob=?1", [broken])
                    .map_err(sql_error)?;
                Ok(())
            })
            .await
            .unwrap();
        let result = store.read_domain_watermarks(&id).await;
        assert!(matches!(result, Err(StoreError::Corrupt(_))), "{result:?}");
    }
}

#[tokio::test]
async fn committed_buffers_do_not_mask_changed_bytes_at_the_same_head() {
    for corrupt_index in [false, true] {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        store.append(active_batch("active", 1)).await.unwrap();
        {
            let writer = store.test_catalog().writer.lock().unwrap();
            let db = writer.connection.as_ref().unwrap();
            let mut log: Vec<u8> = db
                .query_row("SELECT log_blob FROM sessions", [], |r| r.get(0))
                .unwrap();
            let at = if corrupt_index { log.len() - 1 } else { 4 };
            log[at] ^= 1;
            db.execute("UPDATE sessions SET log_blob = ?1", [&log])
                .unwrap();
        }
        assert!(matches!(
            store.append(active_batch("active", 2)).await,
            Err(StoreError::Corrupt(_))
        ));
        assert!(
            store
                .test_catalog()
                .writer
                .lock()
                .unwrap()
                .append
                .active
                .is_none()
        );
    }
}

#[test]
fn writer_uses_its_sync_policy_for_the_first_journal_transition() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    let root = private_tempdir();
    let mut db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    db.pragma_update(None, "synchronous", "FULL").unwrap();
    // Stop at the journal switch to observe the policy in effect for that write.
    db.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Pragma {
            pragma_name: "journal_mode",
            pragma_value: Some(_),
        } => Authorization::Deny,
        _ => Authorization::Allow,
    }))
    .unwrap();
    assert!(configure_writer(&db).is_err());
    let sync: i64 = db
        .pragma_query_value(None, "synchronous", |row| row.get(0))
        .unwrap();
    assert_eq!(sync, 1);
}

#[tokio::test]
async fn writer_batches_two_mib_of_pages_and_retires_the_wal_on_close() {
    let root = private_tempdir();
    for _ in 0..2 {
        let store = SqliteStore::open(root.path()).unwrap();
        store
            .with_writer(|writer| {
                let pragma = |name| {
                    writer
                        .pragma_query_value(None, name, |row| row.get::<_, i64>(0))
                        .unwrap()
                };
                assert_eq!(
                    pragma("page_size") * pragma("wal_autocheckpoint"),
                    2 * 1024 * 1024
                );
                assert_eq!(pragma("synchronous"), 1);
                Ok(())
            })
            .await
            .unwrap();
        drop(store);
        let wal = root.path().join("sessions.sqlite3-wal");
        assert!(!wal.exists() || wal.metadata().unwrap().len() == 0);
    }
}

pub(super) async fn hold_reader(
    store: &SqliteStore,
) -> (
    std::sync::mpsc::Sender<()>,
    tokio::task::JoinHandle<Result<()>>,
) {
    let (entered, started) = tokio::sync::oneshot::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    let owner = store.clone();
    let reader = tokio::spawn(async move {
        owner
            .with_reader(move |_| {
                entered.send(()).unwrap();
                blocked.recv_timeout(Duration::from_secs(10)).unwrap();
                Ok(())
            })
            .await
    });
    started.await.unwrap();
    (release, reader)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn independent_readers_progress_and_cancelled_workers_retain_their_slots() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (release, first) = hold_reader(&store).await;
    assert_eq!(store.inner.reader_admission.available_permits(), 1);
    tokio::time::timeout(
        Duration::from_secs(5),
        store.with_reader(|connection| {
            assert!(connection.is_autocommit());
            Ok(())
        }),
    )
    .await
    .unwrap()
    .unwrap();
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    assert_eq!(store.inner.reader_admission.available_permits(), 1);
    assert!(matches!(
        SqliteStore::open(root.path()),
        Err(StoreError::WriterLocked)
    ));
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while store.inner.reader_admission.available_permits() != 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn unhealthy_connections_close_admission_instead_of_being_recycled() {
    for panic in [false, true] {
        for writer in [false, true] {
            let root = private_tempdir();
            let store = SqliteStore::open(root.path()).unwrap();
            store.validate_references().await.unwrap();
            let operation = move |connection: &mut Connection| -> Result<()> {
                assert!(!panic, "injected SQLite worker panic");
                connection.execute_batch("BEGIN").map_err(sql_error)
            };
            let result = if writer {
                store.with_writer(operation).await
            } else {
                store.with_reader(operation).await
            };
            assert_eq!(
                result,
                Err(StoreError::Io(
                    "SQLite worker left an unhealthy connection; lane closed".into()
                ))
            );
            if writer {
                assert!(
                    store
                        .inner
                        .reference_audit
                        .get()
                        .unwrap()
                        .cached
                        .lock()
                        .unwrap()
                        .is_some(),
                    "condemned writers must skip proof maintenance"
                );
            }
            let next = if writer {
                store.with_writer(|_| Ok(())).await
            } else {
                store.with_reader(|_| Ok(())).await
            };
            assert!(matches!(next, Err(StoreError::Io(_))));
        }
    }
}

#[tokio::test]
async fn first_record_capacity_refusal_materializes_no_fact_body() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("bounded-page");
    let id = header.session_id().clone();
    let fact = test_fact(1);
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 0,
            header: Some(header),
            facts: vec![Arc::new(fact.clone())],
        })
        .await
        .unwrap();
    store.prepare_session(&id).await.unwrap();
    store
        .inner
        .fact_materializations
        .store(0, Ordering::Relaxed);
    let expected = StoreError::ReadRequiresCapacity {
        minimum_bytes: fact.encoded_len(),
    };
    assert_eq!(store.read_facts(&id, 0, 1, 1).await.unwrap_err(), expected);
    assert_eq!(
        store.read_facts_before(&id, 0, 1, 1).await.unwrap_err(),
        expected
    );
    assert_eq!(
        store
            .read_turn_facts(
                &id,
                fact.body().turn_id().expect("turn-owned fixture"),
                0,
                1,
                1
            )
            .await
            .unwrap_err(),
        expected
    );
    assert_eq!(store.inner.fact_materializations.load(Ordering::Relaxed), 0);
    assert_eq!(
        store
            .read_facts(&id, 0, 1, fact.encoded_len())
            .await
            .unwrap()
            .facts,
        vec![fact]
    );
    assert_eq!(store.inner.fact_materializations.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn unhealthy_writer_preserves_lane_failure_when_proof_reads_are_unavailable() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    store.validate_references().await.unwrap();
    let result = store
        .with_writer(|connection| {
            // A post-operation proof read would now fail, masking the lane diagnosis.
            connection
                .authorizer(Some(|context: AuthContext<'_>| {
                    if matches!(context.action, AuthAction::Pragma { .. }) {
                        Authorization::Deny
                    } else {
                        Authorization::Allow
                    }
                }))
                .unwrap();
            connection.execute_batch("BEGIN").map_err(sql_error)
        })
        .await;
    assert_eq!(
        result,
        Err(StoreError::Io(
            "SQLite worker left an unhealthy connection; lane closed".into()
        ))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn validation_panic_wakes_queued_reads_without_dispatching_them() {
    use std::{future::Future as _, task::Poll};
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let owner = store.clone();
    let (entered, started) = tokio::sync::oneshot::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    let first = tokio::spawn(async move {
        owner
            .with_validation(move |_| -> Result<()> {
                entered.send(()).unwrap();
                blocked.recv().unwrap();
                panic!("injected validation connection panic");
            })
            .await
    });
    started.await.unwrap();
    let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = ran.clone();
    let mut queued = Box::pin(store.with_validation(move |_| {
        observed.store(true, Ordering::SeqCst);
        Ok(())
    }));
    std::future::poll_fn(|cx| {
        assert!(queued.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    release.send(()).unwrap();
    assert!(matches!(first.await.unwrap(), Err(StoreError::Io(_))));
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), queued)
            .await
            .unwrap(),
        Err(StoreError::Io(_))
    ));
    assert!(!ran.load(Ordering::SeqCst));
    assert!(
        store
            .test_catalog()
            .validation_reader
            .lock()
            .unwrap()
            .is_none()
    );
    store.with_reader(|_| Ok(())).await.unwrap();
    store.with_writer(|_| Ok(())).await.unwrap();
}

#[tokio::test]
async fn native_store_mechanical_byte_and_access_contract() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let turn = TurnId::new("turn-1").unwrap();
    Box::pin(rsi_agent_testkit::assert_mechanical_store_contract(
        &store,
        test_header("shared-contract"),
        test_fact(1),
        SessionFact::new(
            2,
            2,
            SessionFactBody::CancelRequested {
                turn_id: turn.clone(),
                reason: Some("stop".into()),
            },
        )
        .unwrap(),
        SessionFact::new(
            3,
            3,
            SessionFactBody::TurnTerminal {
                turn_id: turn,
                outcome: rsi_agent_session_protocol::TurnOutcome::Completed,
                result: None,
            },
        )
        .unwrap(),
    ))
    .await;
}

#[tokio::test]
async fn condemned_writer_releases_its_write_transaction_before_store_drop() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(
        store
            .with_writer(|connection| {
                connection
                    .execute_batch("BEGIN IMMEDIATE")
                    .map_err(sql_error)
            })
            .await
            .is_err()
    );
    let probe = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    probe.busy_timeout(Duration::ZERO).unwrap();
    probe.execute_batch("BEGIN IMMEDIATE; ROLLBACK").unwrap();
    drop(store);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn healthy_concurrent_reader_is_retained_for_ordered_shutdown() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let (release, healthy) = hold_reader(&store).await;
    assert!(
        store
            .with_reader(|connection| connection.execute_batch("BEGIN").map_err(sql_error))
            .await
            .is_err()
    );
    release.send(()).unwrap();
    healthy.await.unwrap().unwrap();
    assert!(store.test_catalog().readers[0].lock().unwrap().is_some());
    assert!(store.test_catalog().readers[1].lock().unwrap().is_none());
    assert!(store.with_reader(|_| Ok(())).await.is_err());
}

#[test]
fn overlapping_reader_retries_a_failed_open_and_reuses_its_connection() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let catalog = store.test_catalog();
    let admission = &store.inner.reader_admission;
    let (slot, _first) = catalog.reader(root.path(), admission).unwrap();
    assert_eq!(slot, 0);
    assert!(catalog.readers[1].lock().unwrap().is_none());
    let missing = root.path().join("missing");
    assert!(catalog.reader(&missing, admission).is_err());
    assert!(!admission.is_closed());
    let (slot, second) = catalog.reader(root.path(), admission).unwrap();
    assert_eq!(slot, 1);
    drop(second);
    let (_, retained) = catalog.reader(&missing, admission).unwrap();
    let value: i32 = retained
        .as_ref()
        .unwrap()
        .query_row("SELECT 1", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, 1);
}
