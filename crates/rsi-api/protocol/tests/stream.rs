use futures_util::{FutureExt, StreamExt, stream};
use rsi_api_protocol::{ApiError, ApiMessage, ApiStream, ByteBudget, supervised_stream};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn revocation_stops_a_full_handoff_and_a_pending_source() {
    for consume_first in [false, true] {
        let message = ApiMessage {
            json: ByteBudget::default().copy(b"42").unwrap(),
            binary: None,
        };
        let source = stream::iter([Ok(message)]).chain(stream::pending());
        let revoked = CancellationToken::new();
        let (mut items, mut driver) = supervised_stream(
            ApiStream::new(source),
            2,
            CancellationToken::new(),
            Some(revoked.clone()),
        );
        assert!(driver.as_mut().now_or_never().is_none());
        if consume_first {
            assert_eq!(items.next().await.unwrap().unwrap().json.as_bytes(), b"42");
            assert!(driver.as_mut().now_or_never().is_none());
        }
        revoked.cancel();
        driver.await;
        assert_eq!(
            items.next().await.unwrap().unwrap_err(),
            ApiError::Unauthorized
        );
        assert!(items.next().await.is_none());
    }
}

#[tokio::test]
async fn domain_cancellation_invalidates_a_full_handoff_without_polling_a_second_item() {
    use std::sync::Arc;
    let lease = Arc::new(());
    let active = Arc::downgrade(&lease);
    let budget = ByteBudget::default();
    let message = ApiMessage {
        json: budget.copy(b"42").unwrap(),
        binary: None,
    };
    let mut first = Some(message);
    let items = stream::poll_fn(move |_| {
        assert_eq!(Arc::strong_count(&lease), 1);
        std::task::Poll::Ready(Some(Ok(first
            .take()
            .expect("second item polled without demand"))))
    });
    let stop = CancellationToken::new();
    let cancelled = stop.clone();
    let source = ApiStream::guarded(items, async move {
        cancelled.cancelled().await;
        ApiError::Unavailable
    });
    let (mut receiver, mut drive) = supervised_stream(source, 2, CancellationToken::new(), None);
    assert!(drive.as_mut().now_or_never().is_none());
    assert!(active.upgrade().is_some());
    stop.cancel();
    drive.now_or_never().expect("driver waited for a consumer");
    assert!(active.upgrade().is_none());
    assert_eq!(
        receiver.next().await.unwrap().unwrap_err(),
        ApiError::Unavailable
    );
    assert!(receiver.next().await.is_none());
    assert_eq!(budget.used(), 0);
}

#[tokio::test]
async fn direct_guarded_stream_prioritizes_cancellation_and_ends_once() {
    let mut source = ApiStream::guarded(stream::pending(), async { ApiError::Unavailable });
    assert_eq!(
        source.next().await.unwrap().unwrap_err(),
        ApiError::Unavailable
    );
    assert!(source.next().await.is_none());
}

#[tokio::test]
async fn only_a_settled_driver_can_end_cleanly() {
    for settled in [false, true] {
        let (mut receiver, driver) = supervised_stream(
            ApiStream::new(stream::empty()),
            2,
            CancellationToken::new(),
            None,
        );
        assert!(receiver.next().now_or_never().is_none());
        if settled {
            driver.await;
        } else {
            drop(driver);
            assert!(matches!(
                receiver.next().await,
                Some(Err(ApiError::Backend(_)))
            ));
        }
        assert!(receiver.next().await.is_none());
        assert!(receiver.next().await.is_none());
    }
}
