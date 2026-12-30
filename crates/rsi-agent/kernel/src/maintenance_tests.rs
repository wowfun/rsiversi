use super::*;
use rsi_agent_session_protocol::{DomainIdentity, DomainRequestId, DomainRevision};
use rsi_agent_turn_protocol::ContinuationBinding;

#[tokio::test(start_paused = true)]
async fn plugin_maintenance_preserves_the_admission_deadline_for_a_blocked_edit() {
    let (kernel, header, _) = session_fixture("retirement-matrix").await;
    let id = header.session_id();
    let _callback = kernel.begin_maintenance(id).await.unwrap();
    let admission = &kernel.inner.submission_admission;
    let _editing = admission.acquire(id).await.unwrap();

    assert!(matches!(
        tokio::time::timeout(DURABILITY_WAIT_TIMEOUT * 2, admission.acquire(id)).await,
        Ok(Err(TurnError::Capacity))
    ));
}

#[tokio::test]
async fn retirement_refuses_every_pending_owner_and_preserves_residency() {
    let (kernel, header, pin) = session_fixture("retirement-matrix").await;
    let id = header.session_id().clone();
    let first_id = SessionId::new("a-free").unwrap();
    let turn = TurnId::new("pending").unwrap();
    let fact = accepted_fact(1, &turn);
    for condition in [
        "loading",
        "fresh",
        "queued",
        "creation",
        "facts",
        "flush",
        "failed",
        "admission",
        "turn",
        "work",
        "uncertain",
    ] {
        let mut running_owner = None;
        {
            let mut state = lock_state(&kernel.inner);
            let mut session = SessionRuntime::new(
                header.clone(),
                pin.clone(),
                0,
                kernel.inner.submission_admission.register(&id),
            );
            match condition {
                "loading" => {
                    state
                        .loading_sessions
                        .insert(id.clone(), Arc::new(SessionLoad::pending()));
                }
                "fresh" => {
                    state.fresh_reservations.insert(id.clone());
                }
                "queued" => {
                    state.queued.insert((id.clone(), turn.clone()));
                }
                "creation" => session = fresh_session(&kernel, header.clone(), pin.clone()),
                "facts" => session.pending.push_back(fact.clone()),
                "flush" => session.flush_inflight = true,
                "failed" => session.permanent_flush_error = Some("unacknowledged".into()),
                "admission" => session.admission_reservations = 1,
                "turn" => {
                    session.turns.insert(turn.clone(), TurnControl::new(1, 1));
                }
                "work" | "uncertain" => {
                    let (work, owner) = rsi_agent_turn_protocol::ControlledWork::new();
                    state
                        .controlled_work
                        .insert((id.clone(), turn.clone()), 1, work)
                        .unwrap();
                    if condition == "work" {
                        running_owner = Some(owner);
                    } else {
                        drop(owner);
                    }
                }
                _ => unreachable!(),
            }
            state.sessions.insert(id.clone(), session);
        }
        let result = TurnService::prepare_retirement(&kernel, &[first_id.clone(), id.clone()]);
        if condition == "uncertain" {
            assert!(
                matches!(result, Err(TurnError::UnsettledWork(session)) if session == id.as_str())
            );
        } else {
            assert!(matches!(result, Err(TurnError::Capacity)), "{condition}");
        }
        {
            let mut state = lock_state(&kernel.inner);
            assert!(state.sessions.contains_key(&id), "{condition}");
            state.sessions.remove(&id);
            state.loading_sessions.clear();
            state.fresh_reservations.clear();
            state.queued.clear();
            state.controlled_work = controlled_work::Registry::default();
        }
        assert!(TurnService::prepare_retirement(&kernel, std::slice::from_ref(&first_id)).is_ok());
        drop(running_owner);
        // A refused attempt releases every submission guard.
        assert!(TurnService::prepare_retirement(&kernel, std::slice::from_ref(&id)).is_ok());
    }
}

#[tokio::test]
async fn retirement_waits_for_continuations_and_releases_residency_explicitly() {
    let (kernel, header, pin) = session_fixture("retirement-matrix").await;
    let id = header.session_id().clone();
    let lease = kernel.inner.continuation_issuer.issue(
        header.clone(),
        pin.clone(),
        ContinuationBinding {
            domain: DomainIdentity::new("test", 1).unwrap(),
            owner: DomainRequestId::new("owner").unwrap(),
            revision: DomainRevision::new(0),
            snapshot_sha256: "a".repeat(64),
        },
        None,
    );
    kernel
        .inner
        .continuations
        .lock()
        .unwrap()
        .insert((id.clone(), "owner".into()), lease.downgrade());
    assert!(matches!(
        TurnService::prepare_retirement(&kernel, std::slice::from_ref(&id)),
        Err(TurnError::Capacity)
    ));
    drop(lease);
    lock_state(&kernel.inner).sessions.insert(
        id.clone(),
        SessionRuntime::new(
            header.clone(),
            pin,
            0,
            kernel.inner.submission_admission.register(&id),
        ),
    );
    let retirement = TurnService::prepare_retirement(&kernel, std::slice::from_ref(&id)).unwrap();
    assert!(lock_state(&kernel.inner).sessions.contains_key(&id));
    assert!(matches!(
        TurnService::prepare_retirement(&kernel, std::slice::from_ref(&id)),
        Err(TurnError::Capacity)
    ));
    let directory = kernel.inner.session_changes.directory();
    assert!(!directory.has_changed());
    retirement.release_residency();
    assert!(directory.has_changed());
    assert!(!lock_state(&kernel.inner).sessions.contains_key(&id));
    drop(retirement);
    assert!(TurnService::prepare_retirement(&kernel, std::slice::from_ref(&id)).is_ok());
}
