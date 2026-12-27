// Process-local observation requires a dedicated test executable.
#![cfg(all(feature = "parity-counters", any(unix, windows)))]

use rsi_agent_session_protocol::SessionId;
use rsi_agent_store_protocol::{SessionStore as _, StoreSessionPage};
use rsi_agent_store_sqlite::SqliteStore;
use rsi_counters::{
    Category::{Budgets, Verification},
    snapshot,
};

#[tokio::test]
async fn page_checks_follow_the_work_attempted_by_the_reader_and_its_caller() {
    let root = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(root.path()).unwrap();

    snapshot(true);
    assert!(SessionId::new("invalid id").is_err());
    let counts = snapshot(true);
    assert_eq!(counts[Verification as usize], 1);
    assert_eq!(counts[Budgets as usize], 1);

    assert!(store.list_ready_roots(None, 0).await.is_err());
    assert_eq!(snapshot(true)[Budgets as usize], 1);

    // First access to a pristine Store has no SQLite reader or query.
    let empty = store.list_ready_roots(None, 8).await.unwrap();
    assert!(empty.sessions.is_empty());
    assert_eq!(snapshot(true)[Budgets as usize], 1);

    store
        .put_cas(std::sync::Arc::from(&b"initialize"[..]))
        .await
        .unwrap();
    snapshot(true);
    let roots = store.list_ready_roots(None, 8).await.unwrap();
    // Request bound, reader permit and one initial LIMIT. No continuation query.
    assert_eq!(snapshot(true)[Budgets as usize], 3);
    roots.validate(None, 8).unwrap();
    let counts = snapshot(true);
    assert_eq!(counts[Verification as usize], 1);
    assert_eq!(counts[Budgets as usize], 1);

    let invalid = StoreSessionPage {
        sessions: Vec::new(),
        has_more: true,
    };
    assert!(invalid.validate(None, 8).is_err());
    let counts = snapshot(true);
    assert_eq!(counts[Verification as usize], 1);
    assert_eq!(counts[Budgets as usize], 1);
}
