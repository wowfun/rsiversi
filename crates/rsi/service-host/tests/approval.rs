use rsi_agent_session_protocol::SessionId;
use rsi_approval_protocol::{ApprovalAnswerer, ApprovalDecision, ApprovalRequest, ApprovalSubject};
use rsi_service_host::ApprovalBroker;
use rsi_session_protocol::{ApprovalSessions, SessionApprovalControl};
use tokio_util::sync::CancellationToken;

fn request(id: &str) -> ApprovalRequest {
    reviewed_request(id, None)
}

fn reviewed_request(
    id: &str,
    review: Option<rsi_approval_protocol::ApprovalReview>,
) -> ApprovalRequest {
    ApprovalRequest::new(
        ApprovalSubject::new("session-1", "turn-1", "effect-1").unwrap(),
        id.into(),
        "write file".into(),
        "mutation requested".into(),
        review,
    )
    .unwrap()
}

#[tokio::test]
async fn pending_reviews_share_a_byte_budget_released_by_answer_and_drop() {
    let broker = ApprovalBroker::new();
    let session = SessionId::new("session-1").unwrap();
    let large = |index| {
        reviewed_request(
            &format!("large-{index}"),
            Some(rsi_approval_protocol::ApprovalReview {
                can_remember: false,
                execution: None,
                arguments: serde_json::json!({"text": "x".repeat(4 * 1024 * 1024 - 64)}),
                cwd: std::env::temp_dir().to_string_lossy().into_owned(),
                sandbox: "read-only".into(),
                request_sha256: "a".repeat(64),
            }),
        )
    };
    let mut waits = Vec::new();
    for index in 0..3 {
        let mut wait = Box::pin(ApprovalAnswerer::answer(
            &broker,
            large(index),
            CancellationToken::new(),
        ));
        assert!(futures_util::poll!(&mut wait).is_pending());
        waits.push(wait);
    }
    let mut excess = Box::pin(ApprovalAnswerer::answer(
        &broker,
        large(3),
        CancellationToken::new(),
    ));
    assert!(
        matches!(
            futures_util::poll!(&mut excess),
            std::task::Poll::Ready(Err(_))
        ),
        "count-only admission retained another 4 MiB review beyond the aggregate byte budget"
    );
    drop(excess);
    assert!(
        SessionApprovalControl::answer(&broker, &session, "large-0", ApprovalDecision::Deny)
            .await
            .unwrap()
    );
    let mut replacement = Box::pin(ApprovalAnswerer::answer(
        &broker,
        large(4),
        CancellationToken::new(),
    ));
    assert!(futures_util::poll!(&mut replacement).is_pending());
    drop(replacement);
    let mut after_drop = Box::pin(ApprovalAnswerer::answer(
        &broker,
        large(5),
        CancellationToken::new(),
    ));
    assert!(futures_util::poll!(&mut after_drop).is_pending());
    broker.stop();
    assert!(after_drop.await.is_err());
}

fn selection(session: &str) -> ApprovalSessions {
    ApprovalSessions::new(vec![SessionId::new(session).unwrap()]).unwrap()
}

async fn wait_pending(
    broker: &ApprovalBroker,
    count: usize,
) -> Vec<rsi_session_protocol::PendingApproval> {
    let selected = selection("session-1");
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            let pending = broker
                .pending_for_sessions(&selected, None)
                .await
                .unwrap()
                .0;
            if pending.len() == count {
                return pending;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("pending approval became visible")
}

#[tokio::test]
async fn pending_is_session_scoped_and_first_valid_client_answer_wins() {
    let broker = ApprovalBroker::new();
    let waiting = tokio::spawn({
        let broker = broker.clone();
        async move {
            ApprovalAnswerer::answer(&broker, request("approval-1"), CancellationToken::new()).await
        }
    });
    assert_eq!(
        wait_pending(&broker, 1).await[0].request,
        request("approval-1")
    );
    assert!(
        broker
            .pending_for_sessions(&selection("session-2"), None)
            .await
            .unwrap()
            .0
            .is_empty()
    );
    assert!(
        !SessionApprovalControl::answer(
            &broker,
            &SessionId::new("session-2").unwrap(),
            "approval-1",
            ApprovalDecision::Deny,
        )
        .await
        .unwrap()
    );

    let session = SessionId::new("session-1").unwrap();
    assert!(
        SessionApprovalControl::answer(
            &broker,
            &session,
            "approval-1",
            ApprovalDecision::AllowOnce,
        )
        .await
        .unwrap()
    );
    assert!(
        SessionApprovalControl::answer(&broker, &session, "approval-1", ApprovalDecision::Deny,)
            .await
            .is_err()
    );
    assert!(
        SessionApprovalControl::answer(
            &broker,
            &session,
            "approval-1",
            ApprovalDecision::AllowOnce
        )
        .await
        .unwrap()
    );
    let outcome = waiting.await.unwrap().unwrap().unwrap();
    assert_eq!(outcome.decision, ApprovalDecision::AllowOnce);
    assert_eq!(outcome.answerer, "rsi.service-host");
    assert!(wait_pending(&broker, 0).await.is_empty());
}

#[tokio::test]
async fn concurrent_answers_have_exactly_one_winner() {
    let broker = ApprovalBroker::new();
    let waiting = tokio::spawn({
        let broker = broker.clone();
        async move {
            ApprovalAnswerer::answer(
                &broker,
                request("approval-concurrent"),
                CancellationToken::new(),
            )
            .await
        }
    });
    wait_pending(&broker, 1).await;
    let session = SessionId::new("session-1").unwrap();
    let (allowed, denied) = tokio::join!(
        SessionApprovalControl::answer(
            &broker,
            &session,
            "approval-concurrent",
            ApprovalDecision::AllowOnce,
        ),
        SessionApprovalControl::answer(
            &broker,
            &session,
            "approval-concurrent",
            ApprovalDecision::Deny,
        ),
    );
    let allowed = allowed.is_ok_and(|value| value);
    let denied = denied.is_ok_and(|value| value);
    assert_ne!(allowed, denied, "exactly one concurrent answer must win");
    let outcome = waiting.await.unwrap().unwrap().unwrap();
    assert_eq!(
        outcome.decision,
        if allowed {
            ApprovalDecision::AllowOnce
        } else {
            ApprovalDecision::Deny
        }
    );
    assert!(wait_pending(&broker, 0).await.is_empty());
}

#[tokio::test]
async fn cancellation_and_host_stop_remove_live_requests_without_a_default_answer() {
    let broker = ApprovalBroker::new();
    let cancellation = CancellationToken::new();
    let cancelled = tokio::spawn({
        let broker = broker.clone();
        let cancellation = cancellation.clone();
        async move { ApprovalAnswerer::answer(&broker, request("cancelled"), cancellation).await }
    });
    wait_pending(&broker, 1).await;
    cancellation.cancel();
    assert!(cancelled.await.unwrap().is_err());
    assert!(wait_pending(&broker, 0).await.is_empty());

    let stopped = tokio::spawn({
        let broker = broker.clone();
        async move {
            ApprovalAnswerer::answer(&broker, request("stopped"), CancellationToken::new()).await
        }
    });
    wait_pending(&broker, 1).await;
    broker.stop();
    assert!(stopped.await.unwrap().is_err());
    assert!(
        broker
            .pending_for_sessions(&selection("session-1"), None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn dropping_the_waiter_removes_its_pending_request() {
    let broker = ApprovalBroker::new();
    let waiting = tokio::spawn({
        let broker = broker.clone();
        async move {
            ApprovalAnswerer::answer(&broker, request("dropped-waiter"), CancellationToken::new())
                .await
        }
    });
    wait_pending(&broker, 1).await;

    waiting.abort();
    assert!(waiting.await.unwrap_err().is_cancelled());
    assert!(wait_pending(&broker, 0).await.is_empty());

    let replacement_cancellation = CancellationToken::new();
    let replacement = tokio::spawn({
        let broker = broker.clone();
        let replacement_cancellation = replacement_cancellation.clone();
        async move {
            ApprovalAnswerer::answer(&broker, request("dropped-waiter"), replacement_cancellation)
                .await
        }
    });
    wait_pending(&broker, 1).await;
    replacement_cancellation.cancel();
    assert!(replacement.await.unwrap().is_err());
    assert!(wait_pending(&broker, 0).await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn take_time_and_first_answer_share_the_deadline_even_before_timer_poll() {
    use futures_util::{FutureExt as _, StreamExt as _};
    use std::time::Duration;
    let broker = ApprovalBroker::new();
    let owner = SessionId::new("session-1").unwrap();
    let mut changes = broker.watch_pending(&selection(owner.as_str())).unwrap();
    let mut expiring =
        ApprovalAnswerer::answer(&broker, request("expires"), CancellationToken::new());
    assert!(futures_util::poll!(&mut expiring).is_pending());
    assert_eq!(changes.next().await, Some(()));
    assert!(wait_pending(&broker, 1).await[0].deadline_ms.is_some());
    tokio::time::advance(Duration::from_secs(30)).await;
    assert!(!broker.hold(&owner, "expires").await.unwrap());
    assert!(
        !SessionApprovalControl::answer(&broker, &owner, "expires", ApprovalDecision::AllowOnce)
            .await
            .unwrap()
    );
    let outcome = expiring.await.unwrap().unwrap();
    assert_eq!(outcome.decision, ApprovalDecision::Deny);
    assert!(outcome.reason.unwrap().contains("timed out"));
    assert_eq!(changes.next().await, Some(()));
    assert!(
        !SessionApprovalControl::answer(&broker, &owner, "expires", ApprovalDecision::Deny)
            .await
            .unwrap()
    );

    let mut held = ApprovalAnswerer::answer(&broker, request("held"), CancellationToken::new());
    assert!(futures_util::poll!(&mut held).is_pending());
    assert_eq!(changes.next().await, Some(()));
    tokio::time::advance(Duration::from_millis(29_999)).await;
    assert!(broker.hold(&owner, "held").await.unwrap());
    assert_eq!(changes.next().await, Some(()));
    assert!(broker.hold(&owner, "held").await.unwrap());
    assert!(changes.next().now_or_never().is_none());
    tokio::time::advance(Duration::from_hours(24)).await;
    assert!(futures_util::poll!(&mut held).is_pending());
    assert_eq!(wait_pending(&broker, 1).await[0].deadline_ms, None);
    assert!(
        SessionApprovalControl::answer(&broker, &owner, "held", ApprovalDecision::AllowOnce)
            .await
            .unwrap()
    );
    assert_eq!(
        held.await.unwrap().unwrap().decision,
        ApprovalDecision::AllowOnce
    );
    assert!(!broker.hold(&owner, "held").await.unwrap());
}

#[tokio::test(start_paused = true)]
async fn response_choice_requires_owner_and_exact_live_attempt_without_replay_or_hold() {
    use futures_util::StreamExt as _;
    use rsi_agent_session_protocol::{EffectId, TurnId};
    use rsi_agent_turn_protocol::{FallbackCall, ResponseFallback, ResponseFallbackPrompt};
    use rsi_session_protocol::{InteractionRetention, ResponseAnswer};
    let owner = SessionId::new("session-1").unwrap();
    let selected = selection(owner.as_str());
    let broker = ApprovalBroker::new();
    let mut changes = broker.watch_pending(&selected).unwrap();
    let prompt = ResponseFallbackPrompt {
        claim_id: 5,
        session_id: owner.clone(),
        turn_id: TurnId::new("turn").unwrap(),
        source_model_effect_id: EffectId::new("response").unwrap(),
        calls: vec![FallbackCall {
            name: "write".into(),
            arguments: serde_json::json!({"path":"one"}),
        }],
    };
    let answer = ResponseAnswer {
        claim_id: prompt.claim_id,
        source_model_effect_id: prompt.source_model_effect_id.clone(),
        allow: true,
    };
    let mut choice = broker.request(prompt.clone());
    assert!(futures_util::poll!(&mut choice).is_pending());
    assert!(changes.next().await.is_some());
    let observer = broker.pending_for_sessions(&selected, None).await.unwrap();
    assert!(observer.0.is_empty() && observer.1.is_none());
    let (ordinary, pending) = broker
        .pending_for_sessions(&selected, Some(&owner))
        .await
        .unwrap();
    let retention = InteractionRetention::default();
    let snapshot = retention.retain(ordinary, vec![], pending).unwrap();
    assert_eq!(*snapshot.response().unwrap().request, prompt);
    assert_eq!(
        retention.retained_bytes(),
        serde_json::to_vec(&snapshot).unwrap().len()
    );
    assert!(
        !broker
            .answer_response(
                &owner,
                ResponseAnswer {
                    claim_id: 4,
                    ..answer.clone()
                }
            )
            .unwrap()
    );
    assert!(
        !broker
            .answer_response(
                &owner,
                ResponseAnswer {
                    source_model_effect_id: EffectId::new("other").unwrap(),
                    ..answer.clone()
                }
            )
            .unwrap()
    );
    assert!(
        !broker
            .answer_response(&SessionId::new("other").unwrap(), answer.clone())
            .unwrap()
    );
    assert!(broker.answer_response(&owner, answer.clone()).unwrap());
    assert_eq!(choice.await, Some(true));
    assert!(!broker.answer_response(&owner, answer.clone()).unwrap());
    assert!(changes.next().await.is_some());
    let mut cancelled = broker.request(prompt.clone());
    assert!(futures_util::poll!(&mut cancelled).is_pending());
    drop(cancelled);
    assert!(
        broker
            .pending_for_sessions(&selected, Some(&owner))
            .await
            .unwrap()
            .1
            .is_none()
    );
    let mut timeout = broker.request(prompt);
    assert!(futures_util::poll!(&mut timeout).is_pending());
    tokio::time::advance(std::time::Duration::from_secs(30)).await;
    assert!(!broker.answer_response(&owner, answer).unwrap());
    assert_eq!(timeout.await, None);
}
