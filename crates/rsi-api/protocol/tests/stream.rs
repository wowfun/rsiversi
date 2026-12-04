use futures_util::{FutureExt, StreamExt, stream};
use rsi_api_protocol::{ApiError, ApiMessage, ByteBudget, supervised_stream};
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
            Box::pin(source),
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
