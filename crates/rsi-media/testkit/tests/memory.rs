use rsi_media_protocol::{MediaBackendContract, MediaError, MediaId, MediaRef, StoredMedia};
use rsi_media_testkit::MemoryMediaBackendFactory;
use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
use std::sync::Arc;

#[tokio::test]
async fn memory_backend_rejects_bytes_that_do_not_match_their_reference() {
    let runtime = Runtime::default();
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "rsi.media.memory",
                "test",
                UpdateMode::Replayable,
                Arc::new(MemoryMediaBackendFactory),
            ),
            serde_json::Value::Null,
        )
        .await
        .unwrap();
    let backend = runtime
        .root()
        .lookup_local::<MediaBackendContract>()
        .unwrap();
    let result = backend
        .put(StoredMedia {
            reference: MediaRef::new(MediaId::new("a".repeat(64)).unwrap(), "image/png", 4, 1, 1)
                .unwrap(),
            bytes: bytes::Bytes::from_static(b"nope"),
        })
        .await;

    assert!(matches!(result, Err(MediaError::Corrupt(_))));
    drop(backend);
    assert!(fiber.dispose().await.is_clean());
}
