#![allow(clippy::cast_precision_loss)] // Benchmark reports convert integral nanoseconds to f64.

use rsi_agent_session_protocol::{
    ActivationId, AgentControlRecord, AgentControlRecordBody, AgentPresetId, EffectId,
    FrozenAgentSettings, SessionFact, SessionFactBody, SessionHeader, SessionId, TurnId,
    TurnOutcome,
};
use rsi_agent_store_protocol::{AppendBatch, AtomicAgentCommit, AtomicSessionAppend, SessionStore};
use rsi_agent_store_sqlite::SqliteStore;
use rsi_ai_protocol::ModelRef;
use rsi_sandbox::SandboxMode;
#[cfg(feature = "test-support")]
use std::future::Future;
use std::hint::black_box;
use std::path::Path;
use std::time::{Duration, Instant};

const SAMPLES: usize = 100;

#[derive(Clone, Copy, Debug)]
enum Shape {
    LongOpen,
    MixedSessions,
}

fn main() {
    // `cargo test --all-targets` compiles harness-free benches in the test profile. Measurements
    // are intentionally release-only and have no pass/fail timing threshold.
    if cfg!(debug_assertions) {
        println!("store_scaling: skipped outside an optimized cargo bench build");
        return;
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("benchmark runtime");
    runtime.block_on(run());
}

async fn run() {
    let rust = std::process::Command::new("rustc")
        .arg("--version")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map_or_else(
            || "unknown".to_owned(),
            |output| String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        );
    println!("rust={rust} sqlite={}", rusqlite::version());
    if std::env::var_os("RSI_STORE_BENCH_LIVE_ONLY").is_some() {
        benchmark_live_appends().await;
        return;
    }
    if std::env::var_os("RSI_STORE_BENCH_SEAL_ONLY").is_some() {
        for count in [45, 144] {
            benchmark_sealing(count).await;
        }
        return;
    }
    let counts = std::env::var("RSI_STORE_BENCH_COUNTS").ok().map_or_else(
        || vec![1_000, 10_000, 100_000],
        |value| parse_counts(&value),
    );
    let include_million = std::env::var_os("RSI_STORE_BENCH_INCLUDE_MILLION").is_some();
    let large_payload = std::env::var_os("RSI_STORE_BENCH_LARGE_PAYLOAD").is_some();
    let mut counts = counts;
    if include_million && !counts.contains(&1_000_000) {
        counts.push(1_000_000);
    }

    #[cfg(feature = "test-support")]
    {
        if std::env::var_os("RSI_STORE_BENCH_COLD_MIXED_ONLY").is_some() {
            for count in counts {
                benchmark_cold_mixed(count).await;
            }
            return;
        }
        if std::env::var_os("RSI_STORE_BENCH_ACTIVITY_ONLY").is_some() {
            benchmark_activity_batches().await;
            return;
        }
        benchmark_cas_publication().await;
        if std::env::var_os("RSI_STORE_BENCH_CAS_ONLY").is_some() {
            return;
        }
        if std::env::var_os("RSI_STORE_BENCH_SKIP_MIXED").is_none() {
            benchmark_mixed_lanes().await;
            if std::env::var_os("RSI_STORE_BENCH_MIXED_ONLY").is_some() {
                return;
            }
        }
    }
    for sessions in [128, 256, 512] {
        benchmark_metadata(sessions).await;
    }
    for sessions in [257, 512] {
        benchmark_operational_working_set(sessions).await;
    }
    for controls in [1_000, 10_000, 50_000] {
        benchmark_control_history(controls).await;
    }
    for fact_count in counts {
        for payload_bytes in [256, 16 * 1024] {
            if payload_bytes > 256 && fact_count > 10_000 && !large_payload {
                println!(
                    "case facts={fact_count} payload={payload_bytes}: skipped; set \
                     RSI_STORE_BENCH_LARGE_PAYLOAD=1 for the large disk matrix"
                );
                continue;
            }
            for shape in [Shape::LongOpen, Shape::MixedSessions] {
                benchmark_case(fact_count, payload_bytes, shape).await;
            }
        }
    }
}

fn parse_counts(value: &str) -> Vec<usize> {
    let counts = value
        .split(',')
        .map(|part| part.trim().parse::<usize>().expect("positive fact count"))
        .filter(|count| *count >= 2)
        .collect::<Vec<_>>();
    assert!(!counts.is_empty(), "at least one benchmark count");
    counts
}

fn completed_turn(
    session_id: SessionId,
    seq: u64,
    control: u64,
    sample: usize,
) -> AtomicAgentCommit {
    let turn = TurnId::new(format!("mixed-{sample}")).unwrap();
    let accepted = SessionFact::new(
        seq,
        seq,
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: turn.clone(),
            text: "mixed write".into(),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
    )
    .unwrap();
    let terminal = SessionFact::new(
        seq + 1,
        seq + 1,
        SessionFactBody::TurnTerminal {
            turn_id: turn.clone(),
            outcome: TurnOutcome::Completed,
            result: None,
        },
    )
    .unwrap();
    let marker = AgentControlRecord::new(
        control,
        terminal.timestamp_ms(),
        AgentControlRecordBody::TurnBoundaryRecorded {
            turn_id: turn,
            terminal_fact_seq: terminal.seq(),
        },
    )
    .unwrap();
    AtomicAgentCommit {
        sessions: vec![AtomicSessionAppend {
            session_id,
            expected_fact_seq: seq - 1,
            expected_control_seq: control - 1,
            header: None,
            facts: vec![accepted.into(), terminal.into()],
            controls: vec![marker],
        }],
        required_active_activations: Vec::new(),
        quiescent_descendants_of: None,
    }
}

async fn benchmark_live_appends() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    append_session(&store, 0, 45, 4096, true).await;
    let session = SessionId::new("session-000").unwrap();
    let mut writes = Vec::with_capacity(SAMPLES);
    for sample in 0..SAMPLES {
        let offset = u64::try_from(sample).unwrap();
        let commit = completed_turn(session.clone(), 46 + offset * 2, 2 + offset, sample);
        let start = Instant::now();
        store.commit_agent(commit).await.unwrap();
        writes.push(start.elapsed());
    }
    drop(store);
    verify_after_settlement(root.path()).await;
    report("live_append", &writes);
}

async fn benchmark_sealing(count: usize) {
    use rsi_agent_store_sqlite::store_footprint;
    let mut writes = Vec::with_capacity(SAMPLES);
    let mut seals = Vec::with_capacity(SAMPLES);
    for index in 0..SAMPLES {
        let root = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(root.path()).unwrap();
        writes.push(timed_async(append_session(&store, 0, count, 4096, true)).await);
        drop(store);
        verify_after_settlement(root.path()).await;
        let before = store_footprint(root.path()).unwrap();
        seals.push(timed(|| {
            SqliteStore::compact(root.path()).unwrap();
        }));
        let after = store_footprint(root.path()).unwrap();
        assert_eq!(before.log_bytes > 0, count == 144);
        assert!(after.log_bytes > 0);
        if index == 0 {
            println!(
                "seal facts={count} payload=4096 before={} sealed_before={} after={} sealed_after={}",
                before.total_bytes, before.log_bytes, after.total_bytes, after.log_bytes
            );
        }
    }
    report("append", &writes);
    report("compact", &seals);
}

async fn benchmark_case(fact_count: usize, payload_bytes: usize, shape: Shape) {
    let root = tempfile::tempdir().expect("benchmark root");
    populate(root.path(), fact_count, payload_bytes, shape).await;
    let footprint = rsi_agent_store_sqlite::store_footprint(root.path()).expect("store footprint");
    let db_bytes = footprint.db_bytes;
    let wal_bytes = footprint.wal_bytes;
    let session = SessionId::new("session-000").unwrap();

    let fast_open = sample(SAMPLES, || {
        let store = SqliteStore::open(root.path()).expect("fast open");
        black_box(&store);
        drop(store);
    });
    let mut first_validation = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let store = open_after_settlement(root.path()).await;
        first_validation.push(
            timed_async(async {
                store
                    .validate_session(&session)
                    .await
                    .expect("first validation");
            })
            .await,
        );
    }
    let mut verify = Vec::with_capacity(3);
    for _ in 0..3 {
        verify.push(verify_after_settlement(root.path()).await);
    }

    let copied = tempfile::tempdir().expect("copied benchmark root");
    let copied_footprint = copy_after_settlement(root.path(), copied.path()).await;
    let cold_open = timed(|| drop(SqliteStore::open(copied.path()).expect("copied open")));
    let copied_store = SqliteStore::open(copied.path()).expect("copied validation open");
    let cold_validation = timed_async(async {
        copied_store
            .validate_session(&session)
            .await
            .expect("copied first validation");
    })
    .await;
    drop(copied_store);
    let cold_verify = verify_after_settlement(copied.path()).await;

    println!(
        "case facts={fact_count} payload={payload_bytes} shape={shape:?} db_bytes={db_bytes} \
         wal_bytes={wal_bytes} log_bytes={} ckpt_bytes={} cas_bytes={} total_bytes={} \
         backup_total_bytes={}",
        footprint.log_bytes,
        footprint.ckpt_bytes,
        footprint.cas_bytes,
        footprint.total_bytes,
        copied_footprint.total_bytes,
    );
    report("warm_fast_open", &fast_open);
    report("warm_first_session_validation", &first_validation);
    report("warm_full_verify", &verify);
    println!(
        "cold_new_inode open_ns={} first_validation_ns={} verify_ns={}",
        cold_open.as_nanos(),
        cold_validation.as_nanos(),
        cold_verify.as_nanos()
    );
}

async fn populate(root: &Path, fact_count: usize, payload_bytes: usize, shape: Shape) {
    let store = SqliteStore::open(root).expect("populate open");
    let sessions = match shape {
        Shape::LongOpen => 1,
        Shape::MixedSessions => 32.min(fact_count / 2),
    };
    let base = fact_count / sessions;
    let remainder = fact_count % sessions;
    for index in 0..sessions {
        let count = base + usize::from(index < remainder);
        let closed = matches!(shape, Shape::MixedSessions) && index % 2 == 0;
        append_session(&store, index, count, payload_bytes, closed).await;
    }
    drop(store);
}

async fn append_session(
    store: &SqliteStore,
    index: usize,
    fact_count: usize,
    payload_bytes: usize,
    closed: bool,
) {
    let session = SessionId::new(format!("session-{index:03}")).unwrap();
    let turn = TurnId::new(format!("turn-{index:03}")).unwrap();
    let payload = "x".repeat(payload_bytes);
    let mut next_seq = 1_u64;
    let mut remaining = fact_count;
    let mut first = true;
    while remaining != 0 {
        let batch_len = remaining.min(rsi_agent_store_protocol::MAXIMUM_STORE_BATCH_FACTS);
        let mut facts = Vec::with_capacity(batch_len);
        for _ in 0..batch_len {
            let terminal = closed && remaining == 1;
            let body = if next_seq == 1 {
                SessionFactBody::TurnAccepted {
                    reasoning_effort: None,
                    turn_id: turn.clone(),
                    text: "benchmark".to_owned(),
                    model: None,
                    sandbox: SandboxMode::WorkspaceWrite,
                    require_approval: false,
                }
            } else if terminal {
                SessionFactBody::TurnTerminal {
                    turn_id: turn.clone(),
                    outcome: TurnOutcome::Completed,
                    result: None,
                }
            } else {
                SessionFactBody::ModelAttemptSettled {
                    purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
                    turn_id: turn.clone(),
                    effect_id: EffectId::new(format!("model-{next_seq}")).unwrap(),
                    attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
                        [
                            rsi_ai_protocol::LanguageEvent::ContentStarted {
                                index: 0,
                                content: rsi_ai_protocol::ContentStart::Text,
                            },
                            rsi_ai_protocol::LanguageEvent::ContentDelta {
                                index: 0,
                                delta: rsi_ai_protocol::ContentDelta::Text(payload.clone()),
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
                }
            };
            facts.push(SessionFact::new(next_seq, next_seq, body).unwrap());
            next_seq += 1;
            remaining -= 1;
        }
        rsi_agent_testkit::append_history_fixture(
            store,
            AppendBatch {
                session_id: session.clone(),
                expected_seq: next_seq - 1 - u64::try_from(facts.len()).unwrap(),
                header: first.then(|| header(session.clone())),
                facts: (facts).into_iter().map(Into::into).collect(),
            },
        )
        .await
        .expect("populate append");
        first = false;
    }
}

fn header(session_id: SessionId) -> SessionHeader {
    SessionHeader::new_local(
        session_id,
        1,
        "/workspace",
        AgentPresetId::new("benchmark-agent").unwrap(),
        FrozenAgentSettings::new(
            "benchmark",
            "system",
            ModelRef::new("deployment", "model").unwrap(),
            SandboxMode::WorkspaceWrite,
            false,
        )
        .unwrap(),
    )
    .unwrap()
}

fn timed(operation: impl FnOnce()) -> Duration {
    let started = Instant::now();
    operation();
    started.elapsed()
}

async fn timed_async(operation: impl Future<Output = ()>) -> Duration {
    let started = Instant::now();
    operation.await;
    started.elapsed()
}

fn sample(mut count: usize, mut operation: impl FnMut()) -> Vec<Duration> {
    let mut samples = Vec::with_capacity(count);
    while count != 0 {
        samples.push(timed(&mut operation));
        count -= 1;
    }
    samples
}

fn report(label: &str, samples: &[Duration]) {
    if samples.is_empty() {
        println!("{label} samples=0");
        return;
    }
    let mut nanos = samples.iter().map(Duration::as_nanos).collect::<Vec<_>>();
    nanos.sort_unstable();
    let median = nanos[(nanos.len() - 1) / 2];
    if samples.len() < 100 {
        println!(
            "{label} samples={} min_ns={} median_ns={} max_ns={}",
            samples.len(),
            nanos[0],
            median,
            nanos[nanos.len() - 1]
        );
        return;
    }
    let p95 = nanos[nanos.len().saturating_mul(95).div_ceil(100) - 1];
    println!(
        "{label} min_ns={} median_ns={} p95_ns={}",
        nanos[0], median, p95
    );
}

#[allow(clippy::too_many_lines)] // One report-only matrix keeps setup and its compared operations together.
async fn benchmark_metadata(sessions: usize) {
    assert!(
        sessions >= SAMPLES,
        "each validation and mixed sample needs a fresh session"
    );
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    for index in 0..sessions {
        append_session(&store, index, 16, 256, true).await;
    }
    drop(store);
    let mut cold_headers = Vec::new();
    let id = SessionId::new("session-000").unwrap();
    for _ in 0..SAMPLES {
        let store = SqliteStore::open(root.path()).unwrap();
        cold_headers.push(
            timed_async(async {
                black_box(store.header(&id).await.unwrap());
            })
            .await,
        );
    }
    let store = SqliteStore::open(root.path()).unwrap();
    let mut warm_catalog = Vec::new();
    let mut first_validation = Vec::new();
    let mut snapshots = Vec::new();
    let mut mixed = Vec::new();
    let mut snapshot_calls = 0;
    for sample in 0..SAMPLES {
        warm_catalog.push(
            timed_async(async {
                let mut after = None;
                loop {
                    let page = store
                        .list_recent_sessions(
                            &rsi_agent_store_protocol::ExecutionLocations::all(),
                            after.as_ref(),
                            256,
                            None,
                        )
                        .await
                        .unwrap();
                    if !page.has_more {
                        break;
                    }
                    after = page
                        .sessions
                        .last()
                        .map(rsi_agent_store_protocol::StoreRecentSession::cursor);
                }
            })
            .await,
        );
        let validation_id = SessionId::new(format!("session-{sample:03}")).unwrap();
        first_validation.push(
            timed_async(async {
                store.validate_session(&validation_id).await.unwrap();
            })
            .await,
        );
        snapshots.push(
            timed_async(async {
                black_box(store.read_agent_subtree_snapshot(&id).await.unwrap());
            })
            .await,
        );
        snapshot_calls += 1;
    }
    for sample in 0..SAMPLES {
        let write_id = SessionId::new(format!("session-{sample:03}")).unwrap();
        mixed.push(
            timed_async(async {
                let commit = completed_turn(write_id, 17, 2, sample);
                let locations = rsi_agent_store_protocol::ExecutionLocations::all();
                let (read, write) = tokio::join!(
                    store.list_recent_sessions(&locations, None, 256, None),
                    store.commit_agent(commit)
                );
                black_box(read.unwrap());
                write.unwrap();
            })
            .await,
        );
    }
    println!(
        "metadata_case sessions={sessions} initial_facts_per_session=16 samples={SAMPLES} control_snapshot_calls={snapshot_calls}"
    );
    report("reopened_header", &cold_headers);
    report("warm_complete_recent_catalog", &warm_catalog);
    report("first_session_validation", &first_validation);
    report("one_call_control_subtree_snapshot", &snapshots);
    report("mixed_recent_read_and_append", &mixed);
}

async fn benchmark_operational_working_set(sessions: usize) {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    for index in 0..sessions {
        append_session(&store, index, 2, 256, true).await;
    }
    drop(store);
    let store = SqliteStore::open(root.path()).unwrap();
    #[cfg(feature = "test-support")]
    store.begin_store_measurements();
    let mut durations = Vec::new();
    let mut returned = 0;
    for _ in 0..3 {
        for index in 0..sessions {
            let id = SessionId::new(format!("session-{index:03}")).unwrap();
            durations.push(
                timed_async(async {
                    let page = store
                        .read_facts(
                            &id,
                            0,
                            1,
                            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                        )
                        .await
                        .unwrap();
                    returned += page.facts.len();
                    black_box(page);
                })
                .await,
            );
        }
    }
    println!(
        "operational_case sessions={sessions} cycles=3 fact_page_calls={} returned_facts={returned}",
        durations.len()
    );
    report("operational_one_fact_page", &durations);
    #[cfg(feature = "test-support")]
    println!(
        "cold_metrics={}",
        serde_json::to_string(&store.cold_validation_metrics()).unwrap()
    );
    #[cfg(feature = "test-support")]
    save_measurements(
        &format!("working-set-{sessions}"),
        &store.take_store_measurements(),
    );
}

#[allow(clippy::too_many_lines)] // Report setup, fixed-page workload, and concurrent sampling together.
async fn benchmark_control_history(count: u64) {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    append_session(&store, 0, 2, 256, true).await;
    append_session(&store, 1, 2, 256, true).await;
    let cold = SessionId::new("session-000").unwrap();
    let warm = SessionId::new("session-001").unwrap();
    for start in (0..count).step_by(500) {
        let mut controls = Vec::new();
        for offset in (0..500).step_by(2) {
            let sequence = start + offset + 2;
            let activation_id = ActivationId::new(format!("activation-{sequence}")).unwrap();
            controls.push(
                AgentControlRecord::new(
                    sequence,
                    sequence,
                    AgentControlRecordBody::ActivationStarted {
                        activation_id: activation_id.clone(),
                        parent_session_id: None,
                        root_session_id: cold.clone(),
                        path: rsi_agent_session_protocol::AgentPath::root(),
                    },
                )
                .unwrap(),
            );
            controls.push(
                AgentControlRecord::new(
                    sequence + 1,
                    sequence + 1,
                    AgentControlRecordBody::ActivationSettled {
                        activation_id,
                        outcome: rsi_agent_session_protocol::ActivationOutcome::Completed {
                            result: None,
                        },
                    },
                )
                .unwrap(),
            );
        }
        store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: cold.clone(),
                    expected_fact_seq: 2,
                    expected_control_seq: start + 1,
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
    SqliteStore::verify(root.path()).unwrap();
    let mut cold_pages = Vec::new();
    let mut warm_pages = Vec::new();
    let mut concurrent_headers = Vec::new();
    let mut concurrent_facts = Vec::new();
    let mut returned = 0;
    for _ in 0..20 {
        let store = SqliteStore::open(root.path()).unwrap();
        store.validate_session(&warm).await.unwrap();
        let worker = store.clone();
        let candidate = cold.clone();
        let job = tokio::spawn(async move {
            let started = Instant::now();
            let page = worker
                .read_facts(
                    &candidate,
                    0,
                    1,
                    rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                )
                .await
                .unwrap();
            (started.elapsed(), page.facts.len())
        });
        // This samples overlap, not a deterministic synchronization assertion.
        tokio::time::sleep(Duration::from_millis(1)).await;
        while !job.is_finished() {
            concurrent_headers.push(
                timed_async(async {
                    black_box(store.header(&warm).await.unwrap());
                })
                .await,
            );
            concurrent_facts.push(
                timed_async(async {
                    black_box(
                        store
                            .read_facts(
                                &warm,
                                0,
                                1,
                                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                            )
                            .await
                            .unwrap(),
                    );
                })
                .await,
            );
        }
        let (elapsed, count) = job.await.unwrap();
        cold_pages.push(elapsed);
        returned += count;
        warm_pages.push(
            timed_async(async {
                black_box(
                    store
                        .read_facts(
                            &cold,
                            0,
                            1,
                            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                        )
                        .await
                        .unwrap(),
                );
            })
            .await,
        );
    }
    println!(
        "control_case business_controls={count} terminal_markers=1 cold_page_calls={} returned_facts={returned} warm_header_calls={}",
        cold_pages.len(),
        concurrent_headers.len()
    );
    report("cold_control_one_fact_page", &cold_pages);
    report("warm_control_one_fact_page", &warm_pages);
    if !concurrent_headers.is_empty() {
        report("concurrent_warm_header", &concurrent_headers);
        report("concurrent_warm_fact_page", &concurrent_facts);
    }
}

#[cfg(feature = "test-support")]
fn save_measurements(
    case: &str,
    samples: &rsi_agent_store_sqlite::test_support::StoreMeasurements,
) {
    for (lane, values) in [
        ("reader", &samples.reader),
        ("writer", &samples.writer),
        ("validation", &samples.validation),
        ("cas", &samples.cas),
    ] {
        let admission = values
            .iter()
            .map(|value| Duration::from_nanos(u64::try_from(value.admission_ns).unwrap()))
            .collect::<Vec<_>>();
        let worker = values
            .iter()
            .map(|value| Duration::from_nanos(u64::try_from(value.worker_ns).unwrap()))
            .collect::<Vec<_>>();
        let scheduling = values
            .iter()
            .map(|value| Duration::from_nanos(u64::try_from(value.scheduling_ns).unwrap()))
            .collect::<Vec<_>>();
        report(&format!("{case}.{lane}.admission"), &admission);
        report(&format!("{case}.{lane}.scheduling"), &scheduling);
        report(&format!("{case}.{lane}.worker"), &worker);
    }
    if let Some(root) = std::env::var_os("RSI_STORE_BENCH_EVIDENCE") {
        let root = std::path::PathBuf::from(root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join(format!("{case}.json")),
            serde_json::to_vec_pretty(&samples).unwrap(),
        )
        .unwrap();
    }
}

#[cfg(feature = "test-support")]
async fn benchmark_cold_mixed(facts: usize) {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    append_session(&store, 0, facts, 256, false).await;
    for index in 1..=101 {
        append_session(&store, index, 2, 256, false).await;
    }
    drop(store);
    let store = open_after_settlement(root.path()).await;
    let large = SessionId::new("session-000").unwrap();
    let warm = SessionId::new("session-001").unwrap();
    store.validate_session(&warm).await.unwrap();
    store.begin_store_measurements();
    let (entered, release) = store.pause_next_validation();
    let large_read = tokio::spawn({
        let store = store.clone();
        let large = large.clone();
        async move { store.validate_session(&large).await }
    });
    entered.await.unwrap();
    let arranged = Instant::now();
    let mut cold = Vec::new();
    for index in 2..=101 {
        let store = store.clone();
        cold.push(tokio::spawn(async move {
            store
                .read_facts(
                    &SessionId::new(format!("session-{index:03}")).unwrap(),
                    0,
                    1,
                    4096,
                )
                .await
        }));
    }
    let fork = tokio::spawn({
        let store = store.clone();
        let large = large.clone();
        async move {
            store
                .resolve_fork_boundary(
                    &large,
                    &rsi_agent_session_protocol::ForkPoint::before(
                        &TurnId::new("turn-000").unwrap(),
                    ),
                    rsi_agent_session_protocol::ForkTurnSelection::All,
                )
                .await
        }
    });
    let mut abandoned = Box::pin(store.validate_session(&large));
    std::future::poll_fn(|cx| {
        assert!(abandoned.as_mut().poll(cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    drop(abandoned);
    // The first validation sample includes this explicitly reported arrangement delay.
    let barrier_ns = arranged.elapsed().as_nanos();
    drop(release);
    let warm_reads = async {
        for _ in 0..SAMPLES {
            black_box(store.read_facts(&warm, 0, 1, 4096).await.unwrap());
        }
    };
    let writes = async {
        for index in 1000..1100 {
            append_session(&store, index, 2, 256, true).await;
        }
    };
    tokio::join!(warm_reads, writes);
    large_read.await.unwrap().unwrap();
    fork.await.unwrap().unwrap();
    for read in cold {
        read.await.unwrap().unwrap();
    }
    let metrics = store.cold_validation_metrics();
    let case = format!("cold-mixed-{facts}");
    println!(
        "case={case} barrier_hold_ns={barrier_ns} cold_metrics={}",
        serde_json::to_string(&metrics).unwrap()
    );
    save_measurements(&case, &store.take_store_measurements());
    if let Some(evidence) = std::env::var_os("RSI_STORE_BENCH_EVIDENCE") {
        std::fs::write(
            std::path::Path::new(&evidence).join(format!("{case}-cold.json")),
            serde_json::to_vec_pretty(&metrics).unwrap(),
        )
        .unwrap();
    }
}

#[cfg(feature = "test-support")]
async fn benchmark_activity_batches() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    let ids = (0..128)
        .map(|index| SessionId::new(format!("session-{index:03}")).unwrap())
        .collect::<Vec<_>>();
    for index in 0..128 {
        append_session(&store, index, 2, 256, true).await;
    }
    for id in &ids {
        store.validate_session(id).await.unwrap();
    }
    // Compare the former per-Session algorithm with batching on the same warm fixture.
    // This is a report, never a wall-clock admission gate.
    for batched in [false, true] {
        store.begin_store_measurements();
        let mut elapsed = Vec::new();
        for _ in 0..12 {
            elapsed.push(
                timed_async(async {
                    if batched {
                        black_box(store.session_access(&ids).await.unwrap());
                        for batch in ids.chunks(64) {
                            black_box(store.session_activity_cuts(batch).await.unwrap());
                        }
                    } else {
                        for id in &ids {
                            black_box(store.header(id).await.unwrap());
                        }
                        for id in &ids {
                            black_box(store.list_open_turns(id, 0, 1).await.unwrap());
                        }
                    }
                })
                .await,
            );
        }
        let case = if batched {
            "activity-batched"
        } else {
            "activity-sequential"
        };
        report(case, &elapsed);
        let measurements = store.take_store_measurements();
        println!(
            "{case} iterations=12 sessions=128 reader_operations={}",
            measurements.reader.len()
        );
        save_measurements(case, &measurements);
    }
}

#[cfg(feature = "test-support")]
async fn benchmark_cas_publication() {
    for bytes in [64, 64 * 1024, 1024 * 1024] {
        let root = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(root.path()).unwrap();
        let body: std::sync::Arc<[u8]> = vec![b'x'; bytes].into();
        store.begin_store_measurements();
        let first = timed_async(async {
            black_box(store.put_cas(body.clone()).await.unwrap());
        })
        .await;
        let mut repeats = Vec::with_capacity(SAMPLES);
        for _ in 0..SAMPLES {
            repeats.push(
                timed_async(async {
                    black_box(store.put_cas(body.clone()).await.unwrap());
                })
                .await,
            );
        }
        let case = format!("cas-publication-{bytes}");
        println!("cas_case body_bytes={bytes} first_put_calls=1 repeated_put_calls={SAMPLES}");
        report(&format!("{case}.first_call"), &[first]);
        report(&format!("{case}.repeated_call"), &repeats);
        save_measurements(&case, &store.take_store_measurements());
    }
}

#[cfg(feature = "test-support")]
#[expect(
    clippy::too_many_lines,
    reason = "Keep the three concurrent workloads and their shared measurement interval together"
)]
async fn benchmark_mixed_lanes() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();
    // Two 22 MiB text bodies approach the 64 MiB page budget after evidence
    // encoding while respecting the independent model-output bound.
    // Report encoded size rather than assuming text length equals stored length.
    append_session(&store, 0, 4, 22 * 1024 * 1024, true).await;
    append_session(&store, 1, 2, 256, false).await;
    let large = SessionId::new("session-000").unwrap();
    let small = SessionId::new("session-001").unwrap();
    store.validate_session(&large).await.unwrap();
    store.validate_session(&small).await.unwrap();
    let page = store
        .read_facts(
            &large,
            0,
            4,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    let bytes: usize = page.facts.iter().map(SessionFact::encoded_len).sum();
    drop(page);
    store.begin_store_measurements();
    let pages = async {
        for _ in 0..12 {
            black_box(
                store
                    .read_facts(
                        &large,
                        0,
                        4,
                        rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                    )
                    .await
                    .unwrap(),
            );
        }
    };
    let headers = async {
        for _ in 0..100 {
            black_box(store.header(&small).await.unwrap());
            black_box(
                store
                    .session_access(std::slice::from_ref(&small))
                    .await
                    .unwrap(),
            );
            black_box(
                store
                    .session_activity_cuts(std::slice::from_ref(&small))
                    .await
                    .unwrap(),
            );
            black_box(store.read_watermarks(&small).await.unwrap());
            tokio::task::yield_now().await;
        }
    };
    let writes = async {
        for seq in 3..103 {
            let fact = SessionFact::new(
                seq,
                seq,
                SessionFactBody::ModelAttemptSettled {
                    purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
                    turn_id: TurnId::new("turn-001").unwrap(),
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
                                    "sustained write".into(),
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
            rsi_agent_testkit::append_history_fixture(
                &store,
                AppendBatch {
                    session_id: small.clone(),
                    expected_seq: seq - 1,
                    header: None,
                    facts: vec![fact.into()],
                },
            )
            .await
            .unwrap();
        }
    };
    let started = Instant::now();
    tokio::join!(pages, headers, writes);
    println!(
        "mixed_lanes encoded_page_bytes={bytes} large_reads=12 small_read_groups=100 operations_per_group=4 writes=100 elapsed_ns={} cold_metrics={}",
        started.elapsed().as_nanos(),
        serde_json::to_string(&store.cold_validation_metrics()).unwrap()
    );
    save_measurements("mixed-lanes", &store.take_store_measurements());
}

async fn open_after_settlement(root: &Path) -> SqliteStore {
    // Result delivery can precede the proof owner's final drop. Observe the
    // actual lease instead of treating scheduler latency as storage failure.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match SqliteStore::open(root) {
            Ok(store) => return store,
            Err(rsi_agent_store_protocol::StoreError::WriterLocked)
                if Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Err(error) => panic!("benchmark reopen: {error}"),
        }
    }
}

async fn copy_after_settlement(
    src_root: &Path,
    dst_root: &Path,
) -> rsi_agent_store_sqlite::StoreFootprint {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match rsi_agent_store_sqlite::backup_closed_store(src_root, dst_root) {
            Ok(footprint) => return footprint,
            Err(rsi_agent_store_protocol::StoreError::WriterLocked)
                if Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Err(error) => panic!("benchmark closed backup: {error}"),
        }
    }
}

async fn verify_after_settlement(root: &Path) -> Duration {
    // Retry only lease retirement. Do not reopen/clean the Store to establish an
    // offline verification precondition, and exclude lease waiting from samples.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let started = Instant::now();
        match SqliteStore::verify(root) {
            Ok(()) => return started.elapsed(),
            Err(rsi_agent_store_protocol::StoreError::WriterLocked)
                if Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Err(error) => panic!("benchmark offline verification: {error}"),
        }
    }
}
