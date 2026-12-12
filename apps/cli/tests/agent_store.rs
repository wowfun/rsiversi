#![cfg(unix)]

use rsi_agent_session_protocol::{
    AgentPresetId, FrozenAgentSettings, SessionFact, SessionFactBody, SessionHeader, SessionId,
    TurnId,
};
use rsi_agent_store_protocol::{
    AppendBatch, MAXIMUM_STORE_FACT_PAGE_BYTES, SessionStore, StoreMaintenance as _,
};
use rsi_agent_store_sqlite::SqliteStore;
use rsi_ai_protocol::ModelRef;
use rsi_sandbox::SandboxMode;
use serde_json::Value;
use std::process::Command;

#[test]
fn built_binary_verifies_an_explicit_existing_store_without_booting_plugins() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("agent");
    drop(SqliteStore::open(&root).unwrap());

    let output = Command::new(env!("CARGO_BIN_EXE_rsi"))
        .args([
            "agent-store",
            "verify",
            "--root",
            root.to_str().unwrap(),
            "--output",
            "json",
        ])
        .output()
        .unwrap();

    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["type"], "agent_store_verify");
    assert_eq!(value["status"], "ok");
    assert_eq!(value["root"], root.to_str().unwrap());
}

#[test]
fn built_binary_verify_does_not_create_a_missing_store() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("missing-agent");

    let output = Command::new(env!("CARGO_BIN_EXE_rsi"))
        .args(["agent-store", "verify", "--root", root.to_str().unwrap()])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("Agent Store verification failed")
    );
    assert!(!root.exists());
}

#[test]
fn built_binary_verify_rejects_a_snapshot_with_an_uncheckpointed_wal() {
    let live = tempfile::tempdir().unwrap();
    drop(SqliteStore::open(live.path()).unwrap());
    let store = SqliteStore::open(live.path()).unwrap();
    let session_id = SessionId::new("session-cli-wal").unwrap();
    let turn_id = TurnId::new("turn-cli-wal").unwrap();
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(
            store.append(AppendBatch {
                session_id: session_id.clone(),
                expected_seq: 0,
                header: Some(
                    SessionHeader::new_local(
                        session_id,
                        1,
                        "/workspace",
                        AgentPresetId::new("cli-wal-agent").unwrap(),
                        FrozenAgentSettings::new(
                            "cli-wal",
                            "system",
                            ModelRef::new("deployment", "model").unwrap(),
                            SandboxMode::WorkspaceWrite,
                            false,
                        )
                        .unwrap(),
                    )
                    .unwrap(),
                ),
                facts: (vec![
                    SessionFact::new(
                        1,
                        1,
                        SessionFactBody::TurnAccepted {
                            reasoning_effort: None,
                            turn_id,
                            text: "hello".into(),
                            model: None,
                            sandbox: SandboxMode::WorkspaceWrite,
                            require_approval: false,
                        },
                    )
                    .unwrap(),
                ])
                .into_iter()
                .map(Into::into)
                .collect(),
            }),
        )
        .unwrap();
    assert!(
        std::fs::metadata(live.path().join("sessions.sqlite3-wal"))
            .unwrap()
            .len()
            > 0
    );

    let snapshot = tempfile::tempdir().unwrap();
    for name in ["sessions.sqlite3", "sessions.sqlite3-wal", ".writer.lock"] {
        std::fs::copy(live.path().join(name), snapshot.path().join(name)).unwrap();
    }
    let output = Command::new(env!("CARGO_BIN_EXE_rsi"))
        .args([
            "agent-store",
            "verify",
            "--root",
            snapshot.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("nonempty WAL"), "{stderr}");
    assert!(stderr.contains("cleanly closed"), "{stderr}");
    drop(store);
}

#[test]
fn built_binary_compact_reports_envelope_and_preserves_a_verifiable_store() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("agent");
    let store = SqliteStore::open(&root).unwrap();
    let id = SessionId::new("compact-preserved").unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime
        .block_on(
            store.append(AppendBatch {
                session_id: id.clone(),
                expected_seq: 0,
                header: Some(
                    SessionHeader::new_local(
                        id.clone(),
                        1,
                        "/workspace",
                        AgentPresetId::new("test").unwrap(),
                        FrozenAgentSettings::new(
                            "test",
                            "system",
                            ModelRef::new("test", "test").unwrap(),
                            SandboxMode::ReadOnly,
                            false,
                        )
                        .unwrap(),
                    )
                    .unwrap(),
                ),
                facts: vec![
                    SessionFact::new(
                        1,
                        1,
                        SessionFactBody::TurnAccepted {
                            turn_id: TurnId::new("retained-turn").unwrap(),
                            text: "preserve this canonical fact".into(),
                            model: None,
                            reasoning_effort: None,
                            sandbox: SandboxMode::ReadOnly,
                            require_approval: false,
                        },
                    )
                    .unwrap()
                    .into(),
                ],
            }),
        )
        .unwrap();
    let before = runtime
        .block_on(store.read_facts(&id, 0, 1, MAXIMUM_STORE_FACT_PAGE_BYTES))
        .unwrap();
    drop(store);
    let output = Command::new(env!("CARGO_BIN_EXE_rsi"))
        .args([
            "agent-store",
            "compact",
            "--root",
            root.to_str().unwrap(),
            "--output",
            "json",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["version"], 1);
    assert_eq!(value["type"], "agent_store_compact");
    assert_eq!(value["status"], "ok");
    assert_eq!(value["root"], root.to_str().unwrap());
    assert!(value["after_bytes"].as_u64().unwrap() <= value["before_bytes"].as_u64().unwrap());
    SqliteStore::verify(&root).unwrap();
    let store = SqliteStore::open(&root).unwrap();
    assert_eq!(
        runtime
            .block_on(store.read_facts(&id, 0, 1, MAXIMUM_STORE_FACT_PAGE_BYTES))
            .unwrap(),
        before
    );
}
#[tokio::test]
async fn built_binary_compact_refuses_missing_locked_and_retiring_stores() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("agent");
    let compact = || {
        Command::new(env!("CARGO_BIN_EXE_rsi"))
            .args(["agent-store", "compact", "--root", root.to_str().unwrap()])
            .output()
            .unwrap()
    };
    let absent = compact();
    assert_eq!(absent.status.code(), Some(2));
    assert!(!root.exists());
    let store = SqliteStore::open(&root).unwrap();
    let locked = compact();
    assert_eq!(locked.status.code(), Some(2));
    drop(store);
    let empty = compact();
    assert!(empty.status.success(), "{empty:?}");
    assert!(!root.join("sessions.sqlite3").exists());
    let (store, _) = SqliteStore::reset_and_open(&root).unwrap();
    drop(store.put_cas(b"retiring".as_slice().into()).await.unwrap());
    let target = store.preview_cas_gc(1).await.unwrap().remove(0);
    drop(store);
    // Simulate a crash between the durable retirement and the filesystem removal.
    let deletion = serde_json::json!({
        "sha": target.object.sha256, "len": target.object.byte_len,
        "gen": target.generation, "st": "deleting"
    });
    let connection = rusqlite::Connection::open(root.join("sessions.sqlite3")).unwrap();
    connection
        .execute(
            "INSERT INTO store_records(record_key,payload) VALUES('cd:pending',?1)",
            [deletion.to_string()],
        )
        .unwrap();
    drop(connection);
    let pending = compact();
    assert_eq!(pending.status.code(), Some(2));
    assert!(
        String::from_utf8(pending.stderr)
            .unwrap()
            .contains("pending retirements")
    );
}
