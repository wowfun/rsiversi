use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

use futures_util::FutureExt as _;
use rsi_ai_protocol::{
    AiCapability, AiError, DispatchStatus, ErrorKind, ErrorPhase, MediaDescriptor, MediaKind,
    PreparedCallSnapshot, RetryPolicy,
};
use rsi_ai_provider::{AbortSignal, AdapterFuture, MediaResolver, PrepareContext};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

fn descriptor(bytes: &[u8]) -> MediaDescriptor {
    MediaDescriptor::new(
        MediaKind::Image,
        "image/png",
        u64::try_from(bytes.len()).expect("test body length"),
        hex::encode(Sha256::digest(bytes)),
    )
    .expect("descriptor")
}

fn snapshot() -> PreparedCallSnapshot {
    PreparedCallSnapshot {
        language_settings: None,
        call_id: "1".to_owned(),
        deployment_id: "deployment".to_owned(),
        provider_family: "provider".to_owned(),
        capability: AiCapability::Language,
        model: "model".to_owned(),
        protocol: "protocol".to_owned(),
        transport: "transport".to_owned(),
        endpoint_fingerprint: "endpoint".to_owned(),
        config_generation: 1,
        credential_source: None,
        retry_policy: RetryPolicy::default(),
    }
}

#[derive(Debug)]
struct FilePaths(AtomicUsize);

#[async_trait::async_trait]
impl rsi_media_protocol::FileRead for FilePaths {
    async fn verify(&self, _: &rsi_media_protocol::FileRef) -> rsi_media_protocol::Result<()> {
        panic!("provider serialization must not reread file bytes")
    }
    fn local_path(&self, file: &rsi_media_protocol::FileRef) -> Option<std::path::PathBuf> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Some(std::path::Path::new("/shared attachments").join(file.name()))
    }
}

#[test]
fn file_handles_resolve_only_the_current_local_environment_without_reading_bytes() {
    let file = rsi_media_protocol::FileRef::new(
        rsi_media_protocol::MediaId::new("b".repeat(64)).unwrap(),
        "report.txt",
        0,
    )
    .unwrap();
    let context = PrepareContext::new(snapshot(), None, None).unwrap();
    assert!(
        context
            .file_handle(&file, true)
            .contains("no readable path")
    );
    let paths = Arc::new(FilePaths(AtomicUsize::new(0)));
    let context = context.with_files(Some(paths.clone()));
    assert!(
        context
            .file_handle(&file, false)
            .contains("no readable path")
    );
    assert_eq!(paths.0.load(Ordering::Relaxed), 0);
    let handle = context.file_handle(&file, true);
    assert!(handle.contains("report.txt"));
    assert!(handle.contains("shared attachments"));
    assert!(handle.contains("0 bytes"));
    assert!(handle.contains("sha256:bbbbbbbb)"));
    assert!(!handle.contains(&"b".repeat(64)));
    assert_eq!(paths.0.load(Ordering::Relaxed), 1);
}

#[test]
fn prepare_context_rejects_an_invalid_public_snapshot() {
    let mut invalid = snapshot();
    invalid.call_id.clear();

    assert!(
        PrepareContext::new(invalid, None, None).is_err(),
        "provider context construction owns snapshot validation"
    );
}

#[derive(Debug)]
struct BlockingResolver {
    body: bytes::Bytes,
    calls: AtomicUsize,
    started: Arc<Semaphore>,
    release: Arc<Semaphore>,
}

impl MediaResolver for BlockingResolver {
    fn read(
        &self,
        _descriptor: MediaDescriptor,
        _abort: AbortSignal,
    ) -> AdapterFuture<Result<bytes::Bytes, AiError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.started.add_permits(1);
        let body = self.body.clone();
        let release = Arc::clone(&self.release);
        Box::pin(async move {
            release
                .acquire()
                .await
                .expect("test resolver remains open")
                .forget();
            Ok(body)
        })
    }
}

#[tokio::test]
async fn identical_media_resolution_is_single_flight_within_one_prepared_call() {
    let body: bytes::Bytes = bytes::Bytes::from(b"same media".as_slice());
    let descriptor = descriptor(&body);
    let resolver = Arc::new(BlockingResolver {
        body,
        calls: AtomicUsize::new(0),
        started: Arc::new(Semaphore::new(0)),
        release: Arc::new(Semaphore::new(0)),
    });
    let context = PrepareContext::new(
        snapshot(),
        None,
        Some((resolver.clone(), descriptor.byte_len())),
    )
    .expect("context");

    let first = tokio::spawn({
        let context = context.clone();
        let descriptor = descriptor.clone();
        async move { context.resolve_media(&descriptor, AbortSignal::new()).await }
    });
    let second = tokio::spawn({
        let context = context.clone();
        let descriptor = descriptor.clone();
        async move { context.resolve_media(&descriptor, AbortSignal::new()).await }
    });

    resolver
        .started
        .acquire()
        .await
        .expect("one resolver call starts")
        .forget();
    resolver.release.add_permits(1);
    let (first, second) = tokio::join!(first, second);
    let first = first.expect("first task").expect("first media");
    let second = second.expect("second task").expect("second media");

    assert_eq!(resolver.calls.load(Ordering::SeqCst), 1);
    assert!(std::ptr::eq(first.as_ptr(), second.as_ptr()));
    let cached = context
        .resolve_media(&descriptor, AbortSignal::new())
        .now_or_never()
        .expect("cache hit completes immediately")
        .expect("completed cache hit");
    assert_eq!(first.as_ptr(), cached.as_ptr());
    assert_eq!(resolver.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_waiter_can_cancel_without_waiting_for_the_shared_media_read() {
    let body: bytes::Bytes = bytes::Bytes::from(b"cancelled waiter".as_slice());
    let descriptor = descriptor(&body);
    let resolver = Arc::new(BlockingResolver {
        body,
        calls: AtomicUsize::new(0),
        started: Arc::new(Semaphore::new(0)),
        release: Arc::new(Semaphore::new(0)),
    });
    let context = PrepareContext::new(
        snapshot(),
        None,
        Some((resolver.clone(), descriptor.byte_len())),
    )
    .expect("context");

    let first = tokio::spawn({
        let context = context.clone();
        let descriptor = descriptor.clone();
        async move { context.resolve_media(&descriptor, AbortSignal::new()).await }
    });
    resolver
        .started
        .acquire()
        .await
        .expect("shared resolver call starts")
        .forget();

    let waiter_abort = AbortSignal::new();
    let waiter = tokio::spawn({
        let context = context.clone();
        let descriptor = descriptor.clone();
        let abort = waiter_abort.clone();
        async move { context.resolve_media(&descriptor, abort).await }
    });
    waiter_abort.abort();
    let error = tokio::time::timeout(Duration::from_secs(1), waiter)
        .await
        .expect("cancelled waiter returns while shared read is pending")
        .expect("waiter task")
        .expect_err("waiter is cancelled");
    assert_eq!(error.kind(), ErrorKind::Cancelled);
    assert_eq!(resolver.calls.load(Ordering::SeqCst), 1);

    resolver.release.add_permits(1);
    first.await.expect("first task").expect("first media");
}

#[tokio::test]
async fn cancelling_the_first_waiter_does_not_cancel_the_shared_media_read() {
    let body: bytes::Bytes = bytes::Bytes::from(b"independent shared read".as_slice());
    let descriptor = descriptor(&body);
    let resolver = Arc::new(BlockingResolver {
        body,
        calls: AtomicUsize::new(0),
        started: Arc::new(Semaphore::new(0)),
        release: Arc::new(Semaphore::new(0)),
    });
    let context = PrepareContext::new(
        snapshot(),
        None,
        Some((resolver.clone(), descriptor.byte_len())),
    )
    .expect("context");

    let first_abort = AbortSignal::new();
    let first = tokio::spawn({
        let context = context.clone();
        let descriptor = descriptor.clone();
        let abort = first_abort.clone();
        async move { context.resolve_media(&descriptor, abort).await }
    });
    resolver
        .started
        .acquire()
        .await
        .expect("shared resolver call starts")
        .forget();
    let second = tokio::spawn({
        let context = context.clone();
        let descriptor = descriptor.clone();
        async move { context.resolve_media(&descriptor, AbortSignal::new()).await }
    });

    first_abort.abort();
    let error = tokio::time::timeout(Duration::from_secs(1), first)
        .await
        .expect("first waiter observes its cancellation")
        .expect("first task")
        .expect_err("first waiter is cancelled");
    assert_eq!(error.kind(), ErrorKind::Cancelled);
    resolver.release.add_permits(1);
    second.await.expect("second task").expect("second media");
    assert_eq!(resolver.calls.load(Ordering::SeqCst), 1);
}

#[derive(Debug)]
struct FlakyResolver {
    body: bytes::Bytes,
    calls: AtomicUsize,
}

impl MediaResolver for FlakyResolver {
    fn read(
        &self,
        _descriptor: MediaDescriptor,
        _abort: AbortSignal,
    ) -> AdapterFuture<Result<bytes::Bytes, AiError>> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let body = self.body.clone();
        Box::pin(async move {
            if call == 0 {
                Err(AiError::new(
                    ErrorKind::Artifact,
                    ErrorPhase::Send,
                    DispatchStatus::NotDispatched,
                    "transient resolver failure",
                )
                .expect("static error"))
            } else {
                Ok(body)
            }
        })
    }
}

#[tokio::test]
async fn absent_media_reports_cancellation_or_artifact_and_an_explicit_reader_still_runs() {
    let body = bytes::Bytes::from_static(b"one image");
    let key = descriptor(&body);
    let context = PrepareContext::new(snapshot(), None, None).unwrap();
    context.release_resolved_media();
    let abort = AbortSignal::new();
    let missing = context
        .resolve_media(&key, abort.clone())
        .await
        .unwrap_err();
    assert_eq!(
        (missing.kind(), missing.phase(), missing.dispatch_status()),
        (
            ErrorKind::Artifact,
            ErrorPhase::Send,
            DispatchStatus::NotDispatched
        )
    );
    abort.abort();
    assert_eq!(
        context.resolve_media(&key, abort).await.unwrap_err().kind(),
        ErrorKind::Cancelled
    );

    let reader = Arc::new(FlakyResolver {
        body: body.clone(),
        calls: AtomicUsize::new(1),
    });
    let context = PrepareContext::new(snapshot(), None, Some((reader.clone(), 0))).unwrap();
    assert_eq!(
        context
            .resolve_media(&key, AbortSignal::new())
            .await
            .unwrap(),
        body
    );
    assert_eq!(reader.calls.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn media_resolution_does_not_cache_failures_or_cross_prepared_calls() {
    let body: bytes::Bytes = bytes::Bytes::from(b"retry media".as_slice());
    let descriptor = descriptor(&body);
    let resolver = Arc::new(FlakyResolver {
        body,
        calls: AtomicUsize::new(0),
    });
    let first_call = PrepareContext::new(
        snapshot(),
        None,
        Some((resolver.clone(), descriptor.byte_len())),
    )
    .expect("first context");

    assert!(
        first_call
            .resolve_media(&descriptor, AbortSignal::new())
            .await
            .is_err()
    );
    first_call
        .resolve_media(&descriptor, AbortSignal::new())
        .await
        .expect("failure is retried");

    let second_call = PrepareContext::new(
        snapshot(),
        None,
        Some((resolver.clone(), descriptor.byte_len())),
    )
    .expect("second context");
    second_call
        .resolve_media(&descriptor, AbortSignal::new())
        .await
        .expect("another prepared call resolves independently");
    assert_eq!(resolver.calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn releasing_a_completed_media_cache_forces_a_fresh_read() {
    let body: bytes::Bytes = bytes::Bytes::from(b"released media".as_slice());
    let descriptor = descriptor(&body);
    let resolver = Arc::new(FlakyResolver {
        body,
        calls: AtomicUsize::new(1),
    });
    let context = PrepareContext::new(
        snapshot(),
        None,
        Some((resolver.clone(), descriptor.byte_len())),
    )
    .expect("context");

    context
        .resolve_media(&descriptor, AbortSignal::new())
        .await
        .expect("first resolution");
    context.release_resolved_media();
    context
        .resolve_media(&descriptor, AbortSignal::new())
        .await
        .expect("resolution after release");

    assert_eq!(resolver.calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn a_read_finishing_after_release_cannot_repopulate_the_cache() {
    let body = bytes::Bytes::from_static(b"pending at release");
    let key = descriptor(&body);
    let resolver = Arc::new(BlockingResolver {
        body,
        calls: AtomicUsize::new(0),
        started: Arc::new(Semaphore::new(0)),
        release: Arc::new(Semaphore::new(0)),
    });
    let context =
        PrepareContext::new(snapshot(), None, Some((resolver.clone(), key.byte_len()))).unwrap();
    let mut previous = Box::pin(context.resolve_media(&key, AbortSignal::new()));
    assert!(futures_util::poll!(previous.as_mut()).is_pending());
    context.release_resolved_media();
    let mut fresh = Box::pin(context.resolve_media(&key, AbortSignal::new()));
    assert!(futures_util::poll!(fresh.as_mut()).is_pending());
    assert_eq!(resolver.calls.load(Ordering::SeqCst), 2);
    resolver.release.add_permits(1);
    previous
        .await
        .expect("old waiter still receives its result");
    assert!(
        context
            .resolve_media(&key, AbortSignal::new())
            .now_or_never()
            .is_none(),
        "another caller must join the new read"
    );
    assert_eq!(resolver.calls.load(Ordering::SeqCst), 2);
    resolver.release.add_permits(1);
    fresh.await.expect("new lookup resolves independently");
}

#[tokio::test]
async fn media_resolution_rejects_declared_length_and_digest_mismatches() {
    let expected: bytes::Bytes = bytes::Bytes::from(b"expected body".as_slice());
    let descriptor = descriptor(&expected);
    for invalid in [
        bytes::Bytes::from(b"short".as_slice()),
        bytes::Bytes::from(b"tampered body".as_slice()),
    ] {
        let resolver = Arc::new(FlakyResolver {
            body: invalid,
            calls: AtomicUsize::new(1),
        });
        let context =
            PrepareContext::new(snapshot(), None, Some((resolver, descriptor.byte_len()))).unwrap();
        let error = context
            .resolve_media(&descriptor, AbortSignal::new())
            .await
            .expect_err("untrusted Media bytes must match the complete descriptor");
        assert_eq!(error.kind(), ErrorKind::Artifact);
    }
}
