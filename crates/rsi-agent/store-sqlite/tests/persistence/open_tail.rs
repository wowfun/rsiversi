use super::*;
use rsi_agent_session_protocol::AgentControlRecordBody;
use rsi_agent_store_protocol::{AtomicAgentCommit, AtomicSessionAppend};

const SESSION: &str = "open-tail";
const BLOCK: usize = 192 * 1024;

async fn append_turn(store: &SqliteStore, history: &mut Vec<SessionFact>) {
    let seq = history.len() as u64;
    let turn_id = TurnId::new(format!("turn-{seq}")).unwrap();
    let facts = [
        SessionFact::new(
            seq + 1,
            seq + 1,
            SessionFactBody::TurnAccepted {
                turn_id: turn_id.clone(),
                text: "中".repeat(9 * 1024),
                model: None,
                reasoning_effort: None,
                sandbox: SandboxMode::WorkspaceWrite,
                require_approval: false,
            },
        )
        .unwrap(),
        SessionFact::new(
            seq + 2,
            seq + 2,
            SessionFactBody::TurnTerminal {
                turn_id: turn_id.clone(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
        )
        .unwrap(),
    ];
    store
        .commit_agent(AtomicAgentCommit {
            sessions: vec![AtomicSessionAppend {
                session_id: SessionId::new(SESSION).unwrap(),
                expected_fact_seq: seq,
                expected_control_seq: seq / 2,
                header: (seq == 0).then(|| header(SESSION)),
                facts: facts.iter().cloned().map(Into::into).collect(),
                controls: vec![
                    AgentControlRecord::new(
                        seq / 2 + 1,
                        seq + 2,
                        AgentControlRecordBody::TurnBoundaryRecorded {
                            turn_id,
                            terminal_fact_seq: seq + 2,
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
    history.extend(facts);
}

pub(super) async fn capture(store: &SqliteStore) -> Vec<SessionFact> {
    let mut history = Vec::new();
    for _ in 0..16 {
        append_turn(store, &mut history).await;
    }
    history
}

fn log_blob(root: &Path) -> Vec<u8> {
    connection(root)
        .query_row("SELECT log_blob FROM sessions", [], |r| r.get(0))
        .unwrap()
}

fn tail(log: &[u8]) -> &[u8] {
    let size = u32::from_le_bytes(log[..4].try_into().unwrap()) as usize;
    &log[4..4 + size]
}

async fn check_history(root: &Path, history: &[SessionFact]) {
    SqliteStore::verify(root).unwrap();
    let store = SqliteStore::open(root).unwrap();
    let page = store
        .read_facts(&SessionId::new(SESSION).unwrap(), 0, 64, 1 << 20)
        .await
        .unwrap();
    assert!(page.caught_up());
    assert_eq!(page.facts, history);
}

#[tokio::test]
async fn multi_frame_open_tail_survives_reopen_and_seals_as_one_record_stream() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let store = SqliteStore::open(path).unwrap();
    let mut history = capture(&store).await;
    let blob = log_blob(path);
    let mut rest = tail(&blob);
    for _ in 0..2 {
        let size = zstd::zstd_safe::find_frame_compressed_size(rest).unwrap();
        assert_eq!(
            zstd::zstd_safe::get_frame_content_size(&rest[..size]).unwrap(),
            Some(BLOCK as u64)
        );
        rest = &rest[size..];
    }
    assert_eq!(
        zstd::zstd_safe::find_frame_compressed_size(rest).unwrap(),
        rest.len()
    );
    let prefix_len = tail(&blob).len() - rest.len();
    append_turn(&store, &mut history).await;
    drop(store);
    let original = log_blob(path);
    assert_eq!(&tail(&original)[..prefix_len], &tail(&blob)[..prefix_len]);
    assert_ne!(&tail(&original)[prefix_len..], rest);
    check_history(path, &history).await;

    let replace = |blob: &[u8]| {
        Connection::open(path.join("sessions.sqlite3"))
            .unwrap()
            .execute("UPDATE sessions SET log_blob=?1", [blob])
            .unwrap();
    };
    let mut damaged = original.clone();
    damaged[4 + prefix_len - 1] ^= 1; // second block checksum
    replace(&damaged);
    assert!(matches!(
        SqliteStore::verify(path),
        Err(StoreError::Corrupt(_))
    ));
    replace(&original);
    SqliteStore::compact(path).unwrap();
    assert!(tail(&log_blob(path)).is_empty());
    check_history(path, &history).await;
}
