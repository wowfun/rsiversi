use super::*;
use serde_json::{Value, json};

fn id(name: &str) -> SessionId {
    SessionId::new(name).unwrap()
}

fn board() -> Board {
    Board {
        enabled: true,
        ..Default::default()
    }
}

fn run(board: Board, actor: &str, change: Value) -> std::result::Result<Board, String> {
    let change = serde_json::from_value(change).unwrap();
    let board = board.apply(&id(actor), &id("lead"), change)?;
    board.validate(None)?;
    Ok(board)
}

fn add(board: Board, scope: &str, blocked_by: &[u32]) -> Board {
    run(
        board,
        "a",
        json!({
            "op": "create", "subject": " Code ", "description": " Update it ",
            "write_scopes": [scope], "blocked_by": blocked_by
        }),
    )
    .unwrap()
}

fn edit(
    board: Board,
    actor: &str,
    task: u32,
    revision: u32,
    action: &str,
) -> std::result::Result<Board, String> {
    run(
        board,
        actor,
        json!({"op":"update","action":action,"task_id": task,"expected_revision": revision}),
    )
}

#[test]
fn claims_require_completed_dependencies_and_exact_revision() {
    let b = add(add(board(), "src", &[]), "src/lib.rs", &[1]);
    assert_eq!(edit(b.clone(), "b", 2, 1, "claim").unwrap_err(), BLOCKED);
    let b = edit(b, "a", 1, 1, "claim").unwrap();
    assert_eq!(edit(b.clone(), "b", 1, 1, "claim").unwrap_err(), STALE);
    assert_eq!(
        edit(b.clone(), "b", 1, 2, "complete").unwrap_err(),
        UNAUTHORIZED
    );
    let b = edit(b, "a", 1, 2, "complete").unwrap();
    assert_eq!(
        edit(b.clone(), "lead", 1, 3, "delete").unwrap_err(),
        HAS_DEPENDENTS
    );
    let b = edit(b, "b", 2, 1, "claim").unwrap();
    let b = edit(b, "lead", 1, 3, "reopen").unwrap();
    assert_eq!(b.tasks[1].owner.as_ref(), Some(&id("b")));
    assert!(b.tasks[0].owner.is_none());
}

#[test]
fn only_the_lead_reassigns_and_release_does_not_reopen_completed_work() {
    let b = add(add(board(), "one", &[]), "two", &[]);
    let assignment =
        json!({"op":"update","task_id":1,"expected_revision":1,"action":"reassign","owner":"b"});
    assert_eq!(
        run(b.clone(), "a", assignment.clone()).unwrap_err(),
        LEAD_REQUIRED
    );
    let b = run(b, "lead", assignment).unwrap();
    let b = edit(b, "b", 2, 1, "claim").unwrap();
    let mut owners = ReferenceCollector::default();
    b.validate(Some(&mut owners)).unwrap();
    let mut expected = ReferenceCollector::default();
    expected.session(&id("b")).unwrap();
    assert_eq!(owners, expected);
    let b = edit(b, "b", 2, 2, "complete").unwrap();
    let b = edit(b, "b", 1, 2, "release").unwrap();
    assert_eq!(b.tasks[0].status, Status::Pending);
    assert_eq!(b.tasks[1].status, Status::Completed);
    assert_eq!(edit(b, "b", 2, 3, "release").unwrap_err(), INVALID);
}

#[test]
fn overlapping_scopes_are_advisory_component_prefixes() {
    let b = add(
        add(add(board(), "./src/", &[]), "src\\main.rs", &[]),
        "src2",
        &[],
    );
    let b = edit(b, "a", 1, 1, "claim").unwrap();
    assert_eq!(b.tasks[0].subject, "Code");
    assert_eq!(b.overlaps(&b.tasks[1]).collect::<Vec<_>>(), [1]);
    assert_eq!(b.overlaps(&b.tasks[2]).count(), 0);
    let b = edit(b, "b", 2, 1, "claim").unwrap();
    assert_eq!(b.overlaps(&b.tasks[0]).collect::<Vec<_>>(), [2]);
    let b = edit(b, "b", 2, 2, "complete").unwrap();
    assert_eq!(b.overlaps(&b.tasks[0]).count(), 0);
    assert_eq!(b.overlaps(&b.tasks[1]).count(), 0);
}

#[test]
fn no_reuse_after_delete_and_no_cycles_or_escaping_paths() {
    let b = add(add(board(), "src", &[]), "tests", &[1]);
    for deps in [vec![2], vec![1], vec![33]] {
        assert!(
            run(
                b.clone(),
                "lead",
                json!({"op":"update","task_id":1,"expected_revision":1,
            "action":"set_dependencies","blocked_by":deps})
            )
            .is_err()
        );
    }
    let b = edit(b, "lead", 2, 1, "delete").unwrap();
    let b = add(b, "docs", &[1]);
    assert_eq!(b.tasks[1].id, 3);
    for scope in ["a/../b", "/root", "D:\\dir", "a//b", "", "."] {
        assert!(
            run(
                b.clone(),
                "lead",
                json!({"op":"update","task_id":3,"expected_revision":1,"action":"edit",
            "write_scopes":[scope]})
            )
            .is_err()
        );
    }
    assert_eq!(
        edit(Board::default(), "lead", 1, 1, "claim").unwrap_err(),
        DISABLED
    );
}

#[test]
fn deletion_retains_only_id_and_revision_within_the_board_limit() {
    let mut b = board();
    for n in 1..=257 {
        b = add(b, "src", &[]);
        b = edit(b, "lead", n, 1, "delete").unwrap();
    }
    assert_eq!(b.deleted.len(), LIMIT);
    assert!(b.deleted(1).is_none());
    assert_eq!(b.deleted(257).unwrap().revision, 2);
    assert_eq!(
        edit(b.clone(), "lead", 257, 2, "claim").unwrap_err(),
        NOT_FOUND
    );
    let b = add(b, "src", &[]);
    assert_eq!(b.tasks[0].id, 258);
    assert_eq!(b.deleted.len(), LIMIT - 1);
    assert_eq!(
        serde_json::to_value(&b).unwrap()["deleted"][0],
        json!({"id":3,"revision":2})
    );
    let mut invalid = b.clone();
    invalid.deleted.last_mut().unwrap().id = 258;
    assert!(invalid.validate(None).is_err());
    let mut invalid = b.clone();
    invalid.deleted[0].revision = 1;
    assert!(invalid.validate(None).is_err());
    let mut invalid = b;
    invalid.tasks[0].blocked_by.push(257);
    assert!(invalid.validate(None).is_err());
}

#[test]
fn durable_state_rejects_duplicate_ids_unowned_progress_and_stale_references() {
    let valid = add(add(board(), "src", &[]), "docs", &[1]);
    for (field, value) in [
        ("id", json!(1)),
        ("revision", json!(0)),
        ("status", json!("completed")),
        ("blocked_by", json!([23])),
        ("write_scopes", json!(["./bad"])),
    ] {
        let mut raw = serde_json::to_value(&valid).unwrap();
        raw["tasks"][1][field] = value;
        let invalid: Board = serde_json::from_value(raw).unwrap();
        assert!(invalid.validate(None).is_err(), "{field}");
    }
}

#[test]
fn sorted_scope_intersection_agrees_with_component_prefixes() {
    let cases = ["lib", "lib-x", "lib/a", "lib/b", "lib/b/x", "src", "src/a"];
    let subset = |mask: usize| {
        scopes(
            cases
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, s)| (*s).to_owned())
                .collect(),
        )
    };
    let sets: Vec<_> = (0..(1 << cases.len())).map(subset).collect();
    for left in &sets {
        for right in &sets {
            let overlap = left
                .iter()
                .any(|a| right.iter().any(|b| a == b || below(a, b) || below(b, a)));
            assert_eq!(intersects(left, right), overlap, "{left:?} vs {right:?}");
        }
    }
}
