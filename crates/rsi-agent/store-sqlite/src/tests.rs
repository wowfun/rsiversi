use super::*;

use rsi_agent_session_protocol::AgentMessageSource;
use rusqlite::trace::{TraceEvent, TraceEventCodes};
use std::sync::atomic::AtomicI64;

#[cfg(unix)]
#[test]
fn opened_store_leaf_must_still_name_the_same_regular_file() {
    let root = tempfile::tempdir().unwrap();
    let leaf = root.path().join("leaf");
    let old = root.path().join("old");
    let handle = std::fs::File::create(&leaf).unwrap();
    filesystem::validate_open_file(&leaf, &handle, "fixture").unwrap();
    std::fs::rename(&leaf, &old).unwrap();
    std::fs::File::create(&leaf).unwrap();
    assert!(matches!(
        filesystem::validate_open_file(&leaf, &handle, "fixture"),
        Err(StoreError::Corrupt(_))
    ));
    std::fs::remove_file(&leaf).unwrap();
    std::os::unix::fs::symlink(&old, &leaf).unwrap();
    assert!(matches!(
        filesystem::validate_open_file(&leaf, &handle, "fixture"),
        Err(StoreError::Corrupt(_))
    ));
}

const STATEMENT_WORK: TraceEventCodes =
    TraceEventCodes::SQLITE_TRACE_STMT.union(TraceEventCodes::SQLITE_TRACE_PROFILE);

// SQLite keeps status counters across executions of the same prepared statement.
fn sqlite_work_delta(event: &TraceEvent<'_>, counter: rusqlite::StatementStatus) -> i64 {
    match event {
        TraceEvent::Stmt(statement, _) => -i64::from(statement.get_status(counter)),
        TraceEvent::Profile(statement, _) => i64::from(statement.get_status(counter)),
        _ => 0,
    }
}

fn observe_sqlite_work(event: &TraceEvent<'_>, steps: &AtomicI64, scans: &AtomicI64) {
    use rusqlite::StatementStatus;
    steps.fetch_add(
        sqlite_work_delta(event, StatementStatus::VmStep),
        Ordering::Relaxed,
    );
    scans.fetch_add(
        sqlite_work_delta(event, StatementStatus::FullscanStep),
        Ordering::Relaxed,
    );
}

#[test]
fn sql_work_trace_counts_each_execution_of_a_cached_scan() {
    static STEPS: AtomicI64 = AtomicI64::new(0);
    static SCANS: AtomicI64 = AtomicI64::new(0);
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE sample(n); INSERT INTO sample VALUES (1), (2), (3);")
        .unwrap();
    let scan = |db: &Connection| {
        db.prepare_cached("SELECT SUM(n) FROM sample")
            .unwrap()
            .query_row([], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(scan(&db), 6);
    let count: fn(TraceEvent<'_>) = |event| observe_sqlite_work(&event, &STEPS, &SCANS);
    db.trace_v2(STATEMENT_WORK, Some(count)).unwrap();
    let mut samples = Vec::new();
    for _ in 0..2 {
        assert_eq!(scan(&db), 6);
        samples.push((
            STEPS.swap(0, Ordering::Relaxed),
            SCANS.swap(0, Ordering::Relaxed),
        ));
    }
    assert!(samples[0].0 > 0);
    assert_eq!(samples[0].1, 2);
    assert_eq!(samples[0], samples[1]);
}

#[cfg(any(unix, windows))]
fn closed_free_pages(root: &Path) -> u64 {
    let db = open_reader(&root.join("sessions.sqlite3")).unwrap();
    u64::from(db.pragma_query_one::<u32>(None, "freelist_count").unwrap())
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn membership_uses_one_read_statement_for_the_entire_location_selection() {
    static CALLS: AtomicI64 = AtomicI64::new(0);
    fn count(_: TraceEvent<'_>) {
        CALLS.fetch_add(1, Ordering::Relaxed);
    }
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "membership").await;
    let locations = rsi_agent_store_protocol::ExecutionLocations::all();
    trace_readers(&store, TraceEventCodes::SQLITE_TRACE_STMT, Some(count));
    let rsi_agent_store_protocol::StoreOrderSeed::Available { members, .. } =
        store.session_order_seed(&locations, None).await.unwrap()
    else {
        panic!("single member must fit")
    };
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].session, id);
    assert_eq!(CALLS.load(Ordering::Relaxed), 1);
}

#[cfg(any(unix, windows))]
fn trace_readers(store: &SqliteStore, mask: TraceEventCodes, trace: Option<fn(TraceEvent<'_>)>) {
    for reader in &store.test_catalog().readers {
        if let Some(connection) = reader.lock().unwrap().as_mut() {
            connection.trace_v2(mask, trace).unwrap();
        }
    }
}

impl SqliteStore {
    fn active_pin_count(&self) -> usize {
        self.inner
            .validated_sessions
            .lock()
            .unwrap()
            .pins
            .values()
            .filter(|pin| ValidatedSessionCache::active_pin(pin))
            .count()
    }

    fn test_catalog(&self) -> &DatabaseConnections {
        self.inner.database().expect("fixture catalog")
    }
}

// SQLite invokes its WAL hook after committing, but propagates hook errors
// back to the caller of COMMIT.
pub(crate) fn fail_commit_notification(store: &SqliteStore) {
    let mut slot = store.test_catalog().writer.lock().unwrap();
    let mut armed = true;
    slot.connection
        .as_mut()
        .unwrap()
        .wal_hook(Some(move |_: &mut rusqlite::hooks::Wal, _| {
            if std::mem::take(&mut armed) {
                return Err(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR_WRITE),
                    Some("injected WAL notification failure".into()),
                ));
            }
            Ok(())
        }))
        .unwrap();
}

pub(crate) fn refuse_commit(store: &SqliteStore) {
    let mut slot = store.test_catalog().writer.lock().unwrap();
    let mut armed = true;
    slot.connection
        .as_mut()
        .unwrap()
        .commit_hook(Some(move || std::mem::take(&mut armed)))
        .unwrap();
}

#[cfg(any(unix, windows))]
#[test]
fn offline_operations_preserve_an_unmaterialized_store() {
    let root = private_tempdir();
    let destination = private_tempdir();
    drop(SqliteStore::open(root.path()).unwrap());
    let inspection = SqliteStore::inspect_cas(
        root.path(),
        CasInspectionMode::Full,
        &tokio_util::sync::CancellationToken::new(),
        |_| panic!("an empty Store has no CAS entries"),
    )
    .unwrap();
    assert_eq!(inspection, CasInspectionSummary::default());
    assert_eq!(
        SqliteStore::rebuild_reference_index(root.path()).unwrap(),
        0
    );
    assert_eq!(
        SqliteStore::compact(root.path()).unwrap(),
        CompactReceipt {
            before_bytes: 0,
            after_bytes: 0
        }
    );
    assert_eq!(
        backup_closed_store(root.path(), destination.path()).unwrap(),
        StoreFootprint::default()
    );
    SqliteStore::verify(destination.path()).unwrap();
    assert!(!root.path().join("sessions.sqlite3").exists());
    assert!(!destination.path().join("sessions.sqlite3").exists());
    assert!(backup_closed_store(root.path(), destination.path()).is_err());
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn fresh_catalog_stays_absent_through_recovery_and_opens_once_for_concurrent_writes() {
    use rsi_agent_store_protocol::{ActivityScope, ExecutionLocations};

    let root = private_tempdir();
    let catalog = root.path().join("sessions.sqlite3");
    let store = SqliteStore::open(root.path()).unwrap();
    let locations = ExecutionLocations::all();
    let cursor = SessionId::new("previous").unwrap();
    let selection = std::slice::from_ref(&cursor);
    assert_eq!(
        store.session_summary(&cursor).await.unwrap_err(),
        StoreError::NotFound(cursor.to_string())
    );
    assert!(store.session_access(selection).await.unwrap()[0].is_err());
    assert!(store.session_activity_cuts(selection).await.unwrap()[0].is_err());
    assert_eq!(
        store.session_activity_summaries(selection).await.unwrap(),
        vec![None]
    );
    let page = store.list_sessions(Some(&cursor), 8).await.unwrap();
    page.validate(Some(&cursor), 8).unwrap();
    assert!(page.sessions.is_empty() && !page.has_more);
    store.list_waiting_activations(None, 8).await.unwrap();
    store.list_ready_roots(None, 8).await.unwrap();
    store.list_open_sessions(None, 8).await.unwrap();
    store
        .list_recent_sessions(&locations, None, 8, None)
        .await
        .unwrap();
    store
        .list_session_activity(&locations, ActivityScope::All, None, 8)
        .await
        .unwrap();
    store.session_order_seed(&locations, None).await.unwrap();
    assert!(store.list_sessions(None, 0).await.is_err());
    assert!(!catalog.exists());
    drop(store);
    SqliteStore::verify(root.path()).unwrap();

    let store = SqliteStore::open(root.path()).unwrap();
    assert!(!catalog.exists());
    let append = |name| {
        let header = test_header(name);
        store.append(AppendBatch {
            session_id: header.session_id().clone(),
            expected_seq: 0,
            header: Some(header),
            facts: vec![test_fact(1).into()],
        })
    };
    let invalid_cas = root.path().join("cas");
    fs::write(&invalid_cas, b"invalid directory").unwrap();
    assert!(append("first").await.is_err());
    fs::remove_file(invalid_cas).unwrap();
    let (first, second) = tokio::join!(append("first"), append("second"));
    first.unwrap();
    second.unwrap();
    assert!(catalog.is_file());
    drop(store);
    let reopened = SqliteStore::open(root.path()).unwrap();
    assert_eq!(
        reopened
            .list_sessions(None, 8)
            .await
            .unwrap()
            .sessions
            .len(),
        2
    );
}

#[cfg(any(unix, windows))]
fn write_crash_artifact(path: &Path, bytes: &[u8]) {
    #[cfg(windows)]
    let mut file = crate::filesystem::private_file(path, true).unwrap();
    #[cfg(not(windows))]
    let mut file = std::fs::File::create(path).unwrap();
    file.write_all(bytes).unwrap();
}

pub(crate) fn private_tempdir() -> tempfile::TempDir {
    let base =
        rsi_workspace_path::canonical_native_path(std::env::temp_dir().canonicalize().unwrap());
    let root = tempfile::tempdir_in(base).unwrap();
    #[cfg(windows)]
    {
        // An elevated token's default owner can be Administrators. Create this
        // empty fixture root with the same explicit TokenUser policy as a Store.
        std::fs::remove_dir(root.path()).unwrap();
        let path = filesystem::normalized_root_path(root.path()).unwrap();
        rsi_files_native_fs::create_absolute_directory_no_follow(&path)
            .unwrap()
            .verify_private()
            .unwrap();
    }
    root
}
#[cfg(any(unix, windows))]
#[path = "tests/activity_cuts.rs"]
mod activity_cuts;
#[cfg(any(unix, windows))]
#[path = "tests/admission.rs"]
mod admission;
#[cfg(any(unix, windows))]
#[path = "tests/canonical_reads.rs"]
mod canonical_reads;
#[cfg(any(unix, windows))]
#[path = "tests/claim_admission.rs"]
mod claim_admission;
#[cfg(any(unix, windows))]
#[path = "tests/claim_storage.rs"]
mod claim_storage;
#[cfg(any(unix, windows))]
#[path = "tests/claim_storage_bench.rs"]
mod claim_storage_bench;
#[cfg(any(unix, windows))]
#[path = "tests/durability_hardening.rs"]
mod durability_hardening;
#[cfg(any(unix, windows))]
#[path = "tests/log_tamper.rs"]
mod log_tamper;
#[cfg(any(unix, windows))]
#[path = "tests/mailbox_summary.rs"]
mod mailbox_summary;
#[cfg(any(unix, windows))]
#[path = "tests/maintenance.rs"]
mod maintenance;

#[tokio::test]
async fn control_fact_cuts_survive_reopen_and_reject_corrupt_anchors() {
    for case in 0..9_u8 {
        let root = private_tempdir();
        let header = test_header("control-cuts");
        let id = header.session_id();
        let store = SqliteStore::open(root.path()).unwrap();
        rsi_agent_testkit::assert_control_fact_order(&store, header.clone()).await;
        drop(store);
        if case > 0 {
            let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
            if matches!(case, 6 | 7) {
                let tail = if case == 6 { 2 } else { 4 };
                connection
                    .execute(
                        "UPDATE sessions SET meta_json = json_set(meta_json, '$.cs', ?1)",
                        [tail],
                    )
                    .unwrap();
            } else {
                let (facts, mut controls) =
                    log_tamper::load_raw_records(root.path(), &connection, id);
                match case {
                    1 => controls[1].fact_seq = 0,
                    2 => controls[1].fact_seq = 3,
                    3..=5 => {
                        controls.remove(usize::from(case - 3));
                    }
                    _ => {
                        let mut c3: serde_json::Value =
                            serde_json::from_str(&controls[2].json).unwrap();
                        c3["seq"] = serde_json::json!(4);
                        controls[2].replace_json(serde_json::to_string(&c3).unwrap());
                    }
                }
                log_tamper::rewrite_raw_records(
                    root.path(),
                    &connection,
                    id,
                    true,
                    facts,
                    controls,
                );
            }
        }
        let store = SqliteStore::open(root.path()).unwrap();
        let page = store
            .read_controls(
                id,
                0,
                4,
                rsi_agent_store_protocol::MAXIMUM_STORE_CONTROL_PAGE_BYTES,
            )
            .await;
        if case > 0 {
            assert!(
                matches!(page, Err(StoreError::Corrupt(_))),
                "accepted case {case}"
            );
            assert!(
                matches!(store.prepare_session(id).await, Err(StoreError::Corrupt(_))),
                "prepared case {case}"
            );
        } else {
            assert_eq!(page.unwrap().fact_cursors, [1, 1, 2]);
        }
        drop(store);
        assert_eq!(SqliteStore::verify(root.path()).is_ok(), case == 0);
    }
}

#[tokio::test]
async fn cold_control_replay_scans_canonical_rows_once() {
    use rusqlite::trace::{TraceEvent, TraceEventCodes};
    static SCANS: AtomicU64 = AtomicU64::new(0);
    fn trace(event: TraceEvent<'_>) {
        if let TraceEvent::Profile(statement, _) = event
            && statement.sql().contains("log_blob")
        {
            SCANS.fetch_add(1, Ordering::Relaxed);
        }
    }
    let root = private_tempdir();
    let header = test_header("single-control-scan");
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(
        store
            .test_catalog()
            .validation_reader
            .lock()
            .unwrap()
            .is_none()
    );
    rsi_agent_testkit::assert_control_fact_order(&store, header.clone()).await;
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(
        store
            .test_catalog()
            .validation_reader
            .lock()
            .unwrap()
            .is_none()
    );
    store
        .inner
        .validation_reader()
        .unwrap()
        .as_mut()
        .unwrap()
        .trace_v2(TraceEventCodes::SQLITE_TRACE_PROFILE, Some(trace))
        .unwrap();
    store.validate_session(header.session_id()).await.unwrap();
    assert_eq!(
        SCANS.load(Ordering::Relaxed),
        1,
        "cold proof must load session_index once and replay canonical controls once"
    );
    assert_eq!(store.inner.control_decodes.load(Ordering::Relaxed), 3);
}

#[cfg(windows)]
#[test]
fn windows_archival_reset_refuses_before_filesystem_effects() {
    let temp = private_tempdir();
    let root = temp.path().join("missing");
    assert!(matches!(
        SqliteStore::reset_and_open(&root).unwrap_err().source,
        StoreError::Unsupported(_)
    ));
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
    assert!(matches!(
        SqliteStore::reset_and_open("D:relative")
            .unwrap_err()
            .source,
        StoreError::Invalid(_)
    ));
}

#[path = "tests/inspection.rs"]
#[cfg(any(unix, windows))]
mod inspection;

#[tokio::test]
#[cfg(any(unix, windows))]
async fn cas_publication_faults_never_admit_metadata_and_retry_resynchronizes() {
    use cas::{PublicationPhase as Phase, PublicationStep as Step};
    for step in [
        Step::Write,
        Step::FileSync,
        Step::Link,
        Step::TemporaryRemoval,
        Step::StagingSync,
        Step::NamespaceSync,
    ] {
        for phase in [Phase::Before, Phase::After] {
            let root = private_tempdir();
            let store = SqliteStore::open(root.path()).unwrap();
            let bytes: Arc<[u8]> = Arc::from(b"immutable publication body".as_slice());
            let digest = hex::encode(Sha256::digest(&bytes));
            store.inner.cas_publication.inject(step, phase);
            assert!(
                matches!(store.put_cas(bytes.clone()).await, Err(StoreError::Io(_))),
                "{step:?} {phase:?}"
            );
            let count: i64 = store.test_catalog().readers[0]
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM cas_objects", [], |row| row.get(0))
                .unwrap();
            assert_eq!(count, 0, "{step:?} {phase:?}");
            if root.path().join("cas").join(&digest).exists() {
                for retry_step in [Step::ExistingFileSync, Step::NamespaceSync] {
                    store
                        .inner
                        .cas_publication
                        .inject(retry_step, Phase::Before);
                    assert!(matches!(
                        store.put_cas(bytes.clone()).await,
                        Err(StoreError::Io(_))
                    ));
                }
            }
            let reference = store.put_cas(bytes.clone()).await.unwrap();
            assert_eq!(
                store
                    .read_cas(&reference, rsi_api_protocol::ByteBudget::default().into())
                    .await
                    .unwrap()
                    .as_ref(),
                bytes.as_ref()
            );
            assert_eq!(store.put_cas(bytes).await.unwrap(), reference);
            let count: i64 = store.test_catalog().readers[0]
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM cas_objects", [], |row| row.get(0))
                .unwrap();
            assert_eq!(count, 1);
        }
    }
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn cas_readers_share_verified_bytes_with_independent_reservations() {
    use rsi_api_protocol::ByteBudget;
    let root = private_tempdir();
    let store = SqliteStore::initialize(root.path()).unwrap();
    let object = store.put_cas(vec![7; 4096].into()).await.unwrap();
    let first = ByteBudget::new(4096).unwrap();
    let second = ByteBudget::new(4096).unwrap();
    let a = store.read_cas(&object, first.clone().into()).await.unwrap();
    let b = store
        .read_cas(&object, second.clone().into())
        .await
        .unwrap();
    assert_eq!(a.as_bytes().as_ptr(), b.as_bytes().as_ptr());
    assert_eq!((first.used(), second.used()), (4096, 4096));
    assert!(
        store
            .read_cas(&object, second.clone().into())
            .await
            .is_err()
    );
    let slice = a.into_bytes().slice(0..1);
    drop(b);
    assert_eq!((first.used(), second.used()), (4096, 0));
    drop(slice);
    assert_eq!(first.used(), 0);
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn cas_existing_corrupt_or_linked_target_is_never_replaced() {
    let root = private_tempdir();
    let store = SqliteStore::initialize(root.path()).unwrap();
    let bytes: Arc<[u8]> = Arc::from(b"right".as_slice());
    let digest = hex::encode(Sha256::digest(&bytes));
    let cas = root.path().join("cas");
    let target = cas.join(&digest);
    let write_body = |body: &[u8]| {
        let directory =
            rsi_files_native_fs::open_absolute_directory_no_follow(&root.path().join("cas"))
                .unwrap();
        let mut file = rsi_files_native_fs::create_relative_private_file_no_follow(
            &directory,
            Path::new(target.file_name().unwrap()),
        )
        .unwrap();
        file.write_all(body).unwrap();
    };
    write_body(b"wrong");
    assert!(matches!(
        crate::cas::read_cas_file_cached(
            &cas,
            digest.clone(),
            rsi_api_protocol::ByteBudget::default().reserve(5).unwrap(),
            &store.inner.verified_cas
        ),
        Err(StoreError::Corrupt(_))
    ));
    assert!(matches!(
        store.put_cas(bytes.clone()).await,
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(fs::read(&target).unwrap(), b"wrong");
    fs::remove_file(&target).unwrap();
    store.put_cas(bytes.clone()).await.unwrap();
    // A successful local put does not authorize trusting a later file incarnation.
    fs::remove_file(&target).unwrap();
    write_body(b"wrong");
    assert!(matches!(
        store.put_cas(bytes.clone()).await,
        Err(StoreError::Corrupt(_))
    ));
    fs::remove_file(&target).unwrap();
    write_body(&bytes);
    for step in [
        cas::PublicationStep::ExistingFileSync,
        cas::PublicationStep::NamespaceSync,
    ] {
        store
            .inner
            .cas_publication
            .inject(step, cas::PublicationPhase::Before);
        assert!(matches!(
            store.put_cas(bytes.clone()).await,
            Err(StoreError::Io(_))
        ));
    }
    #[cfg(unix)]
    {
        fs::remove_file(&target).unwrap();
        let outside = root.path().join("outside");
        fs::write(&outside, &bytes).unwrap();
        std::os::unix::fs::symlink(&outside, &target).unwrap();
        assert!(matches!(
            store.put_cas(bytes).await,
            Err(StoreError::Corrupt(_))
        ));
        assert!(fs::symlink_metadata(&target).unwrap().is_symlink());
        assert_eq!(fs::read(outside).unwrap(), b"right");
    }
}

#[tokio::test]
#[cfg(unix)]
async fn previous_session_format_is_rejected_without_rewriting_database_bytes() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "previous-format").await;
    drop(store);
    let path = root.path().join("sessions.sqlite3");
    let connection = Connection::open(&path).unwrap();
    let header: String = connection
        .query_row(
            "SELECT header_json FROM sessions WHERE session_id=?1",
            [id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    let mut header: serde_json::Value = serde_json::from_str(&header).unwrap();
    let previous = rsi_agent_session_protocol::SESSION_FORMAT_VERSION - 1;
    header["format_version"] = previous.into();
    connection
        .execute(
            "UPDATE sessions SET header_json=?1 WHERE session_id=?2",
            rusqlite::params![header.to_string(), id.as_str()],
        )
        .unwrap();
    connection
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .unwrap();
    drop(connection);
    let before = std::fs::read(&path).unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(
        matches!(store.header(&id).await, Err(StoreError::Corrupt(message)) if message.contains(&format!("unsupported session format version {previous}")))
    );
    drop(store);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn integrity_check_reports_the_actual_bounded_sqlite_failure() {
    let connection = Connection::open_in_memory().unwrap();
    connection.execute_batch("CREATE TABLE broken (value INTEGER CHECK(value > 0)); PRAGMA ignore_check_constraints = ON; INSERT INTO broken VALUES (-1); PRAGMA ignore_check_constraints = OFF;").unwrap();
    let error = validation::validate_database(Path::new(""), &connection).unwrap_err();
    assert!(
        matches!(&error, StoreError::Corrupt(message) if message.contains("CHECK constraint failed in broken")),
        "{error}"
    );
}
#[path = "tests/settlement.rs"]
#[cfg(any(unix, windows))]
mod settlement;

#[path = "tests/selection_work.rs"]
#[cfg(any(unix, windows))]
mod selection_work;

#[path = "tests/ready_metadata.rs"]
#[cfg(any(unix, windows))]
mod ready_metadata;

#[tokio::test]
#[cfg(unix)]
async fn bounded_reference_suffix_uses_the_1024_fact_limit_and_exact_horizon() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let session = seed_history(&store, "reference-suffix", 1100, 0).await;
    let page = store
        .read_fact_suffix(&session, 1024, 16 * 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(page.through_seq, 1100);
    assert_eq!(page.facts.len(), 1024);
    assert_eq!(page.after_seq(), 76);
    assert_eq!(page.facts.first().unwrap().seq(), 77);
    assert_eq!(page.facts.last().unwrap().seq(), 1100);
    assert!(!page.byte_limited);
    page.validate(1024, 16 * 1024 * 1024).unwrap();
    let forward = store
        .read_fact_window(&session, 0, 256, 16 * 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(forward.durable_seq, 1100);
    assert_eq!(forward.through_seq, 256);
    assert_eq!(forward.facts.len(), 256);
    assert!(forward.omitted.is_empty());
    let history = store
        .read_history_fact_windows(vec![(session, 0)], 256, 16 * 1024 * 1024)
        .await
        .unwrap();
    // A single Turn can yield a full page of assistant responses.
    assert_eq!(history[0].as_ref().unwrap().facts, forward.facts);
}

#[tokio::test]
#[cfg(unix)]
async fn forward_window_skips_large_holes_but_stops_before_aggregate_overflow() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = SessionId::new("window-holes").unwrap();
    let mut facts = (1..=5).map(test_fact).collect::<Vec<_>>();
    let mut body = facts[1].body().clone();
    if let SessionFactBody::TurnAccepted { text, .. } = &mut body {
        *text = "x".repeat(8192);
    }
    facts[1] = SessionFact::new(2, 2, body).unwrap();
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 0,
            header: Some(test_header(id.as_str())),
            facts: facts.iter().cloned().map(Into::into).collect(),
        })
        .await
        .unwrap();
    let budget = facts[0].encoded_len() + facts[2].encoded_len();
    store
        .inner
        .fact_materializations
        .store(0, Ordering::Relaxed);
    let first = store.read_fact_window(&id, 0, 256, budget).await.unwrap();
    assert_eq!(first.through_seq, 3);
    assert_eq!(first.facts, vec![facts[0].clone(), facts[2].clone()]);
    assert_eq!(
        first.omitted.iter().map(|row| row.seq).collect::<Vec<_>>(),
        vec![2]
    );
    assert_eq!(
        store.inner.fact_materializations.swap(0, Ordering::Relaxed),
        2
    );
    let next = store
        .read_fact_window(&id, first.through_seq, 256, budget)
        .await
        .unwrap();
    assert_eq!(next.through_seq, 5);
    assert_eq!(next.facts, facts[3..]);
    assert!(next.omitted.is_empty());
    assert_eq!(store.inner.fact_materializations.load(Ordering::Relaxed), 2);
}

#[tokio::test]
#[cfg(unix)]
async fn factory_retains_only_safe_startup_facts_for_its_owner() {
    let root = private_tempdir();
    drop(SqliteStore::initialize(root.path()).unwrap());
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    connection.pragma_update(None, "user_version", 42).unwrap();
    drop(connection);
    let factory = SqliteStoreFactory::default();
    let runtime = rsi_meta::Runtime::default();
    let resolved = rsi_meta::ResolvedFactory::linked(
        "store",
        "test",
        rsi_meta::UpdateMode::RestartRequired,
        Arc::new(factory.clone()),
    );
    let handle = runtime
        .root()
        .apply(resolved.clone(), serde_json::json!({"root":root.path()}))
        .await
        .unwrap();
    assert!(matches!(
        handle.snapshot().state,
        rsi_meta::FiberState::Failed(_)
    ));
    let diagnostic = factory.take_startup_failure().unwrap();
    assert_eq!(diagnostic.root, root.path());
    assert_eq!(
        diagnostic.kind,
        SqliteStoreStartupFailureKind::SchemaMismatch {
            expected: AGENT_STORE_SCHEMA_VERSION,
            actual: 42,
        }
    );
    assert!(factory.take_startup_failure().is_none());
    assert!(
        SqliteStoreFactory::default()
            .take_startup_failure()
            .is_none()
    );
    let valid = private_tempdir();
    let active = runtime
        .root()
        .apply(resolved, serde_json::json!({"root":valid.path()}))
        .await
        .unwrap();
    assert_eq!(active.snapshot().state, rsi_meta::FiberState::Active);
    assert!(factory.take_startup_failure().is_none());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
#[ignore = "report-only actual SQLite validation VM and full-scan work"]
#[cfg(unix)]
async fn online_validation_sql_work() {
    use rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES;
    static VM: AtomicI64 = AtomicI64::new(0);
    static SCANS: AtomicI64 = AtomicI64::new(0);
    let count: fn(TraceEvent<'_>) = |event| observe_sqlite_work(&event, &VM, &SCANS);
    for (facts, controls) in [(1, 0), (1000, 0), (1000, 1000)] {
        for size in [256, 257, 512] {
            let root = private_tempdir();
            let store = SqliteStore::open(root.path()).unwrap();
            let mut sessions = Vec::new();
            for index in 0..size {
                sessions
                    .push(seed_history(&store, &format!("scan-{index}"), facts, controls).await);
            }
            drop(store);
            let store = SqliteStore::open(root.path()).unwrap();
            trace_readers(&store, STATEMENT_WORK, Some(count));
            store
                .inner
                .validation_reader()
                .unwrap()
                .as_mut()
                .expect("idle validation reader")
                .trace_v2(STATEMENT_WORK, Some(count))
                .unwrap();
            for cycle in 0..3 {
                VM.store(0, Ordering::Relaxed);
                SCANS.store(0, Ordering::Relaxed);
                let before = store.cold_validation_metrics();
                let previous_runs = store.inner.validation_runs.load(Ordering::Relaxed);
                let start = std::time::Instant::now();
                for id in &sessions {
                    let _proof = store.prepare_session(id).await.unwrap();
                    assert_eq!(
                        store
                            .read_facts(id, 0, 1, MAXIMUM_STORE_FACT_PAGE_BYTES)
                            .await
                            .unwrap()
                            .facts
                            .len(),
                        1
                    );
                }
                let after = store.cold_validation_metrics();
                eprintln!(
                    "sqlite sessions={size} facts={facts} controls={controls} cycle={cycle} fact_page_calls={size} validation_runs={} vm_steps={} full_scan_steps={} validation_queue_ns={} validation_work_ns={} elapsed={:?}",
                    store.inner.validation_runs.load(Ordering::Relaxed) - previous_runs,
                    VM.load(Ordering::Relaxed),
                    SCANS.load(Ordering::Relaxed),
                    after.queue_dispatch_ns - before.queue_dispatch_ns,
                    after.work_ns - before.work_ns,
                    start.elapsed()
                );
            }
            VM.store(0, Ordering::Relaxed);
            SCANS.store(0, Ordering::Relaxed);
            let validated = store.inner.validation_runs.load(Ordering::Relaxed);
            let last = sessions.last().unwrap();
            for _ in 0..100 {
                let _proof = store.prepare_session(last).await.unwrap();
                store
                    .read_facts(last, 0, 1, MAXIMUM_STORE_FACT_PAGE_BYTES)
                    .await
                    .unwrap();
            }
            assert_eq!(
                store.inner.validation_runs.load(Ordering::Relaxed),
                validated
            );
            eprintln!(
                "sqlite sessions={size} warm_same_session_calls=100 vm_steps={} full_scan_steps={}",
                VM.load(Ordering::Relaxed),
                SCANS.load(Ordering::Relaxed)
            );
        }
    }
}

#[tokio::test]
#[cfg(unix)]
async fn offline_validation_pages_every_session_and_rejects_late_corruption() {
    for count in [0, 256, 257, 513] {
        let root = private_tempdir();
        let store = SqliteStore::initialize(root.path()).unwrap();
        for index in 0..count {
            let header = test_header(&format!("page-{index:04}"));
            store
                .append(AppendBatch {
                    session_id: header.session_id().clone(),
                    expected_seq: 0,
                    header: Some(header),
                    facts: vec![test_fact(1).into()],
                })
                .await
                .unwrap();
        }
        drop(store);
        let database = root.path().join("sessions.sqlite3");
        let before = std::fs::read(&database).unwrap();
        SqliteStore::verify(root.path()).unwrap();
        assert_eq!(std::fs::read(&database).unwrap(), before);
        if count > 256 {
            let db = Connection::open(&database).unwrap();
            db.execute(
                "UPDATE sessions SET header_json='{}' WHERE session_id=?1",
                [format!("page-{:04}", count - 1)],
            )
            .unwrap();
            drop(db);
            assert!(matches!(
                SqliteStore::verify(root.path()),
                Err(StoreError::Corrupt(_))
            ));
        }
    }
}

#[test]
fn offline_identity_pages_bound_retention_and_do_not_skip_invalid_rows() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE sessions (session_id TEXT PRIMARY KEY); CREATE TABLE store_records(record_key TEXT PRIMARY KEY, payload TEXT)")
        .unwrap();
    for index in 0..513 {
        db.execute(
            "INSERT INTO sessions VALUES (?1)",
            [format!("page-{index:04}")],
        )
        .unwrap();
    }
    let mut cursor = None;
    let mut sizes = Vec::new();
    loop {
        let page = crate::validation::session_id_page(&db, cursor.as_ref()).unwrap();
        if page.is_empty() {
            break;
        }
        sizes.push(page.len());
        cursor = page.last().cloned();
    }
    assert_eq!(sizes, [256, 256, 1]);
    for invalid in ["z".repeat(257), "z\0invalid".into(), "z invalid".into()] {
        db.execute("INSERT INTO sessions VALUES (?1)", [&invalid])
            .unwrap();
        assert!(matches!(
            crate::validation::session_id_page(&db, cursor.as_ref()),
            Err(StoreError::Corrupt(_))
        ));
        db.execute("DELETE FROM sessions WHERE session_id=?1", [&invalid])
            .unwrap();
    }
}

#[test]
fn offline_identity_pages_classify_non_text_and_invalid_utf8_as_corruption() {
    for sql in [
        "INSERT INTO sessions VALUES (X'616263')",
        "INSERT INTO sessions VALUES (CAST(X'ff' AS TEXT))",
        "INSERT INTO sessions VALUES (NULL)",
    ] {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE sessions (session_id TEXT PRIMARY KEY); CREATE TABLE store_records(record_key TEXT PRIMARY KEY, payload TEXT)")
            .unwrap();
        db.execute_batch(sql).unwrap();
        let result = crate::validation::session_id_page(&db, None);
        assert!(
            matches!(result, Err(StoreError::Corrupt(_))),
            "{sql}: {result:?}"
        );
    }
}
#[cfg(unix)]
use crate::session_store::{
    LIST_AGENT_CHILDREN_SQL, LIST_READY_MESSAGES_AFTER_SQL, LIST_READY_ROOTS_AFTER_SQL,
};
#[cfg(any(unix, windows))]
use rsi_agent_session_protocol::{AgentPresetId, FrozenAgentSettings};
#[cfg(any(unix, windows))]
use rsi_ai_protocol::ModelRef;
#[cfg(any(unix, windows))]
use rsi_sandbox::SandboxMode;

#[cfg(any(unix, windows))]
pub(crate) fn test_header(session_id: &str) -> SessionHeader {
    SessionHeader::new_local(
        SessionId::new(session_id).unwrap(),
        1,
        "/workspace",
        AgentPresetId::new("test-agent").unwrap(),
        FrozenAgentSettings::new(
            "default",
            "system",
            ModelRef::new("deployment", "model").unwrap(),
            SandboxMode::WorkspaceWrite,
            false,
        )
        .unwrap(),
    )
    .unwrap()
}

#[cfg(any(unix, windows))]
pub(crate) fn test_fact(sequence: u64) -> SessionFact {
    SessionFact::new(
        sequence,
        sequence,
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: TurnId::new(format!("turn-{sequence}")).unwrap(),
            text: "hello".into(),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
    )
    .unwrap()
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn a_maximum_size_fact_seals_and_reads_back_after_reopen() {
    let root = private_tempdir();
    let header = test_header("maximum-fact");
    let first = test_fact(1);
    let big = SessionFact::new(
        2,
        2,
        SessionFactBody::PluginContextCompacted {
            turn_id: TurnId::new("turn-1").unwrap(),
            effect_id: rsi_agent_session_protocol::EffectId::new("effect-max").unwrap(),
            view_sha256: "a".repeat(64),
            checkpoint: Box::new(rsi_agent_session_protocol::PluginCheckpoint {
                plugin: "fixture".into(),
                through_seq: 1,
                start: 0,
                end: 0,
                message: rsi_ai_protocol::Message::user_text("summary").unwrap(),
                summary_blocks: None,
                presentation: Some(serde_json::Value::String(
                    "x".repeat(MAXIMUM_SESSION_FACT_BYTES - 4096),
                )),
            }),
        },
    )
    .unwrap();
    assert!(
        big.encoded_len() > 35 * 1024 * 1024,
        "fixture must exceed 32 MiB to exercise isolated maximum-size segment sealing"
    );
    {
        let store = SqliteStore::open(root.path()).unwrap();
        store
            .append(AppendBatch {
                session_id: header.session_id().clone(),
                expected_seq: 0,
                header: Some(header.clone()),
                facts: vec![first.clone().into(), big.clone().into()],
            })
            .await
            .unwrap();
    }
    SqliteStore::verify(root.path()).unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let page = store
        .read_facts(header.session_id(), 1, 1, MAXIMUM_SESSION_FACT_BYTES)
        .await
        .unwrap();
    assert_eq!(page.facts, vec![big]);
}

#[tokio::test]
#[cfg(unix)]
async fn control_projection_replay_enforces_the_individual_control_bound() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("activation-control-bound");
    store
        .append(AppendBatch {
            session_id: header.session_id().clone(),
            expected_seq: 0,
            header: Some(header.clone()),
            facts: (vec![test_fact(1)]).into_iter().map(Into::into).collect(),
        })
        .await
        .unwrap();
    let mut slot = store.test_catalog().writer.lock().unwrap();
    let writer = slot.connection.as_mut().unwrap();
    let record = AgentControlRecord::new(
        1,
        1,
        AgentControlRecordBody::MessageDiscarded {
            message_id: MessageId::new("discarded").unwrap(),
            reason: MessageDiscardReason::Cancelled,
        },
    )
    .unwrap();
    let mut oversized_json = serde_json::to_string(&record).unwrap();
    oversized_json.extend(std::iter::repeat_n(' ', MAXIMUM_SESSION_FACT_BYTES));
    log_tamper::append_raw_control(
        root.path(),
        writer,
        header.session_id(),
        1,
        0,
        &oversized_json,
    );
    let result = crate::validation::validate_session(root.path(), writer, header.session_id());
    let Err(StoreError::Corrupt(message)) = result else {
        panic!("expected oversized control corruption, got {result:?}");
    };
    let expected = rsi_agent_session_protocol::SessionError::TooLarge {
        kind: "Agent control record",
        maximum: MAXIMUM_SESSION_FACT_BYTES,
        actual: oversized_json.len(),
    };
    assert_eq!(message, expected.to_string());
}

#[tokio::test]
#[cfg(unix)]
async fn poisoned_proof_cache_does_not_override_a_committed_write() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let owner = store.inner.clone();
    assert!(
        std::thread::spawn(move || {
            let _guard = owner.validated_sessions.lock().unwrap();
            panic!("injected validation-cache poison");
        })
        .join()
        .is_err()
    );
    let header = test_header("poisoned-hint");
    let id = header.session_id().clone();
    let commit = store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 0,
            header: Some(header),
            facts: (vec![test_fact(1)]).into_iter().map(Into::into).collect(),
        })
        .await
        .expect("optional cache failure overrode Store admission or commit");
    assert_eq!(commit.durable_seq, 1);
    drop(store);
    SqliteStore::verify(root.path()).expect("committed write did not survive cache failure");
    let store = SqliteStore::open(root.path()).unwrap();
    store.validate_session(&id).await.unwrap();
    assert_eq!(
        store
            .read_facts(
                &id,
                0,
                1,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
            )
            .await
            .unwrap()
            .facts
            .len(),
        1
    );
}

#[test]
fn prepared_store_charge_includes_inline_and_dynamic_config_state() {
    let config = SqliteStoreConfig {
        root: PathBuf::from("/tmp/rsi-agent-store"),
        blank_backend: None,
    };

    assert_eq!(
        store_config_retained_bytes(&config).unwrap(),
        std::mem::size_of::<SqliteStoreConfig>() + config.root.as_os_str().len()
    );
}

#[test]
fn validation_cache_refreshes_only_hits_and_evicts_the_oldest_proof() {
    let mut cache = ValidatedSessionCache::default();
    let key = |index| SessionId::new(format!("{index:0256}")).unwrap();
    for index in 0..VALIDATED_SESSION_CACHE_CAPACITY {
        cache.refresh(&key(index));
    }
    assert!(cache.touch(&key(0)));
    assert!(!cache.touch(&key(4096)));
    assert!(!cache.touch(&key(4096)));
    assert_eq!(cache.proofs.len(), 4096);
    cache.refresh(&key(4096));
    assert!(!cache.touch(&key(1)));
    assert!(cache.touch(&key(0)));
    assert!(cache.touch(&key(4096)));
    assert_eq!(cache.proofs.len(), 4096);
}

#[test]
fn repeated_validation_retains_one_entry_without_displacing_a_neighbor() {
    let id = SessionId::new("retained-proof").unwrap();
    let neighbor = SessionId::new("neighbor").unwrap();
    let mut cache = ValidatedSessionCache::default();
    cache.refresh(&neighbor);
    for _ in 0..=VALIDATED_SESSION_CACHE_CAPACITY {
        cache.refresh(&id);
    }
    assert_eq!(cache.proofs.len(), 2);
    assert!(cache.touch(&neighbor));
    assert!(cache.touch(&id));
}

#[test]
#[cfg(unix)]
fn recent_session_cursor_seeks_both_columns_of_the_ordering_index() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let slot = store.test_catalog().readers[0].lock().unwrap();
    let connection = slot.as_ref().unwrap();
    let detail = connection
        .query_row(
            "EXPLAIN QUERY PLAN
                 SELECT session_id, created_at_ms FROM sessions
                 WHERE (created_at_ms, session_id) < (?1, ?2)
                 ORDER BY created_at_ms DESC, session_id DESC LIMIT ?3",
            params![1_i64, "session", 8_i64],
            |row| row.get::<_, String>(3),
        )
        .unwrap();
    assert!(detail.contains("sessions_by_created_at"));
    assert!(detail.contains("created_at_ms,session_id"), "{detail}");
}

#[test]
#[cfg(unix)]
fn agent_cursor_queries_seek_their_complete_ordering_keys() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let slot = store.test_catalog().readers[0].lock().unwrap();
    let connection = slot.as_ref().unwrap();

    let ready_messages = connection
        .query_row(
            &format!("EXPLAIN QUERY PLAN {LIST_READY_MESSAGES_AFTER_SQL}"),
            params!["root", 1_i64, "session", 1_i64, 8_i64],
            |row| row.get::<_, String>(3),
        )
        .unwrap();
    assert!(
        ready_messages.contains("INDEX ready_by_root (<expr>=? AND <expr>>?)"),
        "{ready_messages}"
    );
    assert!(!ready_messages.contains("TEMP B-TREE"), "{ready_messages}");

    let children = connection
        .query_row(
            &format!("EXPLAIN QUERY PLAN {LIST_AGENT_CHILDREN_SQL}"),
            params!["parent", "session", 8_i64],
            |row| row.get::<_, String>(3),
        )
        .unwrap();
    assert!(
        children.contains("INDEX child_records (<expr>=? AND record_key>? AND record_key<?)"),
        "{children}"
    );

    let ready_roots = connection
        .query_row(
            &format!("EXPLAIN QUERY PLAN {LIST_READY_ROOTS_AFTER_SQL}"),
            ["root"],
            |row| row.get::<_, String>(3),
        )
        .unwrap();
    assert!(
        ready_roots.contains("INDEX ready_by_root (<expr>>?)"),
        "{ready_roots}"
    );
}

#[tokio::test]
#[cfg(unix)]
async fn concurrent_first_access_runs_one_session_validation() {
    let root = private_tempdir();
    let session_id = SessionId::new("session-single-flight").unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    store
        .append(AppendBatch {
            session_id: session_id.clone(),
            expected_seq: 0,
            header: Some(test_header(session_id.as_str())),
            facts: (vec![test_fact(1)]).into_iter().map(Into::into).collect(),
        })
        .await
        .unwrap();
    drop(store);

    let store = Arc::new(SqliteStore::open(root.path()).unwrap());
    let barrier = Arc::new(tokio::sync::Barrier::new(17));
    let mut tasks = Vec::new();
    for _ in 0..16 {
        let store = Arc::clone(&store);
        let barrier = Arc::clone(&barrier);
        let session_id = session_id.clone();
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            store.validate_session(&session_id).await.unwrap();
            store.header(&session_id).await.unwrap()
        }));
    }
    barrier.wait().await;
    for task in tasks {
        assert_eq!(task.await.unwrap().session_id(), &session_id);
    }
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 1);
}

#[tokio::test]
#[cfg(unix)]
async fn repeated_recent_listing_does_not_validate_history() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let session_id = SessionId::new("session-recent-cache").unwrap();
    store
        .append(AppendBatch {
            session_id: session_id.clone(),
            expected_seq: 0,
            header: Some(test_header(session_id.as_str())),
            facts: (vec![test_fact(1)]).into_iter().map(Into::into).collect(),
        })
        .await
        .unwrap();
    drop(store);

    let store = SqliteStore::open(root.path()).unwrap();
    assert_eq!(
        store
            .list_recent_sessions(
                &rsi_agent_store_protocol::ExecutionLocations::all(),
                None,
                1,
                None
            )
            .await
            .unwrap()
            .sessions
            .len(),
        1
    );
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 0);
    assert_eq!(
        store
            .list_recent_sessions(
                &rsi_agent_store_protocol::ExecutionLocations::all(),
                None,
                1,
                None
            )
            .await
            .unwrap()
            .sessions
            .len(),
        1
    );
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 0);
}

#[tokio::test]
#[cfg(unix)]
async fn validated_session_eviction_causes_exactly_one_safe_revalidation() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let first = SessionId::new("session-000").unwrap();
    store
        .append(AppendBatch {
            session_id: first.clone(),
            expected_seq: 0,
            header: Some(test_header(first.as_str())),
            facts: (vec![test_fact(1)]).into_iter().map(Into::into).collect(),
        })
        .await
        .unwrap();
    for index in 1..=VALIDATED_SESSION_CACHE_CAPACITY {
        let session_id = SessionId::new(format!("session-{index:03}")).unwrap();
        store
            .append(AppendBatch {
                session_id: session_id.clone(),
                expected_seq: 0,
                header: Some(test_header(session_id.as_str())),
                facts: (vec![test_fact(1)]).into_iter().map(Into::into).collect(),
            })
            .await
            .unwrap();
    }
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 0);

    store.validate_session(&first).await.unwrap();
    assert_eq!(store.header(&first).await.unwrap().session_id(), &first);
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 1);
    store.validate_session(&first).await.unwrap();
    assert_eq!(store.header(&first).await.unwrap().session_id(), &first);
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 1);
}

#[tokio::test]
#[cfg(unix)]
async fn reader_observes_complete_snapshots_across_an_uncommitted_writer() {
    let root = private_tempdir();
    let session_id = SessionId::new("session-snapshot").unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    store
        .append(AppendBatch {
            session_id: session_id.clone(),
            expected_seq: 0,
            header: Some(test_header(session_id.as_str())),
            facts: (vec![test_fact(1)]).into_iter().map(Into::into).collect(),
        })
        .await
        .unwrap();

    let database = root.path().join("sessions.sqlite3");
    let writer_root = root.path().to_path_buf();
    let writer_session = session_id.clone();
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        let mut connection = Connection::open(database).unwrap();
        configure_writer(&connection).unwrap();
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let batch = AppendBatch {
            session_id: writer_session,
            expected_seq: 1,
            header: None,
            facts: (vec![test_fact(2)]).into_iter().map(Into::into).collect(),
        };
        let references = reference_index::Writer::new(&transaction, &batch.session_id).unwrap();
        let mut journal = crate::session_log::LogRollbackJournal::default();
        append_facts(
            &writer_root,
            &transaction,
            &batch,
            &references,
            &mut journal,
        )
        .unwrap();
        entered_tx.send(()).unwrap();
        release_rx.recv().unwrap();
        journal.commit(|| transaction.commit()).unwrap();
    });

    entered_rx.await.unwrap();
    let before = store
        .read_facts(
            &session_id,
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(before.durable_seq, 1);
    assert_eq!(before.facts.len(), 1);
    release_tx.send(()).unwrap();
    tokio::task::spawn_blocking(move || writer.join().unwrap())
        .await
        .unwrap();
    let after = store
        .read_facts(
            &session_id,
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(after.durable_seq, 2);
    assert_eq!(after.facts.len(), 2);

    let slot = store.test_catalog().readers[0].lock().unwrap();
    let reader = slot.as_ref().unwrap();
    assert_eq!(
        reader
            .query_row("PRAGMA query_only", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        reader
            .query_row("PRAGMA busy_timeout", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        5_000
    );
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn cancelled_blocking_jobs_retain_the_root_writer_lease() {
    for kind in ["reader", "validation", "writer", "cas", "publication"] {
        let root = private_tempdir();
        let store = SqliteStore::initialize(root.path()).unwrap();
        let owner = Arc::downgrade(&store.inner);
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let task = tokio::spawn(async move {
            let operation = move || {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            };
            match kind {
                "reader" => store.with_reader(move |_| operation()).await,
                "validation" => store.with_validation(move |_| operation()).await,
                "writer" => store.with_writer(move |_| operation()).await,
                "publication" => store.with_cas_publication(operation).await,
                _ => store.with_cas(operation).await,
            }
        });
        entered_rx.await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(owner.upgrade().is_some(), "{kind}");
        assert!(
            matches!(
                SqliteStore::open(root.path()),
                Err(StoreError::WriterLocked)
            ),
            "{kind}"
        );
        release_tx.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while owner.strong_count() != 0 {
                tokio::task::yield_now().await;
            }
            loop {
                match SqliteStore::open(root.path()) {
                    Ok(reopened) => {
                        drop(reopened);
                        break;
                    }
                    Err(StoreError::WriterLocked) => tokio::task::yield_now().await,
                    Err(error) => panic!("{kind}: {error}"),
                }
            }
        })
        .await
        .unwrap();
        SqliteStore::verify(root.path()).unwrap();
    }
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn cas_publication_does_not_occupy_the_payload_read_lane() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let reference = store
        .put_cas(Arc::from(b"independent payload".as_slice()))
        .await
        .unwrap();
    let publisher = store.clone();
    let (entered, entering) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::channel();
    let task = tokio::spawn(async move {
        publisher
            .with_cas_publication(move || {
                entered.send(()).unwrap();
                released.recv().unwrap();
                Ok(())
            })
            .await
    });
    entering.await.unwrap();
    let admission = store.inner.cas_admission.clone().try_acquire_owned();
    let independent = admission.is_ok();
    drop(admission);
    let read = if independent {
        Some(
            store
                .read_cas(&reference, rsi_api_protocol::ByteBudget::default().into())
                .await,
        )
    } else {
        None
    };
    release.send(()).unwrap();
    task.await.unwrap().unwrap();
    assert!(
        independent,
        "publication must leave the payload lane available"
    );
    assert_eq!(read.unwrap().unwrap().as_ref(), b"independent payload");
}

#[test]
fn schema_admission_reads_the_catalog_once_and_rejects_undeclared_objects() {
    use rusqlite::trace::{TraceEvent, TraceEventCodes};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static STATEMENTS: AtomicUsize = AtomicUsize::new(0);
    let mut db = Connection::open_in_memory().unwrap();
    initialize_or_validate_schema(&mut db, true).unwrap();
    db.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(|event: TraceEvent<'_>| {
            if matches!(event, TraceEvent::Stmt(..)) {
                STATEMENTS.fetch_add(1, Ordering::Relaxed);
            }
        }),
    )
    .unwrap();
    validate_schema_shape(&db).unwrap();
    assert_eq!(STATEMENTS.load(Ordering::Relaxed), 1);

    db.execute_batch("CREATE TABLE sqliteExtensions (extension TEXT)")
        .unwrap();
    assert!(matches!(
        validate_schema_shape(&db),
        Err(StoreError::Corrupt(_))
    ));
}

#[test]
fn schema_initialization_preserves_foreign_unversioned_catalogs() {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE VIEW report AS SELECT 1 AS value")
        .unwrap();
    assert!(initialize_or_validate_schema(&mut db, true).is_err());
    assert_eq!(pragma_user_version(&db).unwrap(), 0);
    assert_eq!(
        db.query_row("SELECT value FROM report", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert!(!db.table_exists(None, "sessions").unwrap());
}

#[test]
#[cfg(unix)]
fn null_schema_definition_is_corruption() {
    let root = private_tempdir();
    drop(SqliteStore::initialize(root.path()).unwrap());
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    connection.execute_batch("PRAGMA writable_schema=ON; UPDATE sqlite_master SET sql=NULL WHERE type='index' AND name='pending_records'").unwrap();
    drop(connection);
    assert!(matches!(
        SqliteStore::open(root.path()),
        Err(StoreError::Corrupt(_))
    ));
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
#[cfg(unix)]
async fn missing_subtree_session_is_corruption() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("orphan-root");
    store
        .append(AppendBatch {
            session_id: header.session_id().clone(),
            expected_seq: 0,
            header: Some(header.clone()),
            facts: (vec![test_fact(1)]).into_iter().map(Into::into).collect(),
        })
        .await
        .unwrap();
    store.test_catalog().writer.lock().unwrap().connection.as_ref().unwrap().execute_batch(
        r#"INSERT INTO store_records (record_key, payload) VALUES ('an:missing-session', '{"r":"orphan-root","p":"orphan-root","path":"[1]","t":"child","o":"{}"}');"#
    ).unwrap();
    assert!(matches!(
        store.read_agent_subtree_snapshot(header.session_id()).await,
        Err(StoreError::Corrupt(_))
    ));
}

#[test]
#[cfg(unix)]
fn schema_literals_are_compared_without_normalization() {
    for (kind, name, literal) in [
        ("index", "pending_records", "waiting"),
        ("index", "pending_records", "deleting"),
    ] {
        for replacement in [
            literal.to_uppercase(),
            format!("{} {}", &literal[..1], &literal[1..]),
            format!("{literal} "),
            format!("{literal};"),
        ] {
            let root = private_tempdir();
            drop(SqliteStore::initialize(root.path()).unwrap());
            SqliteStore::verify(root.path()).unwrap();
            let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
            let observed: String = db
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE type=?1 AND name=?2",
                    params![kind, name],
                    |row| row.get(0),
                )
                .unwrap();
            let mutated = observed.replace(&format!("'{literal}'"), &format!("'{replacement}'"));
            assert_ne!(observed, mutated);
            db.execute_batch("PRAGMA writable_schema=ON").unwrap();
            db.execute(
                "UPDATE sqlite_master SET sql=?1 WHERE type=?2 AND name=?3",
                params![mutated, kind, name],
            )
            .unwrap();
            drop(db);
            assert!(matches!(
                SqliteStore::open(root.path()),
                Err(StoreError::Corrupt(_))
            ));
            assert!(matches!(
                SqliteStore::verify(root.path()),
                Err(StoreError::Corrupt(_))
            ));
        }
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One cold-open scenario proves every guarded projection and transaction rollback.
#[cfg(unix)]
async fn cold_subtree_and_quiescence_reject_a_descendant_missing_its_indexes() {
    for prefix in ["ot:", "pm:", "aa:"] {
        let root = private_tempdir();
        let parent = test_header("cold-proof-parent");
        let child_id = SessionId::new("cold-proof-child").unwrap();
        let child = test_child_header(&parent, child_id.as_str());
        let store = SqliteStore::open(root.path()).unwrap();
        for header in [parent.clone(), child] {
            store
                .append(AppendBatch {
                    session_id: header.session_id().clone(),
                    expected_seq: 0,
                    header: Some(header),
                    facts: (vec![test_fact(1)]).into_iter().map(Into::into).collect(),
                })
                .await
                .unwrap();
        }
        store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: child_id.clone(),
                    expected_fact_seq: 1,
                    expected_control_seq: 0,
                    header: None,
                    facts: Vec::new(),
                    controls: vec![
                        AgentControlRecord::new(
                            1,
                            1,
                            AgentControlRecordBody::MessageAccepted {
                                message: rsi_agent_session_protocol::AgentMessage {
                                    message_id: MessageId::new("pending-child").unwrap(),
                                    source: AgentMessageSource::Human { attribution: None },
                                    content: vec![
                                        rsi_agent_session_protocol::AgentMessageContent::Text {
                                            text: "pending".into(),
                                        },
                                    ],
                                    options: rsi_agent_session_protocol::MessageOptions::default(),
                                },
                                delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
                                bound_turn_id: None,
                                root_session_id: parent.session_id().clone(),
                                target: MessageTarget::NextTurn,
                                wake_required: true,
                            },
                        )
                        .unwrap(),
                        AgentControlRecord::new(
                            2,
                            2,
                            AgentControlRecordBody::ActivationStarted {
                                activation_id: ActivationId::new("child-active").unwrap(),
                                parent_session_id: Some(parent.session_id().clone()),
                                root_session_id: parent.session_id().clone(),
                                path: rsi_agent_session_protocol::AgentPath::new(vec![1]).unwrap(),
                            },
                        )
                        .unwrap(),
                    ],
                }],
                required_active_activations: Vec::new(),
                quiescent_descendants_of: None,
            })
            .await
            .unwrap();
        drop(store);
        let store = SqliteStore::open(root.path()).unwrap();
        for _ in 0..2 {
            let snapshot = store
                .read_agent_subtree_snapshot(parent.session_id())
                .await
                .unwrap();
            assert_eq!(snapshot.descendants.len(), 1);
            assert!(snapshot.descendants[0].status.has_open_turn);
        }
        assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 2);
        drop(store);
        let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        connection
            .pragma_update(None, "foreign_keys", false)
            .unwrap();
        if prefix == "aa:" {
            connection
                .execute(
                    "DELETE FROM store_records WHERE record_key = ?1",
                    [format!("aa:{}", child_id.as_str())],
                )
                .unwrap();
        } else {
            connection
                .execute(
                    "DELETE FROM store_records WHERE record_key >= ?1 AND record_key < ?2",
                    params![
                        format!("{prefix}{}\x01", child_id.as_str()),
                        format!("{prefix}{}\x02", child_id.as_str()),
                    ],
                )
                .unwrap();
        }
        drop(connection);
        let store = SqliteStore::open(root.path()).unwrap();
        assert!(store.header(&child_id).await.is_ok());
        assert!(matches!(
            store.read_agent_subtree_snapshot(parent.session_id()).await,
            Err(StoreError::Corrupt(_))
        ));
        assert!(matches!(
            store
                .commit_agent(AtomicAgentCommit {
                    sessions: vec![AtomicSessionAppend {
                        session_id: parent.session_id().clone(),
                        expected_fact_seq: 1,
                        expected_control_seq: 0,
                        header: None,
                        facts: (vec![test_fact(2)]).into_iter().map(Into::into).collect(),
                        controls: Vec::new()
                    }],
                    required_active_activations: Vec::new(),
                    quiescent_descendants_of: Some((parent.session_id().clone()).into()),
                })
                .await,
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(
            store
                .read_facts(
                    parent.session_id(),
                    0,
                    8,
                    rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
                )
                .await
                .unwrap()
                .durable_seq,
            1
        );
    }
}

#[tokio::test]
#[cfg(unix)]
async fn subtree_snapshot_rejects_cycles_and_oversized_lineage_fields() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let parent = test_header("subtree-root");
    for header in [parent.clone(), test_child_header(&parent, "subtree-child")] {
        store
            .append(AppendBatch {
                session_id: header.session_id().clone(),
                expected_seq: 0,
                header: Some(header),
                facts: (vec![test_fact(1)]).into_iter().map(Into::into).collect(),
            })
            .await
            .unwrap();
    }
    let id = SessionId::new("subtree-root").unwrap();
    assert_eq!(
        store
            .read_agent_subtree_snapshot(&id)
            .await
            .unwrap()
            .descendants
            .len(),
        1
    );
    for (field, value) in [
        ("$.t", "x".repeat(257)),
        ("$.t", "invalid name".into()),
        ("$.path", " ".repeat(4096)),
        ("$.o", " ".repeat(4097)),
        (
            "$.extra",
            "x".repeat(catalog_records::MAXIMUM_RECORD_PAYLOAD_BYTES),
        ),
    ] {
        let original: String = {
            let mut slot = store.test_catalog().writer.lock().unwrap();
            let writer = slot.connection.as_mut().unwrap();
            let original = writer
                .query_row(
                    "SELECT payload FROM store_records WHERE record_key='an:subtree-child'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            writer
                .execute(
                    &format!("UPDATE store_records SET payload=json_set(payload, '{field}', ?1) WHERE record_key='an:subtree-child'"),
                    [&value],
                )
                .unwrap();
            original
        };
        assert!(matches!(
            store.read_agent_subtree_snapshot(&id).await,
            Err(StoreError::Corrupt(_))
        ));
        store
            .test_catalog()
            .writer
            .lock()
            .unwrap()
            .connection
            .as_ref()
            .unwrap()
            .execute(
                "UPDATE store_records SET payload=?1 WHERE record_key='an:subtree-child'",
                [&original],
            )
            .unwrap();
    }
    store.test_catalog().writer.lock().unwrap().connection.as_ref().unwrap().execute(
        r#"INSERT INTO store_records (record_key, payload) VALUES ('an:subtree-root', '{"r":"subtree-root","p":"subtree-child","path":"[2]","t":"root","o":"{}"}');"#,
        [],
    ).unwrap();
    assert!(matches!(
        store.read_agent_subtree_snapshot(&id).await,
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one causal allocation probe compares all public fact-page boundaries"
)]
#[cfg(unix)]
async fn fact_pages_admit_stored_lengths_before_materializing_the_next_body() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = SessionId::new("length-admission").unwrap();
    let turn = TurnId::new("turn-1").unwrap();
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 0,
            header: Some(test_header(id.as_str())),
            facts: (vec![test_fact(1)]).into_iter().map(Into::into).collect(),
        })
        .await
        .unwrap();
    for seq in 2..=4 {
        let fact = SessionFact::new(
            seq,
            seq,
            SessionFactBody::ModelAttemptSettled {
                purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
                turn_id: turn.clone(),
                effect_id: rsi_agent_session_protocol::EffectId::new(format!("model-{seq}"))
                    .unwrap(),
                attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                    [
                        rsi_ai_protocol::LanguageEvent::ContentStarted {
                            index: 0,
                            content: rsi_ai_protocol::ContentStart::Text,
                        },
                        rsi_ai_protocol::LanguageEvent::ContentDelta {
                            index: 0,
                            delta: rsi_ai_protocol::ContentDelta::Text(
                                "x".repeat(23 * 1024 * 1024),
                            ),
                        },
                        rsi_ai_protocol::LanguageEvent::ContentFinished { index: 0 },
                        rsi_ai_protocol::LanguageEvent::Finished {
                            reason: rsi_ai_protocol::FinishReason::Stop,
                            replay: None,
                        },
                    ]
                    .into_iter()
                    .map(|event| (0, event)),
                    true,
                )
                .unwrap(),
            },
        )
        .unwrap();
        store
            .append(AppendBatch {
                session_id: id.clone(),
                expected_seq: seq - 1,
                header: None,
                facts: (vec![fact]).into_iter().map(Into::into).collect(),
            })
            .await
            .unwrap();
    }
    let count = || store.inner.fact_materializations.swap(0, Ordering::Relaxed);
    let suffix = store
        .read_fact_suffix(&id, 1024, 16 * 1024 * 1024)
        .await
        .unwrap();
    assert!(suffix.facts.is_empty());
    assert!(suffix.byte_limited);
    assert_eq!(suffix.through_seq, 4);
    assert_eq!(suffix.encoded_bytes, 0);
    assert_eq!(
        count(),
        0,
        "an oversized first suffix body must never materialize"
    );
    let window = store
        .read_fact_window(&id, 0, 256, 16 * 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(window.through_seq, 4);
    assert_eq!(window.facts.len(), 1);
    assert_eq!(
        window.omitted.iter().map(|row| row.seq).collect::<Vec<_>>(),
        vec![2, 3, 4]
    );
    assert_eq!(
        count(),
        1,
        "length-only omissions never materialize any of the 30 MiB originals"
    );
    let window = store
        .read_fact_window(&id, 1, 256, 16 * 1024 * 1024)
        .await
        .unwrap();
    assert!(window.facts.is_empty());
    assert_eq!(window.through_seq, 4);
    assert_eq!(
        count(),
        0,
        "the first forward original obeys the caller's budget"
    );
    let page = store
        .read_facts(
            &id,
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(page.facts.len(), 3);
    assert_eq!(count(), 3);
    drop(page);
    let page = store
        .read_facts(
            &id,
            2,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(page.facts[0].seq(), 3);
    assert_eq!(page.facts.len(), 2);
    assert_eq!(count(), 2);
    drop(page);
    let page = store
        .read_facts_before(
            &id,
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(page.facts[0].seq(), 3);
    assert!(page.has_more);
    assert_eq!(count(), 2);
    drop(page);
    let page = store
        .read_turn_facts(
            &id,
            &turn,
            1,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(page.facts[0].seq(), 2);
    assert!(page.has_more);
    assert_eq!(count(), 2);
    drop(page);
    let page = store
        .read_turn_facts(
            &id,
            &turn,
            2,
            1,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(page.facts[0].seq(), 3);
    assert!(page.has_more);
    assert_eq!(count(), 1, "count lookahead must not materialize a body");
}

#[tokio::test]
#[cfg(unix)]
async fn control_pages_admit_stored_lengths_before_materializing_the_next_body() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("control-length-admission");
    store
        .append(AppendBatch {
            session_id: header.session_id().clone(),
            expected_seq: 0,
            header: Some(header.clone()),
            facts: (vec![test_fact(1)]).into_iter().map(Into::into).collect(),
        })
        .await
        .unwrap();
    {
        let mut slot = store.test_catalog().writer.lock().unwrap();
        let writer = slot.connection.as_mut().unwrap();
        // Valid JSON whitespace exercises the stored-byte bound independently of
        // the much smaller canonical record. No mailbox projection is consulted.
        for seq in 1..=2 {
            let record = AgentControlRecord::new(
                seq,
                seq,
                AgentControlRecordBody::MessageDiscarded {
                    message_id: MessageId::new(format!("discarded-{seq}")).unwrap(),
                    reason: MessageDiscardReason::Cancelled,
                },
            )
            .unwrap();
            let mut json = serde_json::to_string(&record).unwrap();
            json.extend(std::iter::repeat_n(' ', 32 * 1024 * 1024));
            log_tamper::append_raw_control(root.path(), writer, header.session_id(), seq, 0, &json);
        }
    }
    let page = store
        .read_controls(
            header.session_id(),
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(page.records.len(), 1);
    assert_eq!(page.records[0].seq(), 1);
    let next = store
        .read_controls(
            header.session_id(),
            1,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(next.records.len(), 1);
    assert_eq!(next.records[0].seq(), 2);
}

#[tokio::test]
#[cfg(unix)]
async fn metadata_catalog_larger_than_validation_cache_never_validates_history() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    for index in 0..=VALIDATED_SESSION_CACHE_CAPACITY {
        let id = SessionId::new(format!("metadata-{index:03}")).unwrap();
        store
            .append(AppendBatch {
                session_id: id.clone(),
                expected_seq: 0,
                header: Some(test_header(id.as_str())),
                facts: (vec![test_fact(1)]).into_iter().map(Into::into).collect(),
            })
            .await
            .unwrap();
    }
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    for _ in 0..2 {
        let mut cursor = None;
        loop {
            let page = store
                .list_recent_sessions(
                    &rsi_agent_store_protocol::ExecutionLocations::all(),
                    cursor.as_ref(),
                    256,
                    None,
                )
                .await
                .unwrap();
            for session in &page.sessions {
                store.header(session.header.session_id()).await.unwrap();
            }
            if !page.has_more {
                break;
            }
            cursor = page.sessions.last().map(StoreRecentSession::cursor);
        }
    }
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 0);
    assert_eq!(
        store.inner.validated_sessions.lock().unwrap().proofs.len(),
        0
    );
}

#[cfg(unix)]
fn pause_next_validation(
    store: &SqliteStore,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    std::sync::mpsc::Sender<()>,
) {
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    *store.inner.validation_barrier.lock().unwrap() = Some((entered_tx, release_rx));
    (entered_rx, release_tx)
}

#[cfg(any(unix, windows))]
pub(super) async fn seed_session(store: &SqliteStore, name: &str) -> SessionId {
    let id = SessionId::new(name).unwrap();
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 0,
            header: Some(test_header(name)),
            facts: (vec![test_fact(1)]).into_iter().map(Into::into).collect(),
        })
        .await
        .unwrap();
    id
}

#[tokio::test]
#[cfg(unix)]
async fn paused_cold_validation_does_not_block_foreground_reads_or_writes() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let cold = seed_session(&store, "cold").await;
    let warm = seed_session(&store, "warm").await;
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    store.prepare_session(&warm).await.unwrap();
    let (entered, release) = pause_next_validation(&store);
    let worker = store.clone();
    let validation = tokio::spawn(async move { worker.prepare_session(&cold).await });
    entered.await.unwrap();
    let foreground = tokio::time::timeout(Duration::from_secs(2), async {
        store.header(&warm).await.unwrap();
        store
            .read_facts(
                &warm,
                0,
                1,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
            )
            .await
            .unwrap();
        store
            .append(AppendBatch {
                session_id: warm.clone(),
                expected_seq: 1,
                header: None,
                facts: (vec![test_fact(2)]).into_iter().map(Into::into).collect(),
            })
            .await
            .unwrap();
        store.inspect_session(&warm).await.unwrap();
        store.read_agent_subtree_snapshot(&warm).await.unwrap();
    })
    .await;
    release.send(()).unwrap();
    validation.await.unwrap().unwrap();
    foreground.expect("cold validation held a foreground connection");
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 2);
}

#[cfg(unix)]
async fn drain_cold_validation(store: &SqliteStore) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if store
                .inner
                .cold_validation
                .flights
                .lock()
                .unwrap()
                .is_empty()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("cold worker did not settle");
}

#[tokio::test]
#[cfg(unix)]
async fn last_waiter_cancellation_preserves_reusable_validation_proof() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "cancelled-validator").await;
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    let (entered, release) = pause_next_validation(&store);
    let worker = store.clone();
    let candidate = id.clone();
    let first = tokio::spawn(async move { worker.validate_session(&candidate).await });
    entered.await.unwrap();
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    let mut next = Box::pin(store.validate_session(&id));
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(next.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(2), next)
        .await
        .unwrap()
        .unwrap();
    drain_cold_validation(&store).await;
    assert!(store.inner.touch_validated_session(&id));
    let _proof = store.prepare_session(&id).await.unwrap();
    store
        .read_facts(
            &id,
            0,
            1,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 1);
}

#[tokio::test]
#[cfg(unix)]
async fn one_cancelled_waiter_preserves_shared_work_for_another() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "shared-validator").await;
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    let (entered, release) = pause_next_validation(&store);
    let worker = store.clone();
    let candidate = id.clone();
    let first = tokio::spawn(async move { worker.validate_session(&candidate).await });
    entered.await.unwrap();
    let worker = store.clone();
    let candidate = id.clone();
    let second = tokio::spawn(async move { worker.validate_session(&candidate).await });
    while store.cold_validation_metrics().shared_flights == 0 {
        tokio::task::yield_now().await;
    }
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    release.send(()).unwrap();
    second.await.unwrap().unwrap();
    assert!(store.inner.touch_validated_session(&id));
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 1);
}

#[tokio::test]
#[cfg(unix)]
async fn queued_reusable_validation_survives_last_waiter_cancellation() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "queued-validator").await;
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    let permit = store
        .inner
        .validation_admission
        .clone()
        .acquire_owned()
        .await
        .unwrap();
    let mut first = Box::pin(store.validate_session(&id));
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(first.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    drop(first);
    drop(permit);
    drain_cold_validation(&store).await;
    assert!(store.inner.touch_validated_session(&id));
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 1);
}

#[tokio::test]
#[cfg(unix)]
async fn operational_reads_reuse_proofs_under_bounded_scan_pressure() {
    for count in [256, 257, 512] {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        let mut sessions = Vec::new();
        for index in 0..count {
            sessions.push(seed_session(&store, &format!("operational-{index}")).await);
        }
        drop(store);
        let store = SqliteStore::open(root.path()).unwrap();
        for misses in [count, 0, 0, 0, 0] {
            let previous = store.inner.validation_runs.load(Ordering::Relaxed);
            for id in &sessions {
                let _proof = store.prepare_session(id).await.unwrap();
                let page = store
                    .read_facts(
                        id,
                        0,
                        1,
                        rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                    )
                    .await
                    .unwrap();
                assert_eq!(page.facts.len(), 1);
            }
            assert_eq!(
                store.inner.validation_runs.load(Ordering::Relaxed),
                previous + misses
            );
            assert_eq!(
                store.inner.validated_sessions.lock().unwrap().proofs.len(),
                sessions.len()
            );
        }
    }
}

#[cfg(unix)]
fn discarded_message_controls(id: &SessionId, count: u64) -> Vec<AgentControlRecord> {
    let mut controls = Vec::new();
    for seq in (1..=count).step_by(2) {
        let message_id = MessageId::new(format!("message-{seq}")).unwrap();
        controls.push(
            AgentControlRecord::new(
                seq,
                seq,
                AgentControlRecordBody::MessageAccepted {
                    message: AgentMessage {
                        message_id: message_id.clone(),
                        source: AgentMessageSource::Human { attribution: None },
                        content: vec![rsi_agent_session_protocol::AgentMessageContent::Text {
                            text: "bounded".into(),
                        }],
                        options: rsi_agent_session_protocol::MessageOptions::default(),
                    },
                    delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
                    bound_turn_id: None,
                    root_session_id: id.clone(),
                    target: MessageTarget::NextTurn,
                    wake_required: true,
                },
            )
            .unwrap(),
        );
        controls.push(
            AgentControlRecord::new(
                seq + 1,
                seq + 1,
                AgentControlRecordBody::MessageDiscarded {
                    message_id,
                    reason: MessageDiscardReason::Cancelled,
                },
            )
            .unwrap(),
        );
    }
    controls
}

#[tokio::test]
#[cfg(unix)]
async fn cold_control_replay_decodes_each_record_once() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "single-decode").await;
    let controls = discarded_message_controls(&id, 500);
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: id.clone(),
                expected_fact_seq: 1,
                expected_control_seq: 0,
                header: None,
                facts: vec![],
                controls,
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    store.prepare_session(&id).await.unwrap();
    store
        .read_agent_mailbox(&id, rsi_agent_store_protocol::MailboxRead::All)
        .await
        .unwrap();
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 1);
    assert_eq!(store.inner.control_decodes.load(Ordering::Relaxed), 500);
    assert_one_header_read_for_control_validation(&store, &id).await;
    drop(store);
    validation::CONTROL_DECODES.set(0);
    SqliteStore::verify(root.path()).unwrap();
    assert_eq!(
        validation::CONTROL_DECODES.get(),
        500,
        "offline audit must decode each control only once"
    );
    // Fixed valid history; vary only short FK-valid excess index cardinality.
    for count in [1, 125, 250] {
        let database = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        database
            .execute_batch("PRAGMA foreign_keys = ON; DELETE FROM store_records WHERE substr(record_key, 1, 3) = 'pm:'")
            .unwrap();
        database
            .execute(
                "WITH RECURSIVE cnt(seq) AS (
                     SELECT 1 UNION ALL SELECT seq + 2 FROM cnt WHERE seq + 2 <= 500
                 )
                 INSERT INTO store_records (record_key, payload)
                 SELECT 'pm:' || ?1 || char(1) || printf('excess-%04d', seq),
                        json_object(
                            'ac', seq,
                            'r', ?1,
                            'src', 'human',
                            'rc', seq,
                            'rt', seq,
                            'at', seq
                        )
                 FROM cnt LIMIT ?2",
                params![id.as_str(), count],
            )
            .unwrap();
        let violations: i64 = database
            .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(violations, 0);
        let _ = database.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
        drop(database);
        let store = SqliteStore::open(root.path()).unwrap();
        assert!(matches!(
            store.prepare_session(&id).await,
            Err(StoreError::Corrupt(_))
        ));
        drop(store);
        assert!(matches!(
            SqliteStore::verify(root.path()),
            Err(StoreError::Corrupt(_))
        ));
    }
}

#[cfg(unix)]
async fn assert_one_header_read_for_control_validation(store: &SqliteStore, id: &SessionId) {
    let id = id.clone();
    let root = Arc::clone(&store.inner.root);
    let reads = store
        .with_validation(move |connection| {
            crate::validation::HEADER_READS.set(0);
            validate_session(&root, connection, &id)?;
            Ok(crate::validation::HEADER_READS.get())
        })
        .await
        .unwrap();
    assert_eq!(
        reads, 1,
        "immutable Header must be shared across all control projections"
    );
}

#[tokio::test]
#[cfg(unix)]
async fn cold_activation_replay_reads_the_immutable_header_once() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "activation-header-reads").await;
    let controls = (1..=500)
        .step_by(2)
        .flat_map(|seq| {
            let activation_id = ActivationId::new(format!("activation-{seq}")).unwrap();
            [
                AgentControlRecord::new(
                    seq,
                    seq,
                    AgentControlRecordBody::ActivationStarted {
                        activation_id: activation_id.clone(),
                        parent_session_id: None,
                        root_session_id: id.clone(),
                        path: rsi_agent_session_protocol::AgentPath::root(),
                    },
                )
                .unwrap(),
                AgentControlRecord::new(
                    seq + 1,
                    seq + 1,
                    AgentControlRecordBody::ActivationSettled {
                        activation_id,
                        outcome: rsi_agent_session_protocol::ActivationOutcome::Completed {
                            result: None,
                        },
                    },
                )
                .unwrap(),
            ]
        })
        .collect();
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: id.clone(),
                expected_fact_seq: 1,
                expected_control_seq: 0,
                header: None,
                facts: Vec::new(),
                controls,
            }],
            required_active_activations: Vec::new(),
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    assert_one_header_read_for_control_validation(&store, &id).await;
    drop(store);
    SqliteStore::verify(root.path()).unwrap();
}

#[cfg(any(unix, windows))]
fn test_child_header(parent: &SessionHeader, id: &str) -> SessionHeader {
    let mut path = parent.agent_path().segments().to_vec();
    path.push(1);
    parent
        .forked_child(
            SessionId::new(id).unwrap(),
            2,
            rsi_agent_session_protocol::ForkOrigin {
                parent: rsi_agent_session_protocol::HistoryOrigin {
                    parent_session_id: parent.session_id().clone(),
                    parent_header_fingerprint: parent.fingerprint().to_owned(),
                    point: rsi_agent_session_protocol::ForkPoint::BeforeTurn {
                        turn_id: TurnId::new("turn-1").unwrap(),
                    },
                    resolved_after_seq: 0,
                    resolved_fact_seq: 0,
                    resolved_control_seq: 0,
                    requested_turns: rsi_agent_session_protocol::ForkTurnSelection::None,
                    effective_turns: 0,
                }
                .into(),
                root_session_id: parent.agent_root_id().clone(),
                path: rsi_agent_session_protocol::AgentPath::new(path).unwrap(),
                task_name: "child".into(),
            },
            rsi_agent_session_protocol::ModelSelection::baseline(parent.settings()),
            None,
        )
        .unwrap()
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn a_guard_reads_activity_once_and_does_not_publish_proofs_on_rollback() {
    static READS: AtomicU64 = AtomicU64::new(0);
    fn trace(event: TraceEvent<'_>) {
        if let TraceEvent::Profile(statement, _) = event
            && statement.sql().contains("WITH RECURSIVE subtree")
            && statement.sql().contains("'ot:'")
        {
            READS.fetch_add(1, Ordering::Relaxed);
        }
    }
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let parent = test_header("guard-parent");
    seed_session(&store, parent.session_id().as_str()).await;
    let other = seed_session(&store, "guard-writer").await;
    let child = test_child_header(&parent, "guard-child");
    let child_id = child.session_id().clone();
    store
        .append(AppendBatch {
            session_id: child_id.clone(),
            expected_seq: 0,
            header: Some(child),
            facts: vec![test_fact(1).into()],
        })
        .await
        .unwrap();
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    store
        .with_writer(|db| {
            db.trace_v2(TraceEventCodes::SQLITE_TRACE_PROFILE, Some(trace))
                .unwrap();
            Ok(())
        })
        .await
        .unwrap();
    let mut commit = settlement::commit(vec![settlement::append(&other, 0)]);
    commit.quiescent_descendants_of = Some(parent.session_id().clone().into());
    assert!(matches!(
        store.commit_agent(commit).await,
        Err(StoreError::SessionNotQuiescent { session }) if session == child_id.as_str()
    ));
    assert_eq!(READS.load(Ordering::Relaxed), 1);
    assert!(!store.inner.touch_validated_session(&child_id));
    assert!(store.inner.touch_validated_session(&other));
}

#[cfg(unix)]
async fn exercise_foreground_read_and_write(store: &SqliteStore, other: SessionId) {
    store.header(&other).await.unwrap();
    store
        .read_facts(
            &other,
            0,
            1,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    store
        .append(AppendBatch {
            session_id: other,
            expected_seq: 1,
            header: None,
            facts: vec![test_fact(2).into()],
        })
        .await
        .unwrap();
}

#[tokio::test]
#[cfg(unix)]
async fn cold_subtree_inspection_and_quiescence_use_the_validation_lane() {
    for operation in ["subtree", "inspection", "quiescence"] {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        let parent = test_header("tree-root");
        seed_session(&store, parent.session_id().as_str()).await;
        let other = seed_session(&store, "unrelated-warm").await;
        let child = test_child_header(&parent, "cold-child");
        store
            .append(AppendBatch {
                session_id: child.session_id().clone(),
                expected_seq: 0,
                header: Some(child),
                facts: vec![test_fact(1).into()],
            })
            .await
            .unwrap();
        drop(store);
        let store = SqliteStore::open(root.path()).unwrap();
        store.validate_session(parent.session_id()).await.unwrap();
        store.validate_session(&other).await.unwrap();
        let (entered, release) = pause_next_validation(&store);
        let worker = store.clone();
        let candidate = parent.session_id().clone();
        let task = tokio::spawn(async move {
            match operation {
                "subtree" => worker
                    .read_agent_subtree_snapshot(&candidate)
                    .await
                    .map(Some),
                "inspection" => worker
                    .inspect_session(&candidate)
                    .await
                    .map(|value| Some(value.tree)),
                _ => worker
                    .commit_agent(AtomicAgentCommit {
                        sessions: vec![AtomicSessionAppend {
                            session_id: candidate.clone(),
                            expected_fact_seq: 1,
                            expected_control_seq: 0,
                            header: None,
                            facts: vec![test_fact(2).into()],
                            controls: vec![],
                        }],
                        required_active_activations: vec![],
                        quiescent_descendants_of: Some(candidate.into()),
                    })
                    .await
                    .map(|_| None),
            }
        });
        entered.await.unwrap();
        let progress = tokio::time::timeout(
            Duration::from_secs(2),
            exercise_foreground_read_and_write(&store, other),
        )
        .await;
        release.send(()).unwrap();
        let result = task.await.unwrap();
        progress.unwrap_or_else(|_| {
            panic!("{operation} held foreground or writer during cold validation")
        });
        if operation == "quiescence" {
            assert!(matches!(
                result,
                Err(StoreError::SessionNotQuiescent { .. })
            ));
            assert_eq!(
                store
                    .read_facts(
                        parent.session_id(),
                        0,
                        1,
                        rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
                    )
                    .await
                    .unwrap()
                    .durable_seq,
                1
            );
        } else {
            let cold = result.unwrap().unwrap();
            assert_eq!(cold.session.session_id, *parent.session_id());
            assert_eq!(cold.descendants.len(), 1);
            assert_eq!(cold.descendants[0].status.session_id.as_str(), "cold-child");
            let warm = store
                .read_agent_subtree_snapshot(parent.session_id())
                .await
                .unwrap();
            assert_eq!(warm, cold);
        }
        assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 3);
    }
}

#[tokio::test]
#[cfg(unix)]
async fn quiescence_checks_children_created_by_the_same_commit_without_caching_rollback() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let parent = test_header("new-child-guard");
    seed_session(&store, parent.session_id().as_str()).await;
    let child = test_child_header(&parent, "uncommitted-child");
    let child_id = child.session_id().clone();
    let result = store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![
                AtomicSessionAppend {
                    session_id: parent.session_id().clone(),
                    expected_fact_seq: 1,
                    expected_control_seq: 0,
                    header: None,
                    facts: (vec![test_fact(2)]).into_iter().map(Into::into).collect(),
                    controls: vec![],
                },
                AtomicSessionAppend {
                    session_id: child_id.clone(),
                    expected_fact_seq: 0,
                    expected_control_seq: 0,
                    header: Some(child),
                    facts: (vec![test_fact(1)]).into_iter().map(Into::into).collect(),
                    controls: vec![],
                },
            ],
            required_active_activations: vec![],
            quiescent_descendants_of: Some((parent.session_id().clone()).into()),
        })
        .await;
    assert!(
        matches!(result, Err(StoreError::SessionNotQuiescent { session }) if session == child_id.as_str())
    );
    assert!(matches!(
        store.header(&child_id).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(!store.inner.touch_validated_session(&child_id));
    assert_eq!(
        store
            .read_facts(
                parent.session_id(),
                0,
                1,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
            )
            .await
            .unwrap()
            .durable_seq,
        1
    );
}

#[cfg(unix)]
async fn seed_history(
    store: &SqliteStore,
    name: &str,
    fact_count: u64,
    controls: u64,
) -> SessionId {
    let id = seed_session(store, name).await;
    let mut fact_seq = 1;
    while fact_seq < fact_count {
        let end = (fact_seq + 500).min(fact_count);
        let facts = (fact_seq + 1..=end)
            .map(|seq| {
                SessionFact::new(
                    seq,
                    seq,
                    SessionFactBody::ModelAttemptSettled {
                        purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
                        turn_id: TurnId::new("turn-1").unwrap(),
                        effect_id: rsi_agent_session_protocol::EffectId::new(format!(
                            "model-{seq}"
                        ))
                        .unwrap(),
                        attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                            [
                                rsi_ai_protocol::LanguageEvent::ContentStarted {
                                    index: 0,
                                    content: rsi_ai_protocol::ContentStart::Text,
                                },
                                rsi_ai_protocol::LanguageEvent::ContentDelta {
                                    index: 0,
                                    delta: rsi_ai_protocol::ContentDelta::Text("delta".into()),
                                },
                                rsi_ai_protocol::LanguageEvent::ContentFinished { index: 0 },
                                rsi_ai_protocol::LanguageEvent::Finished {
                                    reason: rsi_ai_protocol::FinishReason::Stop,
                                    replay: None,
                                },
                            ]
                            .into_iter()
                            .map(|event| (0, event)),
                            true,
                        )
                        .unwrap(),
                    },
                )
                .unwrap()
                .into()
            })
            .collect();
        store
            .append(AppendBatch {
                session_id: id.clone(),
                expected_seq: fact_seq,
                header: None,
                facts,
            })
            .await
            .unwrap();
        fact_seq = end;
    }
    for previous in (0..controls).step_by(500) {
        let mut append = settlement::append(&id, previous);
        append.expected_fact_seq = fact_count;
        append.controls = (previous..previous + 500)
            .step_by(2)
            .flat_map(|seq| settlement::append(&id, seq).controls)
            .collect();
        store
            .commit_agent(settlement::commit(vec![append]))
            .await
            .unwrap();
    }
    id
}

#[tokio::test]
#[cfg(unix)]
async fn mixed_archive_scans_preserve_hot_validation_proofs_and_allow_writes() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let mut hot = Vec::new();
    let mut archive = Vec::new();
    for index in 0..32 {
        hot.push(seed_session(&store, &format!("hot-{index}")).await);
    }
    for index in 0..512 {
        archive.push(seed_session(&store, &format!("archive-{index}")).await);
    }
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    for id in &hot {
        store.prepare_session(id).await.unwrap();
    }
    let mut fact_seq = 1;
    for cycle in 0..3 {
        let mut hot_misses = 0;
        for chunk in archive.chunks(16) {
            for id in chunk {
                store.prepare_session(id).await.unwrap();
            }
            let before = store.inner.validation_runs.load(Ordering::Relaxed);
            for id in &hot {
                store.prepare_session(id).await.unwrap();
            }
            hot_misses += store.inner.validation_runs.load(Ordering::Relaxed) - before;
            store
                .append(AppendBatch {
                    session_id: hot[0].clone(),
                    expected_seq: fact_seq,
                    header: None,
                    facts: vec![test_fact(fact_seq + 1).into()],
                })
                .await
                .unwrap();
            fact_seq += 1;
        }
        assert_eq!(hot_misses, 0, "cycle {cycle}");
        assert_eq!(
            store.inner.validated_sessions.lock().unwrap().proofs.len(),
            hot.len() + archive.len()
        );
    }
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn nested_preparation_refuses_saturated_pins_without_waiting_for_held_leases() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let mut ids = Vec::new();
    for index in 0..4 {
        ids.push(seed_session(&store, &format!("nested-pin-{index}")).await);
    }
    let mut occupied = Vec::new();
    for index in 0..SESSION_PIN_CAPACITY - 2 {
        let id = seed_session(&store, &format!("other-pin-{index}")).await;
        occupied.push(store.prepare_session(&id).await.unwrap());
    }
    let first = store.prepare_session(&ids[0]).await.unwrap();
    let second = store.prepare_session(&ids[1]).await.unwrap();
    let (next_first, next_second) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(
            store.prepare_session(&ids[2]),
            store.prepare_session(&ids[3])
        )
    })
    .await
    .expect("nested readers must not wait for their held proof leases");
    assert!(matches!(next_first, Err(StoreError::ValidationBusy)));
    assert!(matches!(next_second, Err(StoreError::ValidationBusy)));
    let shared = store.prepare_session(&ids[0]).await.unwrap();
    drop((first, second, shared, occupied));
    let retry = store.prepare_session(&ids[2]).await.unwrap();
    drop(retry);
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn prepared_proofs_survive_churn_and_share_saturated_pin_capacity() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let mut ids = Vec::new();
    for index in 0..257 {
        ids.push(seed_session(&store, &format!("pinned-{index}")).await);
    }
    let mut leases = Vec::new();
    for id in &ids[..256] {
        leases.push(store.prepare_session(id).await.unwrap());
    }
    assert_eq!(store.active_pin_count(), SESSION_PIN_CAPACITY);
    let duplicate = store.prepare_session(&ids[0]).await.unwrap();
    assert_eq!(store.active_pin_count(), SESSION_PIN_CAPACITY);
    drop(duplicate);
    let before = store.inner.validation_runs.load(Ordering::Relaxed);
    for index in 0..VALIDATED_SESSION_CACHE_CAPACITY {
        seed_session(&store, &format!("churn-{index}")).await;
    }
    store.validate_session(&ids[0]).await.unwrap();
    store
        .read_facts(
            &ids[0],
            0,
            1,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), before);
    store.validate_session(&ids[256]).await.unwrap();
    assert_eq!(
        store.inner.validation_runs.load(Ordering::Relaxed),
        before + 1
    );
    let (first, second) = {
        let (first, second) = tokio::join!(
            store.prepare_session(&ids[256]),
            store.prepare_session(&ids[256])
        );
        assert!(matches!(first, Err(StoreError::ValidationBusy)));
        assert!(matches!(second, Err(StoreError::ValidationBusy)));
        // Trusted writes can advance this Session between a refusal and retry.
        store
            .append(AppendBatch {
                session_id: ids[256].clone(),
                expected_seq: 1,
                header: None,
                facts: vec![test_fact(2).into()],
            })
            .await
            .unwrap();
        drop(leases.pop());
        let (first, second) = tokio::join!(
            store.prepare_session(&ids[256]),
            store.prepare_session(&ids[256])
        );
        (first.unwrap(), second.unwrap())
    };
    assert_eq!(store.active_pin_count(), SESSION_PIN_CAPACITY);
    let page = store
        .read_fact_suffix(&ids[256], 1, MAXIMUM_SESSION_FACT_BYTES)
        .await
        .unwrap();
    assert_eq!(page.through_seq, 2);
    assert_eq!(page.facts[0].seq(), 2);
    drop(first);
    assert_eq!(store.active_pin_count(), SESSION_PIN_CAPACITY);
    drop(second);
    assert_eq!(store.active_pin_count(), SESSION_PIN_CAPACITY - 1);
    drop(leases);
    // The idle handle cannot stand in for the evicted proof.
    assert!(!store.inner.touch_validated_session(&ids[0]));
    drop(store.prepare_session(&ids[0]).await.unwrap());
    assert_eq!(
        store.inner.validation_runs.load(Ordering::Relaxed),
        before + 2
    );
    // The registry was full. A new identity reclaims its idle entries.
    let lease = store.prepare_session(&ids[255]).await.unwrap();
    assert_eq!(store.inner.validated_sessions.lock().unwrap().pins.len(), 1);
    drop(store);
    let reopened = SqliteStore::open(root.path()).unwrap();
    drop(lease);
    drop(reopened);
}

#[tokio::test]
#[cfg(unix)]
async fn watermarks_are_one_cold_metadata_read_without_payload_replay() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_history(&store, "scalar", 10, 500).await;
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    let value = store.read_watermarks(&id).await.unwrap();
    assert_eq!(
        (value.durable_fact_seq, value.durable_control_seq),
        (10, 500)
    );
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 0);
    assert_eq!(store.inner.control_decodes.load(Ordering::Relaxed), 0);
    assert_eq!(store.inner.fact_materializations.load(Ordering::Relaxed), 0);
    assert!(matches!(
        store
            .read_watermarks(&SessionId::new("absent").unwrap())
            .await,
        Err(StoreError::NotFound(_))
    ));
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn prepared_proof_reuse_examines_one_pin_regardless_of_unrelated_leases() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let mut leases = Vec::new();
    for index in 0..SESSION_PIN_CAPACITY {
        let id = seed_session(&store, &format!("pin-work-{index}")).await;
        leases.push(store.prepare_session(&id).await.unwrap());
    }
    let id = SessionId::new("pin-work-0").unwrap();
    store
        .inner
        .validated_sessions
        .lock()
        .unwrap()
        .pin_entries_examined = 0;
    store.validate_session(&id).await.unwrap();
    {
        let mut cache = store.inner.validated_sessions.lock().unwrap();
        assert_eq!(
            cache.pin_entries_examined, 0,
            "resident proof needs no pin lookup"
        );
        assert!(cache.proofs.remove(&id).is_some());
    }
    for _ in 0..16 {
        store.validate_session(&id).await.unwrap();
        assert_eq!(
            store
                .read_facts(
                    &id,
                    0,
                    1,
                    rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
                )
                .await
                .unwrap()
                .facts
                .len(),
            1
        );
    }
    assert_eq!(
        store
            .inner
            .validated_sessions
            .lock()
            .unwrap()
            .pin_entries_examined,
        16
    );
}

#[tokio::test]
#[cfg(unix)]
async fn prepared_proof_survives_its_own_validated_tail_advances() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "advancing-proof").await;
    let lease = store.prepare_session(&id).await.unwrap();
    let before = store.inner.validation_runs.load(Ordering::Relaxed);
    for seq in 2..=5 {
        store
            .append(AppendBatch {
                session_id: id.clone(),
                expected_seq: seq - 1,
                header: None,
                facts: vec![test_fact(seq).into()],
            })
            .await
            .unwrap();
        let page = store
            .read_fact_suffix(&id, 1, MAXIMUM_SESSION_FACT_BYTES)
            .await
            .unwrap();
        assert_eq!(page.through_seq, seq);
        assert_eq!(page.facts[0].seq(), seq);
        assert_eq!(
            store.read_watermarks(&id).await.unwrap().durable_fact_seq,
            seq
        );
    }
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), before);
    drop(lease);
}

#[tokio::test]
#[cfg(unix)]
async fn cold_control_replay_rejects_an_out_of_range_fact_anchor_before_read_or_commit() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "changed-control-anchor").await;
    store
        .commit_agent(settlement::commit(vec![settlement::append(&id, 0)]))
        .await
        .unwrap();
    drop(store);
    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let (facts, mut controls) = log_tamper::load_raw_records(root.path(), &db, &id);
    controls[1].fact_seq = 999;
    log_tamper::rewrite_raw_records(root.path(), &db, &id, true, facts, controls);
    drop(db);
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(matches!(
        store.prepare_session(&id).await,
        Err(StoreError::Corrupt(message)) if message.contains("control Fact anchors")
    ));
    assert!(!store.inner.touch_validated_session(&id));
    assert!(matches!(
        store
            .commit_agent(settlement::commit(vec![settlement::append(&id, 2)]))
            .await,
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(
        store
            .read_watermarks(&id)
            .await
            .unwrap()
            .durable_control_seq,
        2
    );
    drop(store);
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
#[cfg(unix)]
async fn scalar_watermarks_never_authorize_a_corrupt_session_commit() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "unvalidated-cursors").await;
    drop(store);
    {
        let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        db.execute(
            "UPDATE sessions SET header_json='{}' WHERE session_id=?1",
            [id.as_str()],
        )
        .unwrap();
    }
    let store = SqliteStore::open(root.path()).unwrap();
    assert_eq!(
        store.read_watermarks(&id).await.unwrap().durable_fact_seq,
        1
    );
    let mut append = settlement::append(&id, 0);
    append.expected_fact_seq = 1;
    assert!(matches!(
        store.commit_agent(settlement::commit(vec![append])).await,
        Err(StoreError::Corrupt(_))
    ));
    let watermark = store.read_watermarks(&id).await.unwrap();
    assert_eq!(
        (watermark.durable_fact_seq, watermark.durable_control_seq),
        (1, 0)
    );
}

#[cfg(feature = "test-support")]
#[tokio::test]
#[ignore = "opt-in warm reader contention measurement; no timing pass threshold"]
#[cfg(unix)]
async fn measure_warm_fact_pages_and_small_metadata() {
    warm_reader_case(64, 48 * 1024, 30, true).await;
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn concurrent_first_publications_share_a_collectible_generation() {
    use rsi_agent_store_protocol::StoreMaintenance as _;

    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let bytes: Arc<[u8]> = Arc::from(b"concurrent CAS publication".as_slice());
    let (a, b) = tokio::join!(store.put_cas(bytes.clone()), store.put_cas(bytes));
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a, b);
    let targets = store.preview_cas_gc(2).await.unwrap();
    assert_eq!(targets.len(), 1);
    let target = &targets[0];
    assert_eq!(&target.object, a.reference());
    assert_eq!(target.generation, 1);
    drop(a);
    assert!(matches!(
        store.collect_cas("shared", target.clone()).await,
        Err(StoreError::ReadCapacity)
    ));
    drop(b);
    assert!(
        store
            .collect_cas("shared", target.clone())
            .await
            .unwrap()
            .complete
    );
}

#[cfg(feature = "test-support")]
#[tokio::test]
#[cfg(unix)]
async fn store_measurements_include_successful_and_failed_cas_workers() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let bytes: Arc<[u8]> = Arc::from(b"measured CAS body".as_slice());
    store.begin_store_measurements();
    let object = store.put_cas(bytes.clone()).await.unwrap();
    let samples = store.take_store_measurements();
    assert!(
        !samples.writer.is_empty(),
        "publication metadata worker must be observable"
    );
    let captured = serde_json::to_value(samples).unwrap();
    assert!(
        !captured["cas"].as_array().unwrap().is_empty(),
        "new publication must be observable"
    );
    store.begin_store_measurements();
    assert_eq!(store.put_cas(bytes.clone()).await.unwrap(), object);
    let samples = store.take_store_measurements();
    assert!(!samples.cas.is_empty(), "reuse must recheck the file");
    assert_eq!(
        samples.reader.len(),
        1,
        "reuse must check the durable deletion fence"
    );
    assert!(
        samples.writer.is_empty(),
        "an owned publication needs no writer"
    );
    store.begin_store_measurements();
    store
        .read_cas(&object, rsi_api_protocol::ByteBudget::default().into())
        .await
        .unwrap();
    let samples = store.take_store_measurements();
    assert!(!samples.cas.is_empty(), "payload read must be observable");
    assert!(
        !samples.reader.is_empty(),
        "payload metadata worker must be observable"
    );
    store.begin_store_measurements();
    store.fail_next_cas_publication(
        cas::PublicationStep::NamespaceSync,
        cas::PublicationPhase::Before,
    );
    assert!(matches!(store.put_cas(bytes).await, Err(StoreError::Io(_))));
    let samples = store.take_store_measurements();
    let captured = serde_json::to_value(&samples).unwrap();
    assert!(
        !captured["cas"].as_array().unwrap().is_empty(),
        "failed worker must be observable"
    );
    assert!(samples.validation.is_empty());
    let stopped = store.take_store_measurements();
    assert!(
        [
            stopped.reader,
            stopped.writer,
            stopped.validation,
            stopped.cas
        ]
        .iter()
        .all(Vec::is_empty)
    );
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn warm_reader_measurements_cover_workers_without_revalidation() {
    warm_reader_case(4, 1024, 2, false).await;
}

#[cfg(feature = "test-support")]
#[expect(
    clippy::too_many_lines,
    reason = "Keep warm fixture setup and operation measurement assertions together"
)]
async fn warm_reader_case(fact_count: usize, text_bytes: usize, iterations: usize, report: bool) {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "warm-mixed-reader").await;
    let facts = (2..=u64::try_from(fact_count).unwrap() + 1)
        .map(|seq| {
            SessionFact::new(
                seq,
                seq,
                SessionFactBody::ModelAttemptSettled {
                    purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
                    turn_id: TurnId::new("turn-1").unwrap(),
                    effect_id: rsi_agent_session_protocol::EffectId::new(format!("model-{seq}"))
                        .unwrap(),
                    attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                        [
                            rsi_ai_protocol::LanguageEvent::ContentStarted {
                                index: 0,
                                content: rsi_ai_protocol::ContentStart::Text,
                            },
                            rsi_ai_protocol::LanguageEvent::ContentDelta {
                                index: 0,
                                delta: rsi_ai_protocol::ContentDelta::Text("x".repeat(text_bytes)),
                            },
                            rsi_ai_protocol::LanguageEvent::ContentFinished { index: 0 },
                            rsi_ai_protocol::LanguageEvent::Finished {
                                reason: rsi_ai_protocol::FinishReason::Stop,
                                replay: None,
                            },
                        ]
                        .into_iter()
                        .map(|event| (0, event)),
                        true,
                    )
                    .unwrap(),
                },
            )
            .unwrap()
            .into()
        })
        .collect();
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 1,
            header: None,
            facts,
        })
        .await
        .unwrap();
    store.prepare_session(&id).await.unwrap();
    let warm = store
        .read_facts(
            &id,
            1,
            fact_count,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(warm.facts.len(), fact_count);
    let page_bytes: usize = warm.facts.iter().map(SessionFact::encoded_len).sum();
    drop(warm);
    let before = store.validation_counts().0;
    for mixed in [false, true] {
        store.begin_reader_measurements();
        for _ in 0..iterations {
            if mixed {
                let (page, summary) = tokio::join!(
                    store.read_facts(
                        &id,
                        1,
                        fact_count,
                        rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES
                    ),
                    store.session_summary(&id)
                );
                assert_eq!(page.unwrap().facts.len(), fact_count);
                assert_eq!(summary.unwrap().header.session_id(), &id);
            } else {
                store.session_summary(&id).await.unwrap();
            }
        }
        let samples = store.take_reader_measurements();
        assert_eq!(samples.len(), iterations * if mixed { 2 } else { 1 });
        assert_eq!(
            samples
                .iter()
                .filter(|sample| sample.operation == StoreOperation::Header)
                .count(),
            iterations
        );
        assert_eq!(
            samples
                .iter()
                .filter(|sample| sample.operation == StoreOperation::FactPage)
                .count(),
            if mixed { iterations } else { 0 }
        );
        assert!(
            samples
                .iter()
                .all(|sample| sample.json_decode_ns <= sample.worker_ns)
        );
        if report {
            eprintln!(
                "warm_reader {}",
                serde_json::json!({"mixed":mixed,"fact_page_bytes":page_bytes,"samples":samples})
            );
        }
    }
    assert_eq!(
        store.validation_counts().0,
        before,
        "warm measurement must never revalidate the session"
    );
}

#[tokio::test]
#[cfg(unix)]
async fn warm_subtree_reads_no_full_headers_and_cold_owner_corruption_is_rejected() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let parent = test_header("owner-projection-root");
    let child = test_child_header(&parent, "owner-projection-child");
    for header in [parent.clone(), child.clone()] {
        store
            .append(AppendBatch {
                session_id: header.session_id().clone(),
                expected_seq: 0,
                header: Some(header),
                facts: vec![test_fact(1).into()],
            })
            .await
            .unwrap();
    }
    let id = parent.session_id().clone();
    store.read_agent_subtree_snapshot(&id).await.unwrap();
    let owner = store.inner.clone();
    let reads = store
        .with_validation(move |connection| {
            validation::HEADER_READS.set(0);
            let tree = owner.read_validated_agent_subtree(connection, &id)?;
            assert_eq!(
                tree.descendants[0].execution_owner,
                child.execution_owner().unwrap().clone()
            );
            Ok(validation::HEADER_READS.get())
        })
        .await
        .unwrap();
    assert_eq!(
        reads, 0,
        "warm subtree must decode only bounded owner projections"
    );
    drop(store);
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    connection
        .execute(
            "UPDATE store_records
             SET payload = json_set(payload, '$.o', json_set(json_extract(payload, '$.o'), '$.turn_id', 'forged'))
             WHERE substr(record_key, 1, 3) = 'an:'",
            [],
        )
        .unwrap();
    drop(connection);
    let store = SqliteStore::open(root.path()).unwrap();
    assert!(matches!(
        store.read_agent_subtree_snapshot(parent.session_id()).await,
        Err(StoreError::Corrupt(_))
    ));
    drop(store);
    assert!(matches!(
        SqliteStore::verify(root.path()),
        Err(StoreError::Corrupt(_))
    ));
}

#[tokio::test]
#[expect(
    clippy::await_holding_lock,
    reason = "the test deliberately blocks the native reader to prove retained worker admission"
)]
#[cfg(unix)]
async fn cancelled_checkpoint_read_keeps_deferred_admission_in_actual_worker() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "checkpoint-worker-credit").await;
    store
        .write_context_checkpoint(WriteContextCheckpoint {
            session_id: id.clone(),
            expected_durable_seq: 1,
            checkpoint: StoredContextCheckpoint {
                header_fingerprint: test_header("checkpoint-worker-credit")
                    .fingerprint()
                    .to_owned(),
                through_seq: 1,

                bytes: rsi_api_protocol::ByteBudget::default()
                    .copy(b"worker-checkpoint")
                    .unwrap(),
            },
        })
        .await
        .unwrap();
    let primary = store.test_catalog().readers[0].lock().unwrap();
    let secondary = store.test_catalog().readers[1].lock().unwrap();
    let guard = Arc::new(());
    let weak = Arc::downgrade(&guard);
    let pool = rsi_api_protocol::ByteBudget::default();
    let allocated = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let measured = allocated.clone();
    let reading = pool.clone();
    let reservation = rsi_api_protocol::ByteAdmission::new(move |bytes| {
        measured.fetch_add(bytes, Ordering::Relaxed);
        Ok(reading.reserve(bytes)?.with_retention(guard))
    });
    let worker = store.clone();
    let task = tokio::spawn(async move { worker.read_context_checkpoint(&id, reservation).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while store.inner.reader_admission.available_permits() != 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(weak.upgrade().is_some());
    assert_eq!(pool.used(), 0);
    drop((primary, secondary));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while weak.strong_count() != 0 {
            tokio::task::yield_now().await;
        }
        while store.inner.reader_admission.available_permits() != 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(pool.used(), 0);
    assert_eq!(
        allocated.load(Ordering::Relaxed),
        b"worker-checkpoint".len()
    );
}

#[tokio::test]
#[ignore = "report-only cancellation during increasing actual cold control histories"]
#[expect(
    clippy::too_many_lines,
    reason = "one measured matrix retains fixed input shapes and actual cold worker outcomes"
)]
#[cfg(unix)]
async fn report_cold_history_cancellation_and_small_session_progress() {
    for count in [512u64, 4096, 16384] {
        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        let id = seed_session(&store, "long-cancel-history").await;
        let small = seed_session(&store, "small-after-cancel").await;
        for start in (1..=count).step_by(512) {
            let mut controls = vec![];
            for seq in (start..start + 512).step_by(2) {
                let message_id = MessageId::new(format!("cancel-message-{seq}")).unwrap();
                controls.push(
                    AgentControlRecord::new(
                        seq,
                        seq,
                        AgentControlRecordBody::MessageAccepted {
                            message: AgentMessage {
                                message_id: message_id.clone(),
                                source: AgentMessageSource::Human { attribution: None },
                                content: vec![
                                    rsi_agent_session_protocol::AgentMessageContent::Text {
                                        text: "bounded".into(),
                                    },
                                ],
                                options: rsi_agent_session_protocol::MessageOptions::default(),
                            },
                            delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
                            bound_turn_id: None,
                            root_session_id: id.clone(),
                            target: MessageTarget::NextTurn,
                            wake_required: true,
                        },
                    )
                    .unwrap(),
                );
                controls.push(
                    AgentControlRecord::new(
                        seq + 1,
                        seq + 1,
                        AgentControlRecordBody::MessageDiscarded {
                            message_id,
                            reason: MessageDiscardReason::Cancelled,
                        },
                    )
                    .unwrap(),
                );
            }
            store
                .commit_agent(AtomicAgentCommit {
                    sessions: vec![AtomicSessionAppend {
                        session_id: id.clone(),
                        expected_fact_seq: 1,
                        expected_control_seq: start - 1,
                        header: None,
                        facts: vec![],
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
        let worker = store.clone();
        let selected = id.clone();
        let cold = tokio::spawn(async move { worker.validate_session(&selected).await });
        tokio::time::timeout(Duration::from_secs(2), async {
            while store.inner.control_decodes.load(Ordering::Relaxed) < 16 {
                assert!(
                    !cold.is_finished(),
                    "history completed before cancellation sampling"
                );
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let before = store.inner.control_decodes.load(Ordering::Relaxed);
        let started = std::time::Instant::now();
        cold.abort();
        assert!(cold.await.unwrap_err().is_cancelled());
        drain_cold_validation(&store).await;
        let cancelled_ns = started.elapsed().as_nanos();
        let decoded = store.inner.control_decodes.load(Ordering::Relaxed);
        assert!(
            decoded < count,
            "cancelled worker completed its entire long history"
        );
        assert!(
            decoded.saturating_sub(before) <= 128,
            "cancellation failed to stop between bounded controls"
        );
        assert!(!store.inner.touch_validated_session(&id));
        assert_eq!(store.inner.validation_admission.available_permits(), 1);
        let started = std::time::Instant::now();
        tokio::time::timeout(Duration::from_secs(2), store.validate_session(&small))
            .await
            .unwrap()
            .unwrap();
        println!(
            "history_controls={count} controls_before_cancel={before} controls_after_cancel={decoded} cancellation_ns={cancelled_ns} small_cold_ns={} vm_steps={}",
            started.elapsed().as_nanos(),
            store.inner.validation_vm_steps.load(Ordering::Relaxed)
        );
    }
}

#[tokio::test]
#[cfg(unix)]
async fn queued_proof_reuses_subtree_validation_published_before_lane_admission() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "queued-subtree-proof").await;
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    let (entered, release) = pause_next_validation(&store);
    let worker = store.clone();
    let candidate = id.clone();
    let subtree = tokio::spawn(async move { worker.read_agent_subtree_snapshot(&candidate).await });
    entered.await.unwrap();
    let worker = store.clone();
    let candidate = id.clone();
    let proof = tokio::spawn(async move { worker.validate_session(&candidate).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !store
            .inner
            .cold_validation
            .flights
            .lock()
            .unwrap()
            .contains_key(&id)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    release.send(()).unwrap();
    subtree.await.unwrap().unwrap();
    proof.await.unwrap().unwrap();
    assert_eq!(store.inner.validation_runs.load(Ordering::Relaxed), 1);
}

#[cfg(any(unix, windows))]
async fn write_test_checkpoint(store: &SqliteStore, id: &SessionId, bytes: impl Into<Vec<u8>>) {
    let bytes = bytes.into();
    store
        .write_context_checkpoint(WriteContextCheckpoint {
            session_id: id.clone(),
            expected_durable_seq: 1,
            checkpoint: StoredContextCheckpoint {
                header_fingerprint: test_header(id.as_str()).fingerprint().to_owned(),
                through_seq: 1,

                bytes: rsi_api_protocol::ByteBudget::default()
                    .reserve(bytes.len())
                    .unwrap()
                    .retain_vec(bytes)
                    .unwrap(),
            },
        })
        .await
        .unwrap();
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn live_index_reads_and_checkpoint_writes_use_the_session_row_for_retirement() {
    use rsi_agent_session_protocol::{ModelEventPurpose, QueueSlotId};
    static PROBES: AtomicI64 = AtomicI64::new(0);
    fn record(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(statement, _) = event
            && statement
                .sql()
                .starts_with("SELECT EXISTS(SELECT 1 FROM store_records WHERE record_key = 'st:'")
        {
            PROBES.fetch_add(1, Ordering::Relaxed);
        }
    }
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "indexed-live-reads").await;
    store.validate_session(&id).await.unwrap();
    trace_readers(&store, TraceEventCodes::SQLITE_TRACE_STMT, Some(record));
    assert_eq!(
        store
            .previous_model_intent(&id, 1, ModelEventPurpose::Conversation)
            .await
            .unwrap(),
        None
    );
    assert!(
        store
            .read_queue_slot(&id, &QueueSlotId::new("slot").unwrap())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(store.queue_mutation_count(&id).await.unwrap(), 0);
    trace_readers(&store, TraceEventCodes::empty(), None);
    store
        .test_catalog()
        .writer
        .lock()
        .unwrap()
        .connection
        .as_mut()
        .unwrap()
        .trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(record))
        .unwrap();
    write_test_checkpoint(&store, &id, b"snapshot").await;
    assert_eq!(PROBES.load(Ordering::Relaxed), 0);
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn checkpoint_length_and_body_share_a_snapshot_across_admission() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "checkpoint-read-snapshot").await;
    let original = vec![b'x'; 65_536];
    write_test_checkpoint(&store, &id, original.as_slice()).await;
    let database = root.path().join("sessions.sqlite3");
    let connection = Connection::open(&database).unwrap();
    let (stored, decoded): (u32, u32) = connection
        .query_row(
            "SELECT json_extract(meta_json, '$.ck.enc'), json_extract(meta_json, '$.ck.raw') FROM sessions WHERE session_id=?1",
            [id.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert!(stored < decoded);
    let decoded = decoded as usize;
    assert_eq!(decoded, original.len());
    let too_small = rsi_api_protocol::ByteBudget::new(stored as usize).unwrap();
    assert!(matches!(
        store.read_context_checkpoint(&id, too_small.into()).await,
        Err(StoreError::ReadCapacity)
    ));
    let selected = id.clone();
    let writer_root = root.path().to_path_buf();
    let pool = rsi_api_protocol::ByteBudget::new(decoded).unwrap();
    let reading = pool.clone();
    let admission = rsi_api_protocol::ByteAdmission::new(move |length| {
        assert_eq!(length, decoded);
        let (encoded_len, uncompressed_len) =
            session_log::write_checkpoint_file(&writer_root, &selected, 2, b"replacement").unwrap();
        let writer = Connection::open(database).unwrap();
        let sql = if uncompressed_len.is_some() {
            "UPDATE sessions SET meta_json = json_set(meta_json, '$.ck.gen', 2, '$.ck.enc', ?1, '$.ck.raw', ?2) WHERE session_id=?3"
        } else {
            "UPDATE sessions SET meta_json = json_remove(json_set(meta_json, '$.ck.gen', 2, '$.ck.enc', ?1), '$.ck.raw') WHERE session_id=?3"
        };
        writer
            .execute(
                sql,
                params![
                    i64::from(encoded_len),
                    uncompressed_len.map(i64::from),
                    selected.as_str()
                ],
            )
            .unwrap();
        reading.reserve(length)
    });
    let checkpoint = store
        .read_context_checkpoint(&id, admission)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(checkpoint.bytes.as_bytes(), original);
    assert_eq!(pool.used(), decoded);
    drop(checkpoint);
    assert_eq!(pool.used(), 0);
    assert_eq!(
        store
            .read_context_checkpoint(&id, rsi_api_protocol::ByteBudget::default().into())
            .await
            .unwrap()
            .unwrap()
            .bytes
            .as_bytes(),
        b"replacement"
    );
    connection
        .execute_batch("PRAGMA ignore_check_constraints = ON")
        .unwrap();
    connection
        .execute(
            "UPDATE sessions SET meta_json = json_set(meta_json, '$.ck.enc', 0) WHERE session_id=?1",
            [id.as_str()],
        )
        .unwrap();
    let refuse = rsi_api_protocol::ByteAdmission::new(|_| {
        panic!("empty checkpoint reached allocation admission")
    });
    assert!(
        matches!(store.read_context_checkpoint(&id, refuse).await, Err(StoreError::Corrupt(reason)) if reason.contains("empty"))
    );
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn compressed_checkpoint_reopens_at_the_context_limit() {
    let root = private_tempdir();
    let id = {
        let store = SqliteStore::open(root.path()).unwrap();
        let id = seed_session(&store, "checkpoint-maximum").await;
        write_test_checkpoint(&store, &id, vec![42; MAXIMUM_CONTEXT_CHECKPOINT_BYTES]).await;
        id
    };
    let store = SqliteStore::open(root.path()).unwrap();
    let saved = store
        .read_context_checkpoint(&id, rsi_api_protocol::ByteBudget::default().into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.bytes.as_ref().len(), MAXIMUM_CONTEXT_CHECKPOINT_BYTES);
    assert!(saved.bytes.as_ref().iter().all(|&byte| byte == 42));
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn checkpoint_codec_rejects_damaged_frames_and_clears_encoding_on_raw_replacement() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let id = seed_session(&store, "checkpoint-format").await;
    write_test_checkpoint(&store, &id, &[42; 1024]).await;
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    connection
        .execute_batch("PRAGMA ignore_check_constraints = ON")
        .unwrap();
    for length in [1023, 1025] {
        connection
            .execute(
                "UPDATE sessions SET meta_json = json_set(meta_json, '$.ck.raw', ?1) WHERE session_id=?2",
                params![length, id.as_str()],
            )
            .unwrap();
        assert!(matches!(
            store
                .read_context_checkpoint(&id, rsi_api_protocol::ByteBudget::default().into())
                .await,
            Err(StoreError::Corrupt(_))
        ));
    }
    for length in [
        -1,
        1,
        i64::try_from(MAXIMUM_CONTEXT_CHECKPOINT_BYTES).unwrap() + 1,
    ] {
        connection
            .execute(
                "UPDATE sessions SET meta_json = json_set(meta_json, '$.ck.raw', ?1) WHERE session_id=?2",
                params![length, id.as_str()],
            )
            .unwrap();
        let refuse = rsi_api_protocol::ByteAdmission::new(|_| {
            panic!("invalid length reached allocation admission")
        });
        assert!(matches!(
            store.read_context_checkpoint(&id, refuse).await,
            Err(StoreError::Corrupt(_))
        ));
    }
    let ckpt_gen: i64 = connection
        .query_row(
            "SELECT json_extract(meta_json, '$.ck.gen') FROM sessions WHERE session_id=?1",
            [id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    let ckpt_path =
        session_log::session_checkpoint_path(root.path(), &id, u64::try_from(ckpt_gen).unwrap());
    std::fs::write(&ckpt_path, [0x12, 0x34]).unwrap();
    connection
        .execute(
            "UPDATE sessions SET meta_json = json_set(meta_json, '$.ck.enc', 2, '$.ck.raw', 1024) WHERE session_id=?1",
            [id.as_str()],
        )
        .unwrap();
    assert!(matches!(
        store
            .read_context_checkpoint(&id, rsi_api_protocol::ByteBudget::default().into())
            .await,
        Err(StoreError::Corrupt(_))
    ));
    write_test_checkpoint(&store, &id, b"raw").await;
    let (next_gen, encoded_len, length): (i64, i64, Option<i64>) = connection
        .query_row(
            "SELECT json_extract(meta_json, '$.ck.gen'), json_extract(meta_json, '$.ck.enc'), json_extract(meta_json, '$.ck.raw') FROM sessions WHERE session_id=?1",
            [id.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    let raw_bytes = std::fs::read(session_log::session_checkpoint_path(
        root.path(),
        &id,
        u64::try_from(next_gen).unwrap(),
    ))
    .unwrap();
    assert_eq!(encoded_len, 3);
    assert_eq!(raw_bytes, b"raw");
    assert_eq!(length, None);
    assert_eq!(
        store
            .read_context_checkpoint(&id, rsi_api_protocol::ByteBudget::default().into())
            .await
            .unwrap()
            .unwrap()
            .bytes
            .as_bytes(),
        b"raw"
    );
}

#[test]
#[cfg(unix)]
fn cas_process_crash_refuses_unrestricted_child_selector() {
    let root = private_tempdir();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["tests::cas_crash_child", "--nocapture", "--ignored"])
        .env("RSI_CAS_CRASH_TEST_ROOT", root.path())
        .env("RSI_CAS_CRASH_TEST_POINT", "file")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_ne!(
        output.status.code(),
        Some(cas::CRASH_CHILD_EXIT_CODE),
        "unrestricted child exited abruptly"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("requires --exact tests::cas_crash_child")
    );
    assert!(!root.path().join("sessions.sqlite3").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn cas_reuse_flushes_an_existing_read_only_file_on_unix() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let bytes: Arc<[u8]> = Arc::from(b"read-only existing CAS body".as_slice());
    let object = store.put_cas(bytes.clone()).await.unwrap();
    fs::set_permissions(
        root.path().join("cas").join(&object.sha256),
        fs::Permissions::from_mode(0o444),
    )
    .unwrap();
    assert_eq!(store.put_cas(bytes.clone()).await.unwrap(), object);
    assert_eq!(
        store
            .read_cas(&object, rsi_api_protocol::ByteBudget::default().into())
            .await
            .unwrap()
            .as_ref(),
        bytes.as_ref()
    );
}

#[test]
#[cfg(unix)]
#[ignore = "child-only entrypoint driven by CAS subprocess tests"]
fn cas_crash_child() {
    let Some(root) = std::env::var_os("RSI_CAS_CRASH_TEST_ROOT") else {
        return;
    };
    cas::require_crash_child();
    let point = std::env::var("RSI_CAS_CRASH_TEST_POINT").unwrap();
    let store = SqliteStore::open(root).unwrap();
    let step = match point.as_str() {
        "file" => Some(cas::PublicationStep::FileSync),
        "link" => Some(cas::PublicationStep::Link),
        "namespace" => Some(cas::PublicationStep::NamespaceSync),
        "metadata" => None,
        _ => panic!("unknown crash test point"),
    };
    if let Some(step) = step {
        store.inner.cas_publication.crash_after(step);
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            store
                .put_cas(Arc::from(b"crash boundary body".as_slice()))
                .await
                .unwrap();
        });
    assert!(step.is_none(), "armed CAS crash boundary did not exit");
    cas::crash_child_exit("metadata");
}

#[tokio::test]
#[cfg(unix)]
async fn cas_process_crash_reopens_without_admitting_unconfirmed_metadata() {
    let bytes: Arc<[u8]> = Arc::from(b"crash boundary body".as_slice());
    let digest = hex::encode(Sha256::digest(&bytes));
    for point in ["file", "link", "namespace", "metadata"] {
        let root = private_tempdir();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "tests::cas_crash_child",
                "--exact",
                "--nocapture",
                "--ignored",
            ])
            .env("RSI_CAS_CRASH_TEST_ROOT", root.path())
            .env("RSI_CAS_CRASH_TEST_POINT", point)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(cas::CRASH_CHILD_EXIT_CODE),
            "{point}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stderr).contains("intentional CAS crash child at"));
        let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        let count: i64 = connection
            .query_row("SELECT COUNT(*) FROM cas_objects", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, i64::from(point == "metadata"));
        drop(connection);
        assert_eq!(
            root.path().join("cas").join(&digest).exists(),
            point != "file"
        );
        let store = SqliteStore::open(root.path()).unwrap();
        let reference = store.put_cas(bytes.clone()).await.unwrap();
        assert_eq!(
            store
                .read_cas(&reference, rsi_api_protocol::ByteBudget::default().into())
                .await
                .unwrap()
                .as_ref(),
            bytes.as_ref()
        );
        assert!(
            fs::read_dir(root.path().join("cas/staging"))
                .unwrap()
                .next()
                .is_none()
        );
    }
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn atomic_append_only_probes_retirement_once_it_has_started() {
    use rusqlite::trace::{TraceEvent, TraceEventCodes};
    thread_local! {
        static READS: std::cell::Cell<[usize; 3]> = const { std::cell::Cell::new([0; 3]) };
    }
    fn trace(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(statement, _) = event {
            let sql = statement.sql();
            if sql.trim_start().starts_with("SELECT") {
                let mut reads = READS.get();
                reads[0] += usize::from(
                    sql.contains("record_key = 'st:'")
                        || (sql.contains("FROM store_records")
                            && sql.contains("WHERE record_key=?1")),
                );
                reads[1] += usize::from(sql.contains("FROM sessions"));
                reads[2] += usize::from(sql.contains("header_json"));
                READS.set(reads);
            }
        }
    }
    let root = private_tempdir();
    let store = SqliteStore::initialize(root.path()).unwrap();
    let mut connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    configure_writer(&connection).unwrap();
    connection
        .trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(trace))
        .unwrap();
    let header = test_header("head-reads");
    let mut reads = Vec::new();
    for seq in [1, 2, 3] {
        if seq == 3 {
            store
                .inner
                .retirement_started
                .store(true, Ordering::Release);
        }
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        READS.set([0; 3]);
        let mut journal = crate::session_log::LogRollbackJournal::default();
        let result = apply_atomic_sqlite_append(
            &store.inner,
            &transaction,
            AtomicSessionAppend {
                session_id: header.session_id().clone(),
                expected_fact_seq: seq - 1,
                expected_control_seq: 0,
                header: (seq == 1).then(|| header.clone()),
                facts: vec![test_fact(seq).into()],
                controls: Vec::new(),
            },
            &rsi_agent_store_protocol::StoreClaimOrder::default(),
            None,
            &mut journal,
        )
        .unwrap();
        assert_eq!(result.durable_fact_seq, seq);
        reads.push(READS.get());
        journal.commit(|| transaction.commit()).unwrap();
    }
    assert_eq!(reads, [[0, 1, 0], [0, 1, 0], [1, 1, 0]]);
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn domain_reads_share_the_generation_control_and_keep_empty_selections() {
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("generation-query");
    let id = header.session_id().clone();
    rsi_agent_testkit::assert_generation_store_contract(&store, header, test_fact(1)).await;
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    for (horizon, members, decodes) in [(1, 2, 1), (2, 2, 2), (3, 1, 1), (4, 0, 1)] {
        crate::session_log::ADMITTED_CONTROL_DECODES.set(0);
        let page = domain::read_states(root.path(), &connection, &id, Some(horizon), None).unwrap();
        assert_eq!(page.generation.unwrap().control_seq, horizon);
        assert_eq!(page.states.len(), members);
        assert_eq!(crate::session_log::ADMITTED_CONTROL_DECODES.get(), decodes);
    }
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn domain_reads_query_only_the_selected_keys_and_reuse_their_common_control() {
    use rusqlite::trace::{TraceEvent, TraceEventCodes};
    thread_local! {
        static HEAD_QUERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    fn trace(event: TraceEvent<'_>) {
        if let TraceEvent::Stmt(statement, _) = event
            && statement.sql().contains("FROM store_records")
            && (statement.sql().contains("record_key >= ?1")
                || statement.sql().contains("record_key = ?1"))
        {
            HEAD_QUERIES.set(HEAD_QUERIES.get() + 1);
        }
    }
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("domain-query");
    let id = header.session_id().clone();
    let accepted = test_fact(1);
    let event = SessionFact::new(
        2,
        2,
        SessionFactBody::CancelRequested {
            turn_id: accepted
                .body()
                .turn_id()
                .expect("turn-owned fixture")
                .clone(),
            reason: None,
        },
    )
    .unwrap();
    rsi_agent_testkit::assert_domain_store_contract(&store, header, accepted, event).await;
    let mut connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    connection
        .trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(trace))
        .unwrap();
    HEAD_QUERIES.set(0);
    crate::session_log::ADMITTED_CONTROL_DECODES.set(0);
    let metadata = domain::read_admission(&connection, &id).unwrap();
    assert_eq!(
        (
            HEAD_QUERIES.get(),
            crate::session_log::ADMITTED_CONTROL_DECODES.get()
        ),
        (0, 0),
        "admission needs only the Session index"
    );
    let current = store.read_domain_states(&id, None, None).await.unwrap();
    assert_eq!(
        metadata.watermarks().control_seq,
        current.durable_control_seq
    );
    assert_eq!(
        metadata.heads(),
        current
            .states
            .iter()
            .map(|state| state.head.clone())
            .collect::<Vec<_>>()
    );
    for (domain_id, horizon, expected_heads, expected_decodes) in [
        (Some("missing"), None, 0, 0),
        (Some("b"), Some(1), 0, 1),
        (None, None, 0, 1),
        (None, Some(1), 0, 1),
    ] {
        HEAD_QUERIES.set(0);
        crate::session_log::ADMITTED_CONTROL_DECODES.set(0);
        domain::read_states(root.path(), &connection, &id, horizon, domain_id).unwrap();
        assert_eq!(
            (
                HEAD_QUERIES.get(),
                crate::session_log::ADMITTED_CONTROL_DECODES.get()
            ),
            (expected_heads, expected_decodes),
            "domain={domain_id:?}, horizon={horizon:?}"
        );
    }
}

#[tokio::test]
#[cfg(any(unix, windows))]
#[expect(
    clippy::too_many_lines,
    reason = "One isolated Store follows mixed control positions through batching and deliberate canonical corruption"
)]
async fn domain_reads_batch_distinct_controls_and_reject_missing_canonical_rows() {
    use rsi_agent_session_protocol::{
        DomainIdentity, DomainMutationSource, DomainRequestId, DomainRevision, DomainSnapshot,
        DomainStateCommit, DomainStateUpdate, DomainStateValue,
    };
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("domain-batch");
    let session = header.session_id().clone();
    let accepted = test_fact(1);
    let turn = accepted
        .body()
        .turn_id()
        .expect("turn-owned fixture")
        .clone();
    let update = |id, revision, enabled| {
        DomainStateUpdate::new(
            DomainRevision::new(revision),
            DomainSnapshot::new(
                DomainIdentity::new(id, 1).unwrap(),
                DomainStateValue::new(serde_json::Value::Bool(enabled)).unwrap(),
            ),
        )
        .unwrap()
    };
    for (seq, source, updates) in [
        (
            1,
            DomainMutationSource::Baseline,
            vec![
                update("a", 0, false),
                update("b", 0, false),
                update("c", 0, false),
            ],
        ),
        (
            2,
            DomainMutationSource::Turn { turn_id: turn },
            vec![update("b", 1, true)],
        ),
    ] {
        let commit = DomainStateCommit::new(
            (seq > 1).then(|| DomainRequestId::new("change-b").unwrap()),
            source,
            updates,
        )
        .unwrap();
        store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: session.clone(),
                    expected_fact_seq: u64::from(seq > 1),
                    expected_control_seq: seq - 1,
                    header: (seq == 1).then(|| header.clone()),
                    facts: if seq == 1 {
                        vec![accepted.clone().into()]
                    } else {
                        vec![]
                    },
                    controls: vec![
                        AgentControlRecord::new(
                            seq,
                            seq,
                            AgentControlRecordBody::DomainStateCommitted { commit },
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
    let connection = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    for (horizon, expected_decodes) in [(None, 2_usize), (Some(1), 1_usize)] {
        crate::session_log::ADMITTED_CONTROL_DECODES.set(0);
        let page = domain::read_states(root.path(), &connection, &session, horizon, None).unwrap();
        assert_eq!(
            page.states
                .iter()
                .map(|state| state.head.identity.id())
                .collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        assert_eq!(
            page.states
                .iter()
                .map(|state| state.snapshot.state().value().as_bool().unwrap())
                .collect::<Vec<_>>(),
            [false, horizon.is_none(), false]
        );
        assert_eq!(
            crate::session_log::ADMITTED_CONTROL_DECODES.get(),
            expected_decodes,
            "each referenced canonical control must decode once"
        );
    }
    drop(store);
    let (base_facts, base_controls) =
        log_tamper::load_raw_records(root.path(), &connection, &session);
    // Seal first so removing either record leaves an intact index over damaged bytes.
    log_tamper::rewrite_raw_records(
        root.path(),
        &connection,
        &session,
        true,
        base_facts.clone(),
        base_controls.clone(),
    );
    for case in 0..4_u8 {
        let mut controls = base_controls.clone();
        match case {
            0 => {
                controls.remove(0);
            }
            1 => {
                controls.remove(1);
            }
            2 => {
                let mut c2: serde_json::Value = serde_json::from_str(&controls[1].json).unwrap();
                c2["seq"] = serde_json::json!(3);
                controls[1].replace_json(serde_json::to_string(&c2).unwrap());
            }
            _ => {
                let mut json = std::mem::take(&mut controls[1].json);
                json.extend(std::iter::repeat_n(' ', 2 * 1024 * 1024));
                controls[1].replace_json(json);
            }
        }
        log_tamper::rewrite_raw_records(
            root.path(),
            &connection,
            &session,
            case >= 2,
            base_facts.clone(),
            controls,
        );
        assert!(
            matches!(
                domain::read_states(root.path(), &connection, &session, None, None),
                Err(StoreError::Corrupt(_))
            ),
            "case {case}"
        );
        assert!(
            matches!(
                domain::read_versions(root.path(), &connection, &session, "b", None, 2),
                Err(StoreError::Corrupt(_))
            ),
            "domain version page accepted corrupt control {case}"
        );
    }
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn recent_page_uses_one_bounded_header_query() {
    static READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    fn trace(event: rusqlite::trace::TraceEvent<'_>) {
        if let rusqlite::trace::TraceEvent::Stmt(statement, _) = event
            && statement.sql().starts_with("SELECT ")
        {
            READS.fetch_add(1, Ordering::Relaxed);
        }
    }
    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    for index in 0..12 {
        let header = test_header(&format!("recent-query-{index:02}"));
        store
            .append(AppendBatch {
                session_id: header.session_id().clone(),
                expected_seq: 0,
                header: Some(header),
                facts: vec![test_fact(1).into()],
            })
            .await
            .unwrap();
    }
    store
        .with_reader(|connection| {
            connection
                .trace_v2(
                    rusqlite::trace::TraceEventCodes::SQLITE_TRACE_STMT,
                    Some(trace),
                )
                .unwrap();
            Ok(())
        })
        .await
        .unwrap();
    let page = store
        .list_recent_sessions(
            &rsi_agent_store_protocol::ExecutionLocations::all(),
            None,
            8,
            None,
        )
        .await
        .unwrap();
    store
        .with_reader(|connection| {
            connection
                .trace_v2(
                    rusqlite::trace::TraceEventCodes::empty(),
                    None::<fn(rusqlite::trace::TraceEvent<'_>)>,
                )
                .unwrap();
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(READS.load(Ordering::Relaxed), 1);
    assert_eq!(page.sessions.len(), 8);
    assert!(page.has_more);
    assert_eq!(
        page.sessions[0].header.session_id().as_str(),
        "recent-query-11"
    );
    assert_eq!(page.sessions[0].durable_fact_seq, 1);
    assert_eq!(page.sessions[0].durable_control_seq, 0);
    assert_eq!(
        page.sessions[0].last_activity_ms,
        test_fact(1).timestamp_ms()
    );
}

#[tokio::test]
#[cfg(any(unix, windows))]
#[expect(
    clippy::too_many_lines,
    reason = "Full 45-turn session simulation measures exact closed Store directory footprint"
)]
async fn closed_45_turn_session_store_root_stays_under_80_kib_budget() {
    use rsi_agent_session_protocol::{
        ActivationOutcome, AgentMessageContent, EffectId, EvidenceUnavailable, MessageDelivery,
        MessageOptions, ModelAttemptLog, ModelEventPurpose, ModelPurpose, RequestEvidence,
        StepOutcome, TurnOutcome,
    };
    use rsi_ai_protocol::{
        AiCapability, ContentDelta, ContentStart, FinishReason, LanguageEvent,
        PreparedCallSnapshot, RetryPolicy,
    };

    fn directory_bytes(path: &Path) -> u64 {
        let mut total = 0_u64;
        for entry in std::fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            let ty = entry.file_type().unwrap();
            if ty.is_dir() {
                total += directory_bytes(&entry.path());
            } else {
                total += entry.metadata().unwrap().len();
            }
        }
        total
    }

    let root = private_tempdir();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("store-45-turn-budget");
    let id = header.session_id().clone();
    let mut fact_seq = 0_u64;
    let mut control_seq = 0_u64;

    for turn_num in 1..=45_u64 {
        let turn_id = TurnId::new(format!("turn-{turn_num:02}")).unwrap();
        let step_id = StepId::new(format!("step-{turn_num:02}")).unwrap();
        let act_id = ActivationId::new(format!("act-{turn_num:02}")).unwrap();
        let msg_id = MessageId::new(format!("msg-{turn_num:02}")).unwrap();
        let eff_id = EffectId::new(format!("eff-{turn_num:02}")).unwrap();
        let user_text = format!(
            "Turn {turn_num}: explain how Zstandard frame coalescing and 512-byte SQLite pages minimize session persistence."
        );
        let assistant_text = format!(
            "Turn {turn_num} response: By coalescing active records into tail_frame up to 32 KiB and sealing checksummed Zstandard frames into <sha256>.log.zst while keeping sessions.sqlite3 on 512-byte pages with only active operational indexes, the 45-turn session stays compact."
        );

        let message = AgentMessage {
            message_id: msg_id.clone(),
            source: AgentMessageSource::Human { attribution: None },
            content: vec![AgentMessageContent::Text {
                text: user_text.clone(),
            }],
            options: MessageOptions::default(),
        };
        store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: id.clone(),
                    expected_fact_seq: fact_seq,
                    expected_control_seq: control_seq,
                    header: (turn_num == 1).then(|| header.clone()),
                    facts: Vec::new(),
                    controls: vec![
                        AgentControlRecord::new(
                            control_seq + 1,
                            turn_num * 10,
                            AgentControlRecordBody::MessageAccepted {
                                message: message.clone(),
                                root_session_id: id.clone(),
                                delivery: MessageDelivery::NextTurn,
                                bound_turn_id: None,
                                target: MessageTarget::NextTurn,
                                wake_required: true,
                            },
                        )
                        .unwrap(),
                        AgentControlRecord::new(
                            control_seq + 2,
                            turn_num * 10,
                            AgentControlRecordBody::ActivationStarted {
                                activation_id: act_id.clone(),
                                root_session_id: id.clone(),
                                parent_session_id: None,
                                path: rsi_agent_session_protocol::AgentPath::root(),
                            },
                        )
                        .unwrap(),
                    ],
                }],
                required_active_activations: Vec::new(),
                quiescent_descendants_of: None,
            })
            .await
            .unwrap();
        control_seq += 2;

        let f_accepted = SessionFact::new(
            fact_seq + 1,
            turn_num * 10 + 1,
            SessionFactBody::MessageTurnAccepted {
                turn_id: turn_id.clone(),
                activation_id: act_id.clone(),
                message_ids: vec![msg_id.clone()],
                model: None,
                reasoning_effort: None,
                sandbox: SandboxMode::WorkspaceWrite,
                require_approval: false,
            },
        )
        .unwrap();
        let f_step_start = SessionFact::new(
            fact_seq + 2,
            turn_num * 10 + 2,
            SessionFactBody::StepStarted {
                turn_id: turn_id.clone(),
                step_id: step_id.clone(),
            },
        )
        .unwrap();
        let f_claim = SessionFact::new(
            fact_seq + 3,
            turn_num * 10 + 3,
            SessionFactBody::InputMessageClaimed {
                turn_id: turn_id.clone(),
                step_id: step_id.clone(),
                source: message.claimed_source(),
                content: message.content.clone(),
            },
        )
        .unwrap();
        let f_intent = SessionFact::new(
            fact_seq + 4,
            turn_num * 10 + 4,
            SessionFactBody::ModelIntent {
                turn_id: turn_id.clone(),
                effect_id: eff_id.clone(),
                snapshot: PreparedCallSnapshot {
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
                },
                purpose: ModelPurpose::Conversation,
                price_quote: None,
                evidence: RequestEvidence::Unavailable {
                    reason: EvidenceUnavailable::NotCaptured,
                },
            },
        )
        .unwrap();
        let f_settled = SessionFact::new(
            fact_seq + 5,
            turn_num * 10 + 5,
            SessionFactBody::ModelAttemptSettled {
                purpose: ModelEventPurpose::Conversation,
                turn_id: turn_id.clone(),
                effect_id: eff_id,
                attempt: ModelAttemptLog::from_events(
                    [
                        LanguageEvent::ContentStarted {
                            index: 0,
                            content: ContentStart::Text,
                        },
                        LanguageEvent::ContentDelta {
                            index: 0,
                            delta: ContentDelta::Text(assistant_text.clone()),
                        },
                        LanguageEvent::ContentFinished { index: 0 },
                        LanguageEvent::Finished {
                            reason: FinishReason::Stop,
                            replay: None,
                        },
                    ]
                    .into_iter()
                    .map(|ev| (0, ev)),
                    true,
                )
                .unwrap(),
            },
        )
        .unwrap();
        let f_step_end = SessionFact::new(
            fact_seq + 6,
            turn_num * 10 + 6,
            SessionFactBody::StepEnded {
                turn_id: turn_id.clone(),
                step_id: step_id.clone(),
                outcome: StepOutcome::Completed,
            },
        )
        .unwrap();
        let f_term = SessionFact::new(
            fact_seq + 7,
            turn_num * 10 + 7,
            SessionFactBody::TurnTerminal {
                turn_id: turn_id.clone(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
        )
        .unwrap();

        store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: id.clone(),
                    expected_fact_seq: fact_seq,
                    expected_control_seq: control_seq,
                    header: None,
                    facts: vec![
                        Arc::new(f_accepted),
                        Arc::new(f_step_start),
                        Arc::new(f_claim),
                        Arc::new(f_intent),
                        Arc::new(f_settled),
                        Arc::new(f_step_end),
                        Arc::new(f_term),
                    ],
                    controls: vec![
                        AgentControlRecord::new(
                            control_seq + 1,
                            turn_num * 10 + 3,
                            AgentControlRecordBody::MessageClaimed {
                                message_id: msg_id,
                                activation_id: act_id.clone(),
                                turn_id: turn_id.clone(),
                                step_id,
                                claimed_fact_seq: fact_seq + 3,
                            },
                        )
                        .unwrap(),
                        AgentControlRecord::new(
                            control_seq + 2,
                            turn_num * 10 + 7,
                            AgentControlRecordBody::ActivationSettled {
                                activation_id: act_id,
                                outcome: ActivationOutcome::Completed { result: None },
                            },
                        )
                        .unwrap(),
                        AgentControlRecord::new(
                            control_seq + 3,
                            turn_num * 10 + 7,
                            AgentControlRecordBody::TurnBoundaryRecorded {
                                turn_id,
                                terminal_fact_seq: fact_seq + 7,
                            },
                        )
                        .unwrap(),
                    ],
                }],
                required_active_activations: Vec::new(),
                quiescent_descendants_of: None,
            })
            .await
            .unwrap();
        fact_seq += 7;
        control_seq += 3;
    }

    let page = store
        .read_facts(
            &id,
            0,
            512,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(page.facts.len(), 315);
    let history = store
        .read_history_fact_windows(
            vec![(id.clone(), 0)],
            rsi_agent_store_protocol::MAXIMUM_STORE_WINDOW_FACTS,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    let projected = history[0].as_ref().unwrap();
    assert_eq!(projected.through_seq, 256);
    assert!(
        projected
            .facts
            .iter()
            .eq(page.facts[..256].iter().filter(|fact| matches!(
                fact.body(),
                SessionFactBody::InputMessageClaimed { .. }
                    | SessionFactBody::ModelAttemptSettled { .. }
            )))
    );
    assert!(projected.facts.capacity() <= 2 * 45);
    store
        .write_context_checkpoint(WriteContextCheckpoint {
            session_id: id.clone(),
            expected_durable_seq: fact_seq,
            checkpoint: StoredContextCheckpoint {
                header_fingerprint: header.fingerprint().to_owned(),
                through_seq: fact_seq,

                bytes: rsi_api_protocol::ByteBudget::default()
                    .copy(&serde_json::to_vec(&page.facts).unwrap())
                    .unwrap(),
            },
        })
        .await
        .unwrap();

    drop(store);
    SqliteStore::verify(root.path()).unwrap();

    let sqlite_bytes = std::fs::metadata(root.path().join("sessions.sqlite3"))
        .unwrap()
        .len();
    let total_bytes = directory_bytes(root.path());
    eprintln!("45-turn closed Store: sessions.sqlite3={sqlite_bytes} B, total={total_bytes} B");
    assert!(
        total_bytes < 80 * 1024,
        "45-turn closed Store root ({total_bytes} B) must stay strictly < 80 KiB"
    );
}

#[test]
fn fresh_schema_has_five_tables_eighteen_columns_and_a_separate_session_key() {
    let root = private_tempdir();
    drop(SqliteStore::initialize(root.path()).unwrap());
    let db = Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let shape: (u32, u32, bool) = db
        .query_row(
            "SELECT COUNT(*), SUM(ncol), MAX(wr) FILTER (WHERE name='sessions')
             FROM pragma_table_list
             WHERE type IN ('table', 'virtual') AND name NOT LIKE 'sqlite_%'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(shape, (5, 18, false));
}

#[test]
fn new_catalog_retains_its_page_size_and_incremental_vacuum_after_reopen() {
    for initially_empty_file in [false, true] {
        let root = private_tempdir();
        let path = root.path().join("sessions.sqlite3");
        if initially_empty_file {
            std::fs::File::create_new(&path).unwrap();
        }
        drop(SqliteStore::initialize(root.path()).unwrap());
        let db = Connection::open(&path).unwrap();
        let settings: (u32, u32, String) = db
            .query_row(
                "SELECT page_size, auto_vacuum, journal_mode
                 FROM pragma_page_size, pragma_auto_vacuum, pragma_journal_mode",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(settings, (512, 2, "wal".to_owned()));
        drop(db);
        SqliteStore::verify(root.path()).unwrap();
    }
}

#[test]
fn opening_a_compatible_catalog_preserves_its_page_and_vacuum_settings() {
    let root = private_tempdir();
    let path = root.path().join("sessions.sqlite3");
    let mut db = Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA page_size = 4096; PRAGMA auto_vacuum = NONE;")
        .unwrap();
    initialize_or_validate_schema(&mut db, true).unwrap();
    drop(db);
    drop(SqliteStore::open(root.path()).unwrap());
    let db = Connection::open(path).unwrap();
    let settings: (u32, u32) = db
        .query_row(
            "SELECT page_size, auto_vacuum FROM pragma_page_size, pragma_auto_vacuum",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(settings, (4096, 0));
}

fn session_table_sql(db: &Connection) -> String {
    db.query_row(
        "SELECT sql FROM sqlite_schema WHERE name='sessions'",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

fn install_session_layout(root: &Path, suffix: &str) -> String {
    drop(SqliteStore::initialize(root).unwrap());
    let db = Connection::open(root.join("sessions.sqlite3")).unwrap();
    let declaration = format!("{}{suffix}", session_table_sql(&db));
    db.execute_batch("DROP TABLE sessions").unwrap();
    db.execute_batch(&declaration).unwrap();
    for (_, sql) in EXPECTED_INDEXES
        .iter()
        .filter(|(_, sql)| sql.contains(" ON sessions("))
    {
        db.execute_batch(sql).unwrap();
    }
    declaration
}

#[tokio::test]
#[cfg(any(unix, windows))]
async fn schema_admits_only_the_exact_without_rowid_variant_and_preserves_it() {
    for suffix in [",WITHOUT ROWID", ", WITHOUT ROWID"] {
        let root = private_tempdir();
        let path = root.path().join("sessions.sqlite3");
        let declaration = install_session_layout(root.path(), suffix);
        if suffix != ",WITHOUT ROWID" {
            let before = std::fs::read(&path).unwrap();
            assert!(matches!(
                SqliteStore::open(root.path()),
                Err(StoreError::Corrupt(_))
            ));
            assert_eq!(std::fs::read(&path).unwrap(), before);
            continue;
        }
        let header = test_header("layout");
        let fact = test_fact(1);
        let store = SqliteStore::open(root.path()).unwrap();
        store
            .append(AppendBatch {
                session_id: header.session_id().clone(),
                expected_seq: 0,
                header: Some(header.clone()),
                facts: vec![fact.clone().into()],
            })
            .await
            .unwrap();
        drop(store);
        SqliteStore::verify(root.path()).unwrap();
        let store = SqliteStore::open(root.path()).unwrap();
        let page = store
            .read_facts(header.session_id(), 0, 1, MAXIMUM_SESSION_FACT_BYTES)
            .await
            .unwrap();
        assert_eq!(page.facts, [fact]);
        drop(store);
        let db = Connection::open(&path).unwrap();
        assert_eq!(session_table_sql(&db), declaration);
    }
}
