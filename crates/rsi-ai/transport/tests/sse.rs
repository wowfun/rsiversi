use bytes::Bytes;
use futures_util::{StreamExt, stream};
use rsi_ai_transport::{
    ByteStream, DEFAULT_SSE_FRAME_BYTES, MAX_HTTP_RESPONSE_ITEM_BYTES,
    MAX_PROVIDER_SSE_FRAME_BYTES, SseTermination, decode_sse,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

static OVERLAPPING_ADMISSION_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn chunks(parts: &[&str]) -> ByteStream {
    let chunks = parts
        .iter()
        .map(|part| Ok(Bytes::copy_from_slice(part.as_bytes())))
        .collect::<Vec<_>>();
    Box::pin(stream::iter(chunks))
}

fn observed_chunk(part: &'static str, observed: Arc<AtomicBool>) -> ByteStream {
    Box::pin(stream::once(async move {
        observed.store(true, Ordering::SeqCst);
        Ok(Bytes::from_static(part.as_bytes()))
    }))
}

fn bounded_owned_chunks(part: &str) -> ByteStream {
    let chunks = part
        .as_bytes()
        .chunks(MAX_HTTP_RESPONSE_ITEM_BYTES)
        .map(|chunk| Ok(Bytes::copy_from_slice(chunk)))
        .collect::<Vec<_>>();
    Box::pin(stream::iter(chunks))
}

async fn decoded(parts: Vec<Bytes>, termination: SseTermination) -> Vec<Result<String, String>> {
    decode_sse(
        Box::pin(stream::iter(parts.into_iter().map(Ok))),
        termination,
        DEFAULT_SSE_FRAME_BYTES,
    )
    .map(|value| {
        value
            .map(|value| value.as_str().to_owned())
            .map_err(|error| error.code().to_owned())
    })
    .collect()
    .await
}

#[tokio::test]
async fn framing_is_invariant_under_byte_partitions() {
    let small = b":\rdata:x\n\n";
    for cuts in 0..1_usize << (small.len() - 1) {
        let mut parts = Vec::new();
        let mut start = 0;
        for end in 1..small.len() {
            if cuts & (1 << (end - 1)) != 0 {
                parts.push(Bytes::copy_from_slice(&small[start..end]));
                start = end;
            }
        }
        parts.push(Bytes::copy_from_slice(&small[start..]));
        assert_eq!(
            decoded(parts, SseTermination::Eof).await,
            [Ok("x".into())],
            "partition {cuts}"
        );
    }
    for (input, termination) in [
        ("data: first\rdata: second\n\n", SseTermination::Eof),
        (
            ": 注释\r\ndata: 你好\rdata: second\n\ndata: next\r\n\r\ndata: [DONE]\n\n",
            SseTermination::DoneSentinel,
        ),
        ("data: incomplete", SseTermination::Eof),
        ("data: x\n\n", SseTermination::DoneSentinel),
    ] {
        let expected = decoded(vec![Bytes::copy_from_slice(input.as_bytes())], termination).await;
        for width in 1..=input.len() {
            let parts = input
                .as_bytes()
                .chunks(width)
                .flat_map(|chunk| [Bytes::copy_from_slice(chunk), Bytes::new()])
                .collect();
            assert_eq!(
                decoded(parts, termination).await,
                expected,
                "width {width}, {input:?}"
            );
        }
        for cut in 0..=input.len() {
            let parts = vec![
                Bytes::copy_from_slice(&input.as_bytes()[..cut]),
                Bytes::new(),
                Bytes::copy_from_slice(&input.as_bytes()[cut..]),
            ];
            assert_eq!(
                decoded(parts, termination).await,
                expected,
                "cut {cut}, {input:?}"
            );
        }
    }
}

#[tokio::test]
async fn sse_handles_fragmented_utf8_crlf_comments_and_multiline_data() {
    let mut values = decode_sse(
        chunks(&[
            ": keep-alive\r\nda",
            "ta: {\"text\":\"你\"}\r\ndata: second\r\n\r\ndata: [DO",
            "NE]\r\n\r\n",
        ]),
        SseTermination::DoneSentinel,
        DEFAULT_SSE_FRAME_BYTES,
    );

    assert_eq!(
        values.next().await.expect("event").expect("valid").as_str(),
        "{\"text\":\"你\"}\nsecond"
    );
    assert!(values.next().await.is_none());
}

#[tokio::test]
async fn done_terminated_sse_rejects_clean_eof_without_done() {
    let mut values = decode_sse(
        chunks(&["data: {\"ok\":true}\n\n"]),
        SseTermination::DoneSentinel,
        DEFAULT_SSE_FRAME_BYTES,
    );
    assert!(values.next().await.expect("data").is_ok());
    let error = values
        .next()
        .await
        .expect("error")
        .expect_err("missing done");
    assert_eq!(error.code(), "sse.missing_done");
    assert!(values.next().await.is_none());
}

#[tokio::test]
async fn eof_terminated_sse_accepts_a_final_complete_frame() {
    let mut values = decode_sse(
        chunks(&["event: response.completed\ndata: {\"type\":\"response.completed\"}\n\n"]),
        SseTermination::Eof,
        DEFAULT_SSE_FRAME_BYTES,
    );
    assert_eq!(
        values.next().await.expect("event").expect("valid").as_str(),
        "{\"type\":\"response.completed\"}"
    );
    assert!(values.next().await.is_none());
}

#[tokio::test]
async fn eof_terminated_sse_preserves_a_literal_done_event() {
    let mut values = decode_sse(
        chunks(&["data: [DONE]\n\n"]),
        SseTermination::Eof,
        DEFAULT_SSE_FRAME_BYTES,
    );

    assert_eq!(
        values.next().await.expect("event").expect("valid").as_str(),
        "[DONE]"
    );
    assert!(values.next().await.is_none());
}

#[tokio::test]
async fn frame_limit_counts_the_normalized_line_ending_across_http_items() {
    let limit = MAX_HTTP_RESPONSE_ITEM_BYTES + 128;
    let valid = format!("data: {}\r\n\r\n", "x".repeat(limit - "data: \n".len()));
    let mut values = decode_sse(bounded_owned_chunks(&valid), SseTermination::Eof, limit);
    let value = values.next().await.unwrap().unwrap();
    assert_eq!(value.as_str().len(), limit - "data: \n".len());
    assert!(values.next().await.is_none());
    let oversized = format!("data: {}\n\n", "x".repeat(limit - "data: ".len()));
    let mut values = decode_sse(bounded_owned_chunks(&oversized), SseTermination::Eof, limit);
    let error = values.next().await.expect("error").expect_err("oversized");
    assert_eq!(error.code(), "sse.frame_too_large");
}

#[tokio::test]
async fn invalid_utf8_in_data_or_ignored_fields_rejects_the_frame() {
    for wire in [
        &b": \xff\ndata: ok\n\n"[..],
        b"data: \xc3\ndata: \xa9\n\n",
        b"data: ok\nevent: \xff\n\n",
    ] {
        assert_eq!(
            decoded(vec![Bytes::from_static(wire)], SseTermination::Eof).await,
            [Err("sse.invalid_utf8".into())]
        );
    }
}

#[tokio::test]
async fn sse_rejects_one_oversized_transport_item_before_yielding_from_it() {
    let item = "data: x\n\n".repeat(MAX_HTTP_RESPONSE_ITEM_BYTES / "data: x\n\n".len() + 1);
    let body: ByteStream = Box::pin(stream::once(async move { Ok(Bytes::from(item)) }));
    let mut values = decode_sse(body, SseTermination::Eof, MAX_PROVIDER_SSE_FRAME_BYTES);

    let error = values
        .next()
        .await
        .expect("transport item error")
        .expect_err("one oversized transport item must not survive across decoder yields");
    assert_eq!(error.code(), "sse.transport_item_too_large");
    assert!(values.next().await.is_none());
}

#[tokio::test]
async fn sse_rejects_an_invalid_provider_frame_limit() {
    for invalid in [0, MAX_PROVIDER_SSE_FRAME_BYTES + 1] {
        let mut values = decode_sse(chunks(&[]), SseTermination::Eof, invalid);
        let error = values
            .next()
            .await
            .expect("error")
            .expect_err("invalid limit");
        assert_eq!(error.code(), "sse.invalid_frame_limit");
        assert!(values.next().await.is_none());
    }
}

#[tokio::test]
async fn sse_accepts_lone_cr_line_and_frame_terminators_across_chunks() {
    let mut values = decode_sse(
        chunks(&["data: first\rdata: sec", "ond\r", "\rdata: [DONE]\r\r"]),
        SseTermination::DoneSentinel,
        DEFAULT_SSE_FRAME_BYTES,
    );

    assert_eq!(
        values.next().await.expect("event").expect("valid").as_str(),
        "first\nsecond"
    );
    assert!(values.next().await.is_none());
}

#[tokio::test]
async fn empty_transport_item_preserves_pending_crlf_state() {
    let mut values = decode_sse(
        chunks(&["data: a\r", "", "\ndata: b\n\n"]),
        SseTermination::Eof,
        DEFAULT_SSE_FRAME_BYTES,
    );

    assert_eq!(
        values.next().await.expect("event").expect("valid").as_str(),
        "a\nb"
    );
    assert!(values.next().await.is_none());
}

#[tokio::test]
async fn overlapping_large_claims_do_not_serialize_small_frames() {
    let _exclusive = OVERLAPPING_ADMISSION_TEST_LOCK.lock().await;
    let overlapping_limit = MAX_PROVIDER_SSE_FRAME_BYTES / 2 + 1;
    let mut first = decode_sse(
        chunks(&["data: first\n\n"]),
        SseTermination::Eof,
        overlapping_limit,
    );
    let first_value = first.next().await.expect("first event").expect("valid");
    assert_eq!(first_value.as_str(), "first");

    let observed = Arc::new(AtomicBool::new(false));
    let second_observed = Arc::clone(&observed);
    let second = tokio::spawn(async move {
        let mut stream = decode_sse(
            observed_chunk("data: second\n\n", second_observed),
            SseTermination::Eof,
            overlapping_limit,
        );
        stream.next().await
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !observed.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("declared maxima must not prevent the second stream from polling its body");
    let second_value = second
        .await
        .expect("second task")
        .expect("second event")
        .expect("valid");
    assert_eq!(second_value.as_str(), "second");
}

#[tokio::test]
async fn overlapping_claims_can_both_grow_past_the_initial_unit() {
    let _exclusive = OVERLAPPING_ADMISSION_TEST_LOCK.lock().await;
    let overlapping_limit = MAX_PROVIDER_SSE_FRAME_BYTES / 2 + 1;
    let payload = "x".repeat(MAX_HTTP_RESPONSE_ITEM_BYTES + 1);
    let frame = format!("data: {payload}\n\n");
    let mut first = decode_sse(
        bounded_owned_chunks(&frame),
        SseTermination::Eof,
        overlapping_limit,
    );
    let first_value = first.next().await.expect("first event").expect("valid");
    assert_eq!(first_value.as_str().len(), payload.len());

    let second_frame = frame.clone();
    let second = tokio::spawn(async move {
        let mut stream = decode_sse(
            bounded_owned_chunks(&second_frame),
            SseTermination::Eof,
            overlapping_limit,
        );
        stream.next().await
    });
    let second_value = tokio::time::timeout(std::time::Duration::from_secs(2), second)
        .await
        .expect("second growing frame was serialized behind the first value")
        .expect("second task")
        .expect("second event")
        .expect("valid");
    assert_eq!(second_value.as_str().len(), payload.len());
}

#[tokio::test(start_paused = true)]
async fn idle_deadline_ignores_empty_chunks_and_partial_frames() {
    use std::time::Duration;
    for fragment in ["", "data: never complete"] {
        let body: ByteStream = Box::pin(stream::unfold(0, move |count| async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            Some((Ok(Bytes::from_static(fragment.as_bytes())), count + 1))
        }));
        let began = tokio::time::Instant::now();
        let mut decoded = rsi_ai_transport::decode_sse_with_idle(
            body,
            SseTermination::Eof,
            DEFAULT_SSE_FRAME_BYTES,
            Some(Duration::from_millis(100)),
        );
        assert_eq!(
            decoded.next().await.unwrap().unwrap_err().code(),
            "http.timeout"
        );
        assert_eq!(began.elapsed(), Duration::from_millis(100));
    }
}
#[tokio::test(start_paused = true)]
async fn heartbeat_renews_idle_allowance_and_local_backpressure_is_excluded() {
    use std::time::Duration;
    let body: ByteStream = Box::pin(stream::unfold(0, |count| async move {
        if count == 12 {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        let part = if count < 10 {
            ": keepalive\n\n"
        } else {
            "data: hello\n\n"
        };
        Some((Ok(Bytes::from_static(part.as_bytes())), count + 1))
    }));
    let began = tokio::time::Instant::now();
    let mut decoded = rsi_ai_transport::decode_sse_with_idle(
        body,
        SseTermination::Eof,
        DEFAULT_SSE_FRAME_BYTES,
        Some(Duration::from_millis(100)),
    );
    assert_eq!(decoded.next().await.unwrap().unwrap().as_str(), "hello");
    assert_eq!(began.elapsed(), Duration::from_millis(880));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(decoded.next().await.unwrap().unwrap().as_str(), "hello");
    assert!(decoded.next().await.is_none());
}
#[tokio::test(start_paused = true)]
async fn always_ready_empty_chunks_cannot_bypass_an_expired_idle_deadline() {
    use std::time::Duration;
    let body: ByteStream = Box::pin(stream::unfold(0, |count| async move {
        tokio::time::advance(Duration::from_millis(10)).await;
        Some((Ok(Bytes::new()), count + 1))
    }));
    let mut decoded = rsi_ai_transport::decode_sse_with_idle(
        body,
        SseTermination::Eof,
        DEFAULT_SSE_FRAME_BYTES,
        Some(Duration::from_millis(100)),
    );
    assert_eq!(
        decoded.next().await.unwrap().unwrap_err().code(),
        "http.timeout"
    );
}
