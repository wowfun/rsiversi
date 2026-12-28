use super::*;
use futures_util::StreamExt as _;
use rsi_agent_session_protocol::ProjectionCursor;
use rsi_session_protocol::SelectDraftPreset;
use std::time::Duration;

#[derive(Debug)]
pub(super) struct Gate {
    pub(super) tokens: std::sync::Mutex<Vec<CancellationToken>>,
    pub(super) entered: Semaphore,
    pub(super) release: Semaphore,
}

impl Gate {
    fn block(fixture: &Fixture) -> Arc<Self> {
        let gate = Arc::new(Self {
            tokens: std::sync::Mutex::new(Vec::new()),
            entered: Semaphore::new(0),
            release: Semaphore::new(0),
        });
        *fixture.callback.view_gate.lock().unwrap() = Some(gate.clone());
        gate
    }
}

#[tokio::test]
async fn a_pending_capture_stops_on_drop_or_service_retirement_without_another_poll() {
    for shutdown in [false, true] {
        let fixture = Fixture::new().await;
        let handle = fixture.create("cancel-pending").await;
        let mut stream = handle.observe_projections().await.unwrap();
        stream.next().await.unwrap().unwrap();
        let invocation = fixture.invoke(&handle, "refresh", true).await;
        fixture.callback.release.add_permits(1);
        handle.execute_command(invocation).await.unwrap();
        let gate = Gate::block(&fixture);
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                _ = stream.next() => panic!("the projection callback is still pending"),
                entered = gate.entered.acquire() => entered.unwrap().forget(),
            }
        })
        .await
        .unwrap();
        let token = gate.tokens.lock().unwrap()[0].clone();
        if shutdown {
            fixture.service.stop().await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), token.cancelled())
                .await
                .unwrap();
            assert!(matches!(
                stream.next().await,
                Some(Err(SessionError::ShuttingDown))
            ));
            assert!(stream.next().await.is_none());
        } else {
            drop(stream);
            tokio::time::timeout(Duration::from_secs(5), token.cancelled())
                .await
                .unwrap();
        }
        fixture.stop().await;
    }
}

#[tokio::test]
async fn capture_capacity_precedes_callbacks_and_drop_retirement_cancel_all_active_children() {
    let fixture = Fixture::new().await;
    let handle = fixture.create("bounded-projection").await;
    let gate = Gate::block(&fixture);
    let mut tasks = Vec::new();
    for _ in 0..9 {
        tasks.push(tokio::spawn({
            let handle = handle.clone();
            async move { handle.observe_projections().await }
        }));
    }
    gate.entered.acquire_many(9).await.unwrap().forget();
    assert_eq!(fixture.kernel.observer_snapshot().projection.current, 9);
    assert!(matches!(
        handle.observe_projections().await,
        Err(SessionError::Capacity)
    ));
    let task = tasks.pop().unwrap();
    task.abort();
    assert!(task.await.is_err());
    assert_eq!(
        gate.tokens
            .lock()
            .unwrap()
            .iter()
            .filter(|token| token.is_cancelled())
            .count(),
        1
    );
    *fixture.callback.view_gate.lock().unwrap() = None;
    let mut next = handle.observe_projections().await.unwrap();
    next.next().await.unwrap().unwrap();
    fixture.service.stop().await.unwrap();
    for task in tasks {
        assert!(matches!(
            task.await.unwrap(),
            Err(SessionError::ShuttingDown)
        ));
    }
    assert!(matches!(
        next.next().await,
        Some(Err(SessionError::ShuttingDown))
    ));
    assert!(next.next().await.is_none());
    assert_eq!(fixture.kernel.observer_snapshot().total.current, 0);
    assert!(
        gate.tokens
            .lock()
            .unwrap()
            .iter()
            .all(CancellationToken::is_cancelled)
    );
    fixture.stop().await;
}

#[tokio::test]
async fn draft_projection_reconnect_coalesces_changes_and_follows_actual_publication() {
    let fixture = Fixture::new().await;
    let handle = fixture.create("projected-draft").await;
    let mut stream = handle.observe_projections().await.unwrap();
    let initial = stream.next().await.unwrap().unwrap();
    assert_eq!(
        initial.snapshot().cursor(),
        ProjectionCursor::Draft { revision: 0 }
    );
    assert_eq!(
        initial.snapshot().entries()[0].view().unwrap().value(),
        &false
    );
    for (id, value) in [("first", true), ("second", false), ("third", true)] {
        let invocation = fixture.invoke(&handle, id, value).await;
        fixture.callback.release.add_permits(1);
        handle.execute_command(invocation).await.unwrap();
    }
    let changed = stream.next().await.unwrap().unwrap();
    assert_eq!(
        changed.snapshot().cursor(),
        ProjectionCursor::Draft { revision: 3 }
    );
    assert_eq!(
        changed.snapshot().entries()[0].view().unwrap().value(),
        &true
    );
    let mut reconnected = fixture
        .service
        .attach(&SessionId::new("projected-draft").unwrap())
        .await
        .unwrap()
        .observe_projections()
        .await
        .unwrap();
    let reconnect = reconnected.next().await.unwrap().unwrap();
    assert_eq!(reconnect.snapshot(), changed.snapshot());
    submit_text(handle.clone(), "publish-projection", "publish")
        .await
        .unwrap();
    let durable = stream.next().await.unwrap().unwrap();
    assert!(
        matches!(durable.snapshot().cursor(), ProjectionCursor::Durable { fact_seq: 0, control_seq } if control_seq > 0)
    );
    assert!(
        durable
            .snapshot()
            .cursor()
            .can_follow(changed.snapshot().cursor())
    );
    assert_eq!(
        durable.snapshot().entries()[0].view().unwrap().value(),
        &true
    );
    let captures = fixture.callback.projections.load(Ordering::Relaxed);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), stream.next())
            .await
            .is_err()
    );
    assert_eq!(
        fixture.callback.projections.load(Ordering::Relaxed),
        captures,
        "publication was already covered by the delivered durable snapshot"
    );
    let invocation = fixture.invoke(&handle, "durable-off", false).await;
    fixture.callback.release.add_permits(1);
    handle.execute_command(invocation).await.unwrap();
    let idle = stream.next().await.unwrap().unwrap();
    assert!(
        matches!(idle.snapshot().cursor(), ProjectionCursor::Durable { fact_seq: 0, control_seq } if control_seq > 0)
    );
    assert_ne!(idle.snapshot().cursor(), durable.snapshot().cursor());
    assert_eq!(idle.snapshot().entries()[0].view().unwrap().value(), &false);
    assert_eq!(
        initial.snapshot().entries()[0].view().unwrap().value(),
        &false
    );
    drop(stream);
    drop(reconnected);
    fixture.stop().await;
}

#[tokio::test]
async fn generation_changes_are_visible_without_a_durable_write() {
    use rsi_agent_turn_protocol::TurnExecution;

    let fixture = Fixture::new().await;
    let handle = fixture.create("generation-projection").await;
    submit_text(handle.clone(), "wake", "start").await.unwrap();
    let executor = fixture.kernel.register("watch".into()).unwrap();
    let claim = fixture
        .kernel
        .claim("watch", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let mut stream = handle.observe_projections().await.unwrap();
    let initial = stream.next().await.unwrap().unwrap();
    let cursor = initial.snapshot().cursor();
    assert!(!initial.snapshot().generation_rebuilding());
    assert_eq!(initial.snapshot().generation_rejection(), None);
    for (rebuilding, rejection) in [
        (true, None),
        (false, Some("candidate rejected")),
        (false, Some("revised reason")),
    ] {
        if let Some(reason) = rejection {
            fixture.kernel.reject_composition(&claim, reason).unwrap();
        }
        fixture
            .kernel
            .set_composition_rebuilding(&claim, rebuilding)
            .unwrap();
        let next = tokio::time::timeout(Duration::from_secs(1), stream.next())
            .await
            .expect("a generation change must wake an idle subscription")
            .unwrap()
            .unwrap();
        assert_eq!(next.snapshot().cursor(), cursor);
        assert_eq!(next.snapshot().generation_rebuilding(), rebuilding);
        assert_eq!(next.snapshot().generation_rejection(), rejection);
        assert_eq!(next.snapshot().entries(), initial.snapshot().entries());
    }
    drop(stream);
    fixture
        .kernel
        .finish_turn(&claim, &rsi_agent_session_protocol::TurnOutcome::Completed)
        .await
        .unwrap();
    drop(executor);
    fixture.stop().await;
}

#[tokio::test]
async fn positioned_resident_projection_refresh_reads_only_the_complete_domain_page() {
    use rsi_agent_turn_protocol::TurnExecution;
    let fixture = Fixture::new().await;
    let handle = fixture.create("resident-projection").await;
    submit_text(handle.clone(), "wake", "start").await.unwrap();
    let executor = fixture.kernel.register("watch".into()).unwrap();
    let claim = fixture
        .kernel
        .claim("watch", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let mut stream = handle.observe_projections().await.unwrap();
    let initial = stream.next().await.unwrap().unwrap();
    submit_text(handle, "more", "continue").await.unwrap();
    let (marks, prepared, windows) = fixture.store.history_read_counts();
    let next = stream.next().await.unwrap().unwrap();
    assert_eq!(
        fixture.store.history_read_counts(),
        (marks, prepared + 1, windows),
        "the committed watch event supplied both durable positions"
    );
    assert_ne!(next.snapshot().cursor(), initial.snapshot().cursor());
    fixture
        .kernel
        .finish_turn(&claim, &rsi_agent_session_protocol::TurnOutcome::Completed)
        .await
        .unwrap();
    let settled = stream.next().await.unwrap().unwrap();
    assert_ne!(settled.snapshot().cursor(), next.snapshot().cursor());
    drop(stream);
    drop(executor);
    fixture.stop().await;
}

#[tokio::test]
async fn same_preset_resets_values_and_another_preset_ends_the_old_header_subscription() {
    let fixture = Fixture::new().await;
    let handle = fixture.create("preset-projection").await;
    let invocation = fixture.invoke(&handle, "on", true).await;
    fixture.callback.release.add_permits(1);
    handle.execute_command(invocation).await.unwrap();
    let mut stream = handle.observe_projections().await.unwrap();
    assert_eq!(
        stream.next().await.unwrap().unwrap().snapshot().entries()[0]
            .view()
            .unwrap()
            .value(),
        &true
    );
    handle
        .select_preset(SelectDraftPreset {
            preset_id: AgentPresetId::new("fixture").unwrap(),
            expected_revision: 1,
        })
        .await
        .unwrap();
    let reset = stream.next().await.unwrap().unwrap();
    assert_eq!(
        reset.snapshot().cursor(),
        ProjectionCursor::Draft { revision: 2 }
    );
    assert_eq!(
        reset.snapshot().entries()[0].view().unwrap().value(),
        &false
    );
    handle
        .select_preset(SelectDraftPreset {
            preset_id: AgentPresetId::new("other").unwrap(),
            expected_revision: 2,
        })
        .await
        .unwrap();
    assert!(stream.next().await.is_none());
    let mut fresh = handle.observe_projections().await.unwrap();
    let rebound = fresh.next().await.unwrap().unwrap();
    assert_ne!(
        rebound.snapshot().header_sha256(),
        reset.snapshot().header_sha256()
    );
    assert_eq!(
        rebound.snapshot().cursor(),
        ProjectionCursor::Draft { revision: 3 }
    );
    drop(fresh);
    fixture.stop().await;
}

#[tokio::test(start_paused = true)]
async fn idle_projection_does_not_keep_a_draft_lease_alive_or_revive_it_after_expiry() {
    let fixture = Fixture::new().await;
    let handle = fixture.create("expiring-projection").await;
    let mut stream = handle.observe_projections().await.unwrap();
    let retained = stream.next().await.unwrap().unwrap();
    tokio::time::advance(Duration::from_secs(3661)).await;
    tokio::task::yield_now().await;
    assert!(matches!(
        stream.next().await.unwrap(),
        Err(SessionError::NotFound(_))
    ));
    assert!(handle.observe_projections().await.is_err());
    assert_eq!(
        retained.snapshot().cursor(),
        ProjectionCursor::Draft { revision: 0 }
    );
    fixture.stop().await;
}

#[tokio::test]
async fn retiring_the_service_ends_idle_projection_subscriptions() {
    let fixture = Fixture::new().await;
    let handle = fixture.create("retiring-projection").await;
    let mut stream = handle.observe_projections().await.unwrap();
    stream.next().await.unwrap().unwrap();
    fixture.service.stop().await.unwrap();
    assert!(matches!(
        handle.observe_projections().await,
        Err(SessionError::ShuttingDown)
    ));
    assert!(matches!(
        stream.next().await,
        Some(Err(SessionError::ShuttingDown))
    ));
    assert!(stream.next().await.is_none());
    assert!(matches!(
        handle.observe_projections().await,
        Err(SessionError::ShuttingDown)
    ));
    fixture.stop().await;
}
