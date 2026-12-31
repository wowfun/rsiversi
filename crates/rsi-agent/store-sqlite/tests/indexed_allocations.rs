#![cfg(unix)]

//! The public cold-read and offline-audit seams must reject large indexed text
//! before making a correspondingly large Rust allocation.
#![expect(
    unsafe_code,
    reason = "test allocator delegates every allocation to System and observes sizes only"
)]
use rsi_agent_session_protocol::*;
use rsi_agent_store_protocol::{
    AppendBatch, AtomicAgentCommit, AtomicSessionAppend, MAXIMUM_STORE_CONTROL_PAGE_BYTES,
    MAXIMUM_STORE_FACT_PAGE_BYTES, MailboxRead, MailboxSelection, SessionStore, StoreError,
};
use rsi_agent_store_sqlite::SqliteStore;
use rsi_ai_protocol::ModelRef;
use rsi_sandbox::SandboxMode;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

struct Counting;
static ENABLED: AtomicBool = AtomicBool::new(false);
static LARGE: AtomicUsize = AtomicUsize::new(0);
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
const OVERSIZED: usize = 4 * 1024 * 1024;
const PROMPT_BYTES: usize = 262_147;
const LONG_ID_BYTES: usize = 239;
const TITLE_BYTES: usize = 37;
static PROMPT_ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static LONG_ID_ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static TITLE_ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static TAIL_BYTES: AtomicUsize = AtomicUsize::new(0);
static TAIL_ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
fn observe(size: usize) {
    if size == TAIL_BYTES.load(Ordering::Relaxed) {
        TAIL_ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    }
    if size == PROMPT_BYTES {
        PROMPT_ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    }
    if size == LONG_ID_BYTES {
        LONG_ID_ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    }
    if size == TITLE_BYTES {
        TITLE_ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    }
    ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    ALLOCATED.fetch_add(size, Ordering::Relaxed);
    let live = LIVE.fetch_add(size, Ordering::Relaxed) + size;
    PEAK.fetch_max(live, Ordering::Relaxed);
    if size >= OVERSIZED && ENABLED.load(Ordering::Relaxed) {
        LARGE.fetch_add(1, Ordering::Relaxed);
    }
}
// SAFETY: All pointers/layouts are forwarded unchanged to System; observation
// uses allocation-free atomics and neither reads nor alters allocated memory.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: The caller supplies GlobalAlloc's valid layout.
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            observe(layout.size());
        }
        pointer
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: The caller supplies GlobalAlloc's valid layout.
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() {
            observe(layout.size());
        }
        pointer
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: The pointer and original layout belong to this delegated allocator.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: The caller satisfies GlobalAlloc's reallocation contract.
        let pointer = unsafe { System.realloc(ptr, layout, size) };
        if !pointer.is_null() {
            LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
            observe(size);
        }
        pointer
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn matching_oversized_turn_indexes_fail_before_owned_materialization() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("oversized");
    let id = header.session_id().clone();
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 0,
            header: Some(header),
            facts: vec![test_fact("turn-1").into()],
        })
        .await
        .unwrap();
    let connection = rusqlite::Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let corrupt = "x".repeat(OVERSIZED);
    connection
        .execute(
            "UPDATE store_records SET payload = ?1 WHERE substr(record_key, 1, 3) = 'ot:'",
            [&corrupt],
        )
        .unwrap();
    drop(corrupt);
    drop(connection);
    ENABLED.store(true, Ordering::SeqCst);
    let inspected = store.inspect_session(&id).await;
    ENABLED.store(false, Ordering::SeqCst);
    let inspected_allocations = LARGE.swap(0, Ordering::SeqCst);
    assert!(matches!(inspected, Err(StoreError::Corrupt(_))));
    assert_eq!(
        inspected_allocations, 0,
        "warm inspection allocated corrupt indexed text"
    );
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    ENABLED.store(true, Ordering::SeqCst);
    let online = store.list_open_turns(&id, 0, 1).await;
    ENABLED.store(false, Ordering::SeqCst);
    let online_allocations = LARGE.swap(0, Ordering::SeqCst);
    assert!(matches!(online, Err(StoreError::Corrupt(_))));
    assert_eq!(
        online_allocations, 0,
        "cold public read allocated corrupt indexed text"
    );
    drop(store);
    ENABLED.store(true, Ordering::SeqCst);
    let offline = SqliteStore::verify(root.path());
    ENABLED.store(false, Ordering::SeqCst);
    let offline_allocations = LARGE.swap(0, Ordering::SeqCst);
    assert!(
        matches!(offline, Err(StoreError::Corrupt(_))),
        "offline index check returned {offline:?}"
    );
    assert_eq!(
        offline_allocations, 0,
        "offline audit allocated corrupt indexed text"
    );
    excessive_ready_rows_do_not_grow_aggregate_peak().await;
    atomic_append_borrows_the_callers_prompt().await;
    isolated_facts_share_one_compressed_write().await;
    reading_settled_text_does_not_allocate_per_timing_gap().await;
    warm_index_reads_and_appends_avoid_cloning_unrelated_turns().await;
    warm_page_lookups_share_only_unchanged_bytes().await;
    projected_keys_reuse_the_admitted_header().await;
    index_reads_borrow_the_compressed_tail().await;
    #[cfg(feature = "parity-counters")]
    history_locks_and_summary_key_decodes_are_independent_of_row_count().await;
}

#[cfg(feature = "parity-counters")]
async fn history_locks_and_summary_key_decodes_are_independent_of_row_count() {
    use rsi_counters::{
        Category::{Encoding, Locking},
        snapshot,
    };

    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let mut requests = Vec::new();
    for n in 0..32 {
        let key = format!("scan-{n}");
        let header = test_header(&key);
        let id = header.session_id().clone();
        store
            .append(AppendBatch {
                session_id: id.clone(),
                expected_seq: 0,
                header: Some(header),
                facts: vec![text_fact(&key, "x".repeat(6144)).into()],
            })
            .await
            .unwrap();
        requests.push((id, 0));
    }

    let mut locks = Vec::new();
    let mut decodes = Vec::new();
    for rows in [2, 32] {
        let selection = requests[..rows].to_vec();
        let ids = selection
            .iter()
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        snapshot(true);
        let summaries = store.session_activity_summaries(&ids).await.unwrap();
        decodes.push(snapshot(true)[Encoding as usize]);
        assert!(
            summaries
                .iter()
                .flatten()
                .map(|row| &row.session_id)
                .eq(&ids)
        );
        snapshot(true);
        let sources = store.list_history_sources(None, rows).await.unwrap();
        let discovery = snapshot(true)[Locking as usize];
        assert_eq!(sources.entries.len(), rows);
        assert!(sources.entries.iter().all(|(_, source)| source.is_ok()));
        let selected = store.history_sources_by_id(ids).await.unwrap();
        let visibility = snapshot(true)[Locking as usize];
        assert_eq!(selected.len(), rows);
        assert!(selected.iter().all(std::result::Result::is_ok));
        snapshot(true);
        let page = store
            .read_history_fact_windows(selection, 1, MAXIMUM_REFERENCE_SCAN_BYTES)
            .await
            .unwrap();
        locks.push((discovery, visibility, snapshot(true)[Locking as usize]));
        assert_eq!(page.len(), rows);
        for window in page {
            assert_eq!(window.unwrap().facts.len(), 1);
        }
    }
    eprintln!("history locks (discovery, visibility, windows) at 2 and 32 rows = {locks:?}");
    assert_eq!(locks[0], locks[1]);
    assert_eq!(decodes[0], decodes[1], "same workspace summary key decodes");
}

async fn read_empty_mailbox(store: &SqliteStore, id: &SessionId) {
    let message = MessageId::new("missing").unwrap();
    assert_eq!(store.read_watermarks(id).await.unwrap().durable_fact_seq, 1);
    assert!(!store.agent_message_exists(id, &message).await.unwrap());
    let summary = store.read_agent_mailbox_summary(id).await.unwrap();
    assert_eq!(summary.durable_fact_seq, 1);
    assert_eq!(summary.pending_count, 0);
    for query in [MailboxSelection::Step, MailboxSelection::Exact(message)] {
        let cut = store.read_mailbox_selection(id, query).await.unwrap();
        assert_eq!(cut.durable_fact_seq, 1);
        assert!(cut.pending.is_empty() && cut.selected.is_none());
    }
    let mailbox = store
        .read_agent_mailbox(id, MailboxRead::All)
        .await
        .unwrap();
    assert_eq!(mailbox.durable_fact_seq, 1);
    assert!(mailbox.pending.is_empty());
    assert!(
        store
            .read_queue_slot(id, &QueueSlotId::new("slot").unwrap())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .read_queue_mutation(id, &QueueOperationId::new("mutation").unwrap())
            .await
            .unwrap()
            .is_none()
    );
}

async fn projected_keys_reuse_the_admitted_header() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header(&"s".repeat(LONG_ID_BYTES));
    let id = header.session_id().clone();
    let prompt = "x".repeat(TITLE_BYTES);
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 0,
            header: Some(header),
            facts: vec![text_fact("one", prompt.clone()).into()],
        })
        .await
        .unwrap();
    let locations = rsi_agent_store_protocol::ExecutionLocations::all();
    let list = || async {
        let recent = store
            .list_recent_sessions(&locations, None, 1, None)
            .await
            .unwrap();
        assert_eq!(recent.sessions[0].header.session_id(), &id);
        assert_eq!(
            recent.sessions[0].prompt_title.as_deref(),
            Some(prompt.as_str())
        );
        let before = TITLE_ALLOCATIONS.load(Ordering::Relaxed);
        let history = store.list_history_sources(None, 1).await.unwrap();
        assert_eq!(history.entries[0].0, id);
        assert_eq!(history.last_scanned.as_ref(), Some(&id));
        read_empty_mailbox(&store, &id).await;
        TITLE_ALLOCATIONS.load(Ordering::Relaxed) - before
    };
    list().await;
    let before = LONG_ID_ALLOCATIONS.load(Ordering::Relaxed);
    let baseline = begin_peak();
    let mut title_copies = 0;
    for _ in 0..16 {
        title_copies += list().await;
    }
    let (_, allocated) = end_peak(baseline);
    let copies = LONG_ID_ALLOCATIONS.load(Ordering::Relaxed) - before;
    println!(
        "projected_keys rounds=16 allocated={allocated} exact_key_allocations={copies} unused_title_allocations={title_copies}"
    );
    assert_eq!(title_copies, 0);
    assert_eq!(
        copies, 0,
        "a listing materialized the durable key as an owned string"
    );
}

async fn warm_index_reads_and_appends_avoid_cloning_unrelated_turns() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("cached-index");
    let id = header.session_id().clone();
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 0,
            header: Some(header),
            facts: (1..=128)
                .map(|seq| {
                    let fact = test_fact(&format!("{seq:0LONG_ID_BYTES$}"));
                    SessionFact::new(seq, seq, fact.body().clone())
                        .unwrap()
                        .into()
                })
                .collect(),
        })
        .await
        .unwrap();
    let prepare = || async {
        let before = ALLOCATIONS.load(Ordering::Relaxed);
        for _ in 0..64 {
            drop(store.prepare_session(&id).await.unwrap());
        }
        ALLOCATIONS.load(Ordering::Relaxed) - before
    };
    let active = store.prepare_session(&id).await.unwrap();
    let shared = prepare().await;
    drop(active);
    let renewed = prepare().await;
    println!("validation_pin preparations=64 shared={shared} renewed={renewed}");
    assert!(renewed < shared + 64, "one new handle per returning reader");

    let missing = TurnId::new("not-here").unwrap();
    let lookup = || async {
        assert!(matches!(
            store.read_turn_boundary(&id, &missing).await,
            Err(StoreError::TurnNotFound { .. })
        ));
    };
    lookup().await;
    let before = LONG_ID_ALLOCATIONS.load(Ordering::Relaxed);
    let baseline = begin_peak();
    for _ in 0..16 {
        lookup().await;
    }
    let (_, allocated) = end_peak(baseline);
    let copies = LONG_ID_ALLOCATIONS.load(Ordering::Relaxed) - before;
    println!("cached_boundary lookups=16 allocated={allocated} exact_turn_id_allocations={copies}");
    assert_eq!(
        copies, 0,
        "a warm lookup cloned an unrelated indexed Turn ID"
    );
    for expected_seq in [128, 129] {
        let seq = expected_seq + 1;
        let fact = test_fact(&format!("fresh-{seq}"));
        let batch = AppendBatch {
            session_id: id.clone(),
            expected_seq,
            header: None,
            facts: vec![
                SessionFact::new(seq, seq, fact.body().clone())
                    .unwrap()
                    .into(),
            ],
        };
        let before = LONG_ID_ALLOCATIONS.load(Ordering::Relaxed);
        let baseline = begin_peak();
        store.append(batch).await.unwrap();
        let (_, allocated) = end_peak(baseline);
        let copies = LONG_ID_ALLOCATIONS.load(Ordering::Relaxed) - before;
        println!(
            "append at={expected_seq} allocated={allocated} exact_turn_id_allocations={copies}"
        );
        assert_eq!(copies, 0, "an append cloned or decoded historical Turn IDs");
        if expected_seq == 129 {
            assert!(
                allocated < 128 * LONG_ID_BYTES,
                "a second append allocated another buffer for the full index"
            );
        }
    }
}

async fn warm_page_lookups_share_only_unchanged_bytes() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("cached-page");
    let id = header.session_id().clone();
    let turn = "t".repeat(LONG_ID_BYTES);
    let terminal = SessionFact::new(
        2,
        2,
        SessionFactBody::TurnTerminal {
            turn_id: TurnId::new(&turn).unwrap(),
            outcome: TurnOutcome::Completed,
            result: None,
        },
    )
    .unwrap();
    rsi_agent_testkit::append_history_fixture(
        &store,
        AppendBatch {
            session_id: id.clone(),
            expected_seq: 0,
            header: Some(header),
            facts: vec![test_fact(&turn).into(), terminal.into()],
        },
    )
    .await
    .unwrap();
    // Spill the closed Turn while leaving the next Turns open.
    for start in [2, 130, 258, 386] {
        store
            .append(AppendBatch {
                session_id: id.clone(),
                expected_seq: start,
                header: None,
                facts: (start + 1..=start + 128)
                    .map(|seq| {
                        let fact = if seq == 3 {
                            text_fact("isolated", "x".repeat(40 * 1024))
                        } else {
                            test_fact(&format!("{seq:0LONG_ID_BYTES$}"))
                        };
                        SessionFact::new(seq, seq, fact.body().clone())
                            .unwrap()
                            .into()
                    })
                    .collect(),
            })
            .await
            .unwrap();
    }
    let db = rusqlite::Connection::open(root.path().join("sessions.sqlite3")).unwrap();
    let missing = TurnId::new("missing").unwrap();
    let miss = || async {
        let before = LONG_ID_ALLOCATIONS.load(Ordering::Relaxed);
        assert!(matches!(
            store.read_turn_boundary(&id, &missing).await,
            Err(StoreError::TurnNotFound { .. })
        ));
        LONG_ID_ALLOCATIONS.load(Ordering::Relaxed) - before
    };
    miss().await;
    let copies = miss().await;
    println!("cached_page exact_turn_id_allocations={copies}");
    assert_eq!(copies, 0, "a warm miss decoded the historical Turn again");

    // Each isolated record seals another segment. The 511 long open IDs
    // stay in the mutable index while the oldest page retains the closed one.
    for seq in 515..=531 {
        let fact = text_fact(&format!("page-{seq}"), "x".repeat(40 * 1024));
        store
            .append(AppendBatch {
                session_id: id.clone(),
                expected_seq: seq - 1,
                header: None,
                facts: vec![
                    SessionFact::new(seq, seq, fact.body().clone())
                        .unwrap()
                        .into(),
                ],
            })
            .await
            .unwrap();
    }
    let count: i64 = db
        .query_row("SELECT count(*) FROM session_index_pages", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert!(count > 16);
    miss().await;
    let scanned = miss().await;
    println!("history_scan pages={count} exact_turn_id_allocations={scanned}");
    assert!(scanned <= 1, "a full scan evicted the mutable Turn index");

    check_changed_page(&db, &store, &id, &missing, 0).await;
    check_changed_page(&db, &store, &id, &missing, count - 1).await;
}

async fn check_changed_page(
    db: &rusqlite::Connection,
    store: &SqliteStore,
    id: &SessionId,
    missing: &TurnId,
    page: i64,
) {
    let original: Vec<u8> = db
        .query_row(
            "SELECT page_blob FROM session_index_pages WHERE page_seq = ?1",
            [page],
            |row| row.get(0),
        )
        .unwrap();
    let changed = db
        .execute(
            "UPDATE session_index_pages SET page_blob = zeroblob(length(page_blob)) WHERE page_seq = ?1",
            [page],
        )
        .unwrap();
    assert_eq!(changed, 1);
    let corrupt = store.read_turn_boundary(id, missing).await;
    assert!(
        matches!(corrupt, Err(StoreError::Corrupt(_))),
        "{corrupt:?}"
    );
    db.execute(
        "UPDATE session_index_pages SET page_blob = ?1 WHERE page_seq = ?2",
        rusqlite::params![original, page],
    )
    .unwrap();
}

async fn read_history_and_domain_pages(store: &SqliteStore, id: &SessionId, turn: &TurnId) {
    let bytes = MAXIMUM_STORE_FACT_PAGE_BYTES;
    let first = std::num::NonZeroU64::MIN;
    let page = store.read_facts_before(id, 0, 1, bytes).await.unwrap();
    assert_eq!(page.facts.len(), 1);
    let window = store
        .read_conversation_facts_before(id, 0, 1, bytes)
        .await
        .unwrap();
    assert_eq!(window.facts.len(), 1);
    assert_eq!(
        store
            .read_fact_suffix(id, 1, bytes)
            .await
            .unwrap()
            .through_seq,
        1
    );
    assert_eq!(store.read_turn_excerpt(id, first).await.unwrap().seq, 1);
    let turn_page = store.read_turn_facts(id, turn, 0, 1, bytes).await.unwrap();
    assert_eq!(turn_page.facts, page.facts);
    store.read_turn_boundary(id, turn).await.unwrap();
    let request = DomainRequestId::new("missing").unwrap();
    assert!(
        store
            .manual_compaction_fact(id, &request)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .read_message_feedback(id, first)
            .await
            .unwrap()
            .current
            .is_none()
    );
    assert!(
        store
            .read_domain_request(id, &request)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .read_domain_versions(id, "missing", None, 1)
            .await
            .unwrap()
            .is_empty()
    );
    let (cut, selection) = store.read_executable_generation(id).await.unwrap();
    assert_eq!(cut.fact_seq, 1);
    assert!(selection.is_none());
}

fn compressed_tail_bytes(root: &std::path::Path, id: &SessionId) -> usize {
    let db = rusqlite::Connection::open(root.join("sessions.sqlite3")).unwrap();
    let size: [u8; 4] = db
        .query_row(
            "SELECT substr(log_blob, 1, 4) FROM sessions WHERE session_id = ?1",
            [id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    u32::from_le_bytes(size) as usize
}

async fn index_reads_borrow_the_compressed_tail() {
    use std::fmt::Write as _;
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("warm-index");
    let id = header.session_id().clone();
    let turn = TurnId::new("turn").unwrap();
    let mut prompt = String::new();
    for n in 0..4096_u32 {
        write!(prompt, "{:08x}", n.wrapping_mul(2_654_435_761)).unwrap();
    }
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 0,
            header: Some(header),
            facts: vec![text_fact(turn.as_str(), prompt).into()],
        })
        .await
        .unwrap();
    let tail = compressed_tail_bytes(root.path(), &id);
    assert!(tail > 8192);
    let point = ForkPoint::before(&turn);
    let read = || async {
        let page = store
            .read_fact_window(&id, 0, 1, MAXIMUM_REFERENCE_SCAN_BYTES)
            .await
            .unwrap();
        assert_eq!(page.facts.len(), 1);
        let forward = store
            .read_facts(&id, 0, 1, MAXIMUM_STORE_FACT_PAGE_BYTES)
            .await
            .unwrap();
        assert_eq!(forward.facts, page.facts);
        let controls = store
            .read_controls(&id, 0, 1, MAXIMUM_STORE_CONTROL_PAGE_BYTES)
            .await
            .unwrap();
        assert_eq!(controls.durable_fact_seq, 1);
        assert!(controls.records.is_empty());
        let domains = store.read_domain_states(&id, None, None).await.unwrap();
        assert_eq!(domains.durable_fact_seq, 1);
        assert!(domains.states.is_empty());
        let history = store
            .read_history_fact_windows(
                vec![(id.clone(), 0), (id.clone(), 1)],
                1,
                MAXIMUM_REFERENCE_SCAN_BYTES,
            )
            .await
            .unwrap();
        assert_eq!(history[0].as_ref().unwrap().facts.len(), 1);
        assert!(history[1].as_ref().unwrap().facts.is_empty());
        read_empty_mailbox(&store, &id).await;
        read_history_and_domain_pages(&store, &id, &turn).await;
        assert_eq!(store.queue_mutation_count(&id).await.unwrap(), 0);
        assert_eq!(store.read_domain_watermarks(&id).await.unwrap().fact_seq, 1);
        assert_eq!(
            store
                .read_turn_domain_usage(&id, &turn)
                .await
                .unwrap()
                .records,
            0
        );
        assert!(
            store
                .previous_model_intent(&id, 2, ModelEventPurpose::Conversation)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store
                .resolve_fork_boundary(&id, &point, ForkTurnSelection::None)
                .await
                .unwrap()
                .effective_turns,
            0
        );
    };
    read().await;
    TAIL_ALLOCATIONS.store(0, Ordering::Relaxed);
    TAIL_BYTES.store(tail, Ordering::Relaxed);
    let baseline = begin_peak();
    for _ in 0..8 {
        read().await;
    }
    let (_, allocated) = end_peak(baseline);
    TAIL_BYTES.store(0, Ordering::Relaxed);
    let copies = TAIL_ALLOCATIONS.load(Ordering::Relaxed);
    println!("indexed_reads rounds=8 tail_bytes={tail} allocated={allocated} tail_copies={copies}");
    assert_eq!(copies, 0, "index reads copied the compressed tail");
}

async fn reading_settled_text_does_not_allocate_per_timing_gap() {
    use rsi_ai_protocol::{ContentDelta, ContentStart, FinishReason, LanguageEvent};

    const FRAGMENTS: usize = 65_536;
    let mut stream = ModelAttemptBuilder::new();
    stream
        .push(
            0,
            LanguageEvent::ContentStarted {
                index: 0,
                content: ContentStart::Text,
            },
        )
        .unwrap();
    for t in 1..=FRAGMENTS {
        stream
            .push(
                t as u64,
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Text("xy".into()),
                },
            )
            .unwrap();
    }
    stream
        .push(
            FRAGMENTS as u64,
            LanguageEvent::ContentFinished { index: 0 },
        )
        .unwrap();
    stream
        .push(
            FRAGMENTS as u64,
            LanguageEvent::Finished {
                reason: FinishReason::Stop,
                replay: None,
            },
        )
        .unwrap();
    let fact = SessionFact::new(
        2,
        2,
        SessionFactBody::ModelAttemptSettled {
            turn_id: TurnId::new("turn").unwrap(),
            effect_id: EffectId::new("model").unwrap(),
            purpose: ModelEventPurpose::Conversation,
            attempt: stream.finish(true).unwrap(),
        },
    )
    .unwrap();

    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("packed");
    let id = header.session_id().clone();
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 0,
            header: Some(header),
            facts: vec![test_fact("turn").into(), fact.clone().into()],
        })
        .await
        .unwrap();

    let before = begin_peak();
    let calls = ALLOCATIONS.load(Ordering::Relaxed);
    let page = store
        .read_facts(&id, 1, 1, MAXIMUM_STORE_FACT_PAGE_BYTES)
        .await
        .unwrap();
    let calls = ALLOCATIONS.load(Ordering::Relaxed) - calls;
    let (peak, allocated) = end_peak(before);
    println!(
        "packed_read fragments={FRAGMENTS} allocations={calls} peak={peak} allocated={allocated}"
    );
    assert!(
        page.facts[0] == fact,
        "settled attempt changed during replay"
    );
    assert!(calls < FRAGMENTS - 1, "one allocation per timing gap");
}

async fn isolated_facts_share_one_compressed_write() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("isolated-batch");
    let id = header.session_id().clone();
    let batch = AppendBatch {
        session_id: id.clone(),
        expected_seq: 0,
        header: Some(header),
        facts: (1..=16)
            .map(|seq| {
                let fact = text_fact(&format!("t-{seq}"), "x".repeat(PROMPT_BYTES));
                SessionFact::new(seq, seq, fact.into_body()).unwrap().into()
            })
            .collect(),
    };
    let raw: usize = batch.facts.iter().map(|fact| fact.encoded_len()).sum();
    let expected = batch.facts.clone();
    let before = begin_peak();
    store.append(batch).await.unwrap();
    let (peak, allocated) = end_peak(before);
    println!("isolated_append raw={raw} peak={peak} allocated={allocated}");
    assert!(
        peak < raw,
        "retained an entire uncompressed batch during sealing"
    );

    drop(store);
    SqliteStore::verify(root.path()).unwrap();
    let reopened = SqliteStore::open(root.path()).unwrap();
    let page = reopened
        .read_facts(&id, 0, expected.len(), MAXIMUM_STORE_FACT_PAGE_BYTES)
        .await
        .unwrap();
    assert_eq!(page.facts.len(), expected.len());
    for (fact, original) in page.facts.iter().zip(expected) {
        assert_eq!(fact, original.as_ref());
    }
}

async fn atomic_append_borrows_the_callers_prompt() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("atomic-prompt");
    let id = header.session_id().clone();
    let fact = text_fact("turn", "x".repeat(PROMPT_BYTES));
    let commit = AtomicAgentCommit {
        sessions: vec![AtomicSessionAppend {
            session_id: id.clone(),
            expected_fact_seq: 0,
            expected_control_seq: 0,
            header: Some(header),
            facts: vec![fact.into()],
            controls: vec![],
        }],
        required_active_activations: vec![],
        quiescent_descendants_of: None,
    };
    let before = PROMPT_ALLOCATIONS.load(Ordering::Relaxed);
    store.commit_agent(commit).await.unwrap();
    let copies = PROMPT_ALLOCATIONS.load(Ordering::Relaxed) - before;
    println!("atomic_append prompt_bytes={PROMPT_BYTES} exact_size_allocations={copies}");
    assert_eq!(copies, 0, "staging cloned the original prompt");
    let page = store
        .read_facts(&id, 0, 1, MAXIMUM_STORE_FACT_PAGE_BYTES)
        .await
        .unwrap();
    assert!(
        matches!(page.facts[0].body(), SessionFactBody::TurnAccepted {text, ..} if text.len() == PROMPT_BYTES)
    );
}

fn test_header(session_id: &str) -> SessionHeader {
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

fn test_fact(turn: &str) -> SessionFact {
    text_fact(turn, "hello".into())
}

fn text_fact(turn: &str, text: String) -> SessionFact {
    SessionFact::new(
        1,
        1,
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: TurnId::new(turn).unwrap(),
            text,
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
    )
    .unwrap()
}

fn begin_peak() -> (usize, usize) {
    let baseline = LIVE.load(Ordering::Relaxed);
    PEAK.store(baseline, Ordering::Relaxed);
    (baseline, ALLOCATED.load(Ordering::Relaxed))
}
fn end_peak(before: (usize, usize)) -> (usize, usize) {
    (
        PEAK.load(Ordering::Relaxed).saturating_sub(before.0),
        ALLOCATED.load(Ordering::Relaxed) - before.1,
    )
}
#[expect(
    clippy::too_many_lines,
    reason = "fixed canonical history and varying corrupt index rows share one isolated allocator window"
)]
async fn excessive_ready_rows_do_not_grow_aggregate_peak() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let header = test_header("excess-ready");
    let id = header.session_id().clone();
    store
        .append(AppendBatch {
            session_id: id.clone(),
            expected_seq: 0,
            header: Some(header),
            facts: vec![test_fact("turn-1").into()],
        })
        .await
        .unwrap();
    let mut controls = vec![];
    for seq in (1..=500).step_by(2) {
        let message_id = MessageId::new(format!("message-{seq}")).unwrap();
        controls.push(
            AgentControlRecord::new(
                seq,
                seq,
                AgentControlRecordBody::MessageAccepted {
                    message: AgentMessage {
                        message_id: message_id.clone(),
                        source: AgentMessageSource::Human { attribution: None },
                        content: vec![AgentMessageContent::Text {
                            text: "bounded".into(),
                        }],
                        options: MessageOptions::default(),
                    },
                    delivery: MessageDelivery::NextTurn,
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
    let mut online = vec![];
    let mut offline = vec![];
    for count in [1, 125, 250] {
        let database = rusqlite::Connection::open(root.path().join("sessions.sqlite3")).unwrap();
        database
            .execute_batch("PRAGMA foreign_keys=OFF; DELETE FROM store_records WHERE substr(record_key, 1, 3) = 'pm:'")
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
                rusqlite::params![id.as_str(), count],
            )
            .unwrap();
        drop(database);
        let store = SqliteStore::open(root.path()).unwrap();
        // Canonical pages do not depend on the ready-message index. Its owning
        // mailbox read must still reject corrupt rows before retaining them.
        assert_eq!(
            store
                .read_facts(&id, 0, 1, MAXIMUM_STORE_FACT_PAGE_BYTES)
                .await
                .unwrap()
                .facts
                .len(),
            1
        );
        let before = begin_peak();
        assert!(matches!(
            store.read_agent_mailbox(&id, MailboxRead::All).await,
            Err(StoreError::Corrupt(_))
        ));
        let measured = end_peak(before);
        online.push(measured.0);
        drop(store);
        let before = begin_peak();
        let checked = SqliteStore::verify(root.path());
        assert!(
            matches!(checked, Err(StoreError::Corrupt(_))),
            "offline index check with {count} ready rows returned {checked:?}"
        );
        let audited = end_peak(before);
        offline.push(audited.0);
        println!(
            "ready_rows={count} online_peak={} online_allocated={} offline_peak={} offline_allocated={}",
            measured.0, measured.1, audited.0, audited.1
        );
    }
    for peaks in [online, offline] {
        assert!(
            peaks.iter().max().unwrap() - peaks.iter().min().unwrap() <= 8192,
            "peak Rust retention grew with excessive short index rows: {peaks:?}"
        );
    }
}
