#![cfg(feature = "parity-counters")]

use image::{ImageBuffer, ImageFormat, Rgba};
use rsi_counters::{
    Category::{Encoding, Hashing},
    snapshot,
};
use rsi_media::{MediaFactory, normalize_artifact_png};
use rsi_media_protocol::MediaContract;
use rsi_media_testkit::MemoryMediaBackendFactory;
use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
use std::io::Cursor;
use std::sync::Arc;

#[tokio::test]
async fn canonicalize_once_and_compute_an_identity_only_for_publication() {
    let image = ImageBuffer::from_pixel(1, 1, Rgba([5u8, 43, 91, 255]));
    let mut png = Cursor::new(Vec::new());
    image.write_to(&mut png, ImageFormat::Png).unwrap();
    let source = bytes::Bytes::from(png.into_inner());

    snapshot(true);
    let evidence = normalize_artifact_png(&source, 1, 1024).unwrap();
    let transient = snapshot(true);
    assert_eq!(transient[Hashing as usize], 0);
    assert_eq!(transient[Encoding as usize], 2);

    let runtime = Runtime::default();
    let backend = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "memory",
                "test",
                UpdateMode::Replayable,
                Arc::new(MemoryMediaBackendFactory),
            ),
            serde_json::Value::Null,
        )
        .await
        .unwrap();
    let service = runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "media",
                "test",
                UpdateMode::Replayable,
                Arc::new(MediaFactory),
            ),
            serde_json::Value::Null,
        )
        .await
        .unwrap();
    let media = runtime.root().lookup_local::<MediaContract>().unwrap();
    snapshot(true);
    let reference = media.import_image(source).await.unwrap();
    let published = snapshot(true);
    // The backend independently verifies the identity on publication.
    assert_eq!(published[Hashing as usize], 2);
    assert_eq!(published[Encoding as usize], 4);
    assert_eq!(media.read(&reference).await.unwrap().bytes, evidence);
    drop(media);
    assert!(service.dispose().await.is_clean());
    assert!(backend.dispose().await.is_clean());
}
