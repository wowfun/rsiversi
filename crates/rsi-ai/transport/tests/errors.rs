use bytes::Bytes;
use futures_util::{StreamExt, stream};
use rsi_ai_protocol::{AiError, DispatchStatus, ErrorKind, ErrorPhase, LanguageEvent};
use rsi_ai_transport::{
    HttpResponse, TransportError, language_response, provider_http_error, reclassify_context_limit,
    transport_body_error, transport_json_response_error, transport_stream_error,
};

fn response(status: u16, value: impl Into<Bytes>) -> HttpResponse {
    HttpResponse {
        status,
        headers: http::HeaderMap::new(),
        body: Box::pin(stream::iter([Ok(value.into())])),
    }
}

#[tokio::test(start_paused = true)]
async fn stalled_error_body_settles_with_received_status_and_retry_metadata() {
    let started = tokio::time::Instant::now();
    let error = tokio::time::timeout(
        std::time::Duration::from_secs(301),
        provider_http_error(
            HttpResponse {
                status: 429,
                headers: http::HeaderMap::from_iter([(
                    http::header::RETRY_AFTER,
                    http::HeaderValue::from_static("2"),
                )]),
                body: Box::pin(stream::pending()),
            },
            ErrorPhase::FirstEvent,
            "provider rejected the request",
            &["code"],
        ),
    )
    .await
    .expect("error-body read has its own finite deadline");
    assert_eq!(started.elapsed(), std::time::Duration::from_mins(5));
    assert_eq!(error.kind(), ErrorKind::RateLimited);
    assert_eq!(error.status(), Some(429));
    assert_eq!(error.dispatch_status(), DispatchStatus::Dispatched);
    assert_eq!(error.retry_after_ms(), Some(2000));
    assert_eq!(error.safe_summary(), "provider rejected the request");
}

#[tokio::test]
async fn a_failed_stream_keeps_the_request_id_without_success_status_or_retry_hints() {
    for explicit in [false, true] {
        let mut reply = response(200, "");
        reply
            .headers
            .insert("x-request-id", "req_success".parse().unwrap());
        reply.headers.insert("retry-after", "7".parse().unwrap());
        let mut events = language_response(reply, "rejected", &["code"], |_| {
            let error = AiError::new(
                ErrorKind::Transport,
                ErrorPhase::Stream,
                DispatchStatus::Dispatched,
                "interrupted",
            )
            .unwrap();
            Box::pin(stream::iter([if explicit {
                Ok(LanguageEvent::Failed {
                    error,
                    replay: None,
                })
            } else {
                Err(error)
            }]))
        })
        .await
        .unwrap();
        let (Err(error) | Ok(LanguageEvent::Failed { error, .. })) = events.next().await.unwrap()
        else {
            panic!("failure required")
        };
        assert_eq!(error.request_id(), Some("req_success"));
        assert_eq!(error.status(), None);
        assert_eq!(error.retry_after_ms(), None);
        assert_eq!(error.phase(), ErrorPhase::Stream);
        assert_eq!(error.kind(), ErrorKind::Transport);
    }
}

#[tokio::test]
async fn rejection_preserves_exact_dialect_codes_and_the_first_request_id() {
    let mut reply = response(
        413,
        r#"{"error":{"code":413,"status":"TOO_LARGE","type":"different"}}"#,
    );
    reply
        .headers
        .insert("request-id", "request-first".parse().unwrap());
    reply
        .headers
        .insert("x-request-id", "request-second".parse().unwrap());
    let error = provider_http_error(
        reply,
        ErrorPhase::FirstEvent,
        "rejected",
        &["code", "status"],
    )
    .await;
    assert_eq!(error.kind(), ErrorKind::InvalidRequest);
    assert_eq!(error.provider_code(), Some("TOO_LARGE"));
    assert_eq!(error.request_id(), Some("request-first"));
    assert_eq!(error.status(), Some(413));
    let mut reply = response(
        529,
        r#"{"error":{"code":"gateway_busy","type":"overloaded_error"}}"#,
    );
    reply
        .headers
        .insert("x-amzn-requestid", "request-third".parse().unwrap());
    let error =
        provider_http_error(reply, ErrorPhase::FirstEvent, "rejected", &["code", "type"]).await;
    assert_eq!(error.kind(), ErrorKind::Server);
    assert_eq!(error.provider_code(), Some("gateway_busy"));
    assert_eq!(error.request_id(), Some("request-third"));
}

#[tokio::test]
async fn invalid_identifiers_and_nonpositive_retry_hints_leave_the_http_failure_intact() {
    for (milliseconds, seconds, expected) in [
        ("1500", "7", Some(1500)),
        ("0", "7", None),
        ("-1", "7", None),
        ("invalid", "7", Some(7000)),
        ("invalid", "Thu, 01 Jan 1970 00:00:00 GMT", None),
        ("invalid", "soon", None),
    ] {
        let mut reply = response(429, r#"{"error":{"code":"invalid code","type":"other"}}"#);
        reply
            .headers
            .insert("x-request-id", "invalid id".parse().unwrap());
        reply
            .headers
            .insert("retry-after-ms", milliseconds.parse().unwrap());
        reply
            .headers
            .insert("retry-after", seconds.parse().unwrap());
        let error =
            provider_http_error(reply, ErrorPhase::FirstEvent, "rejected", &["code", "type"]).await;
        assert_eq!(error.kind(), ErrorKind::RateLimited);
        assert_eq!(error.status(), Some(429));
        assert_eq!(error.dispatch_status(), DispatchStatus::Dispatched);
        assert_eq!(error.request_id(), None);
        assert_eq!(error.provider_code(), None);
        assert_eq!(error.retry_after_ms(), expected);
    }
}

#[tokio::test]
async fn shared_http_error_mapping_preserves_provider_code_and_sanitizes_summary() {
    let error = provider_http_error(
        response(
            429,
            r#"{"error":{"message":"slow\u0000down","code":"rate_limit"}}"#,
        ),
        ErrorPhase::FirstEvent,
        "provider rejected the request",
        &["code"],
    )
    .await;

    assert_eq!(error.kind(), ErrorKind::RateLimited);
    assert_eq!(error.phase(), ErrorPhase::FirstEvent);
    assert_eq!(error.dispatch_status(), DispatchStatus::Dispatched);
    assert_eq!(error.status(), Some(429));
    assert_eq!(error.provider_code(), Some("rate_limit"));
    assert!(!error.safe_summary().contains('\0'));
}

#[tokio::test]
async fn shared_http_error_mapping_is_status_driven_and_preserves_provider_codes() {
    let ordinary_invalid_request = provider_http_error(
        response(
            400,
            r#"{"error":{"message":"bad request","code":"invalid_parameter"}}"#,
        ),
        ErrorPhase::FirstEvent,
        "provider rejected the request",
        &["code"],
    )
    .await;
    assert_eq!(ordinary_invalid_request.kind(), ErrorKind::InvalidRequest);

    let misleading_code = provider_http_error(
        response(
            404,
            r#"{"error":{"message":"missing","code":"context_length_exceeded"}}"#,
        ),
        ErrorPhase::FirstEvent,
        "provider rejected the request",
        &["code"],
    )
    .await;
    assert_eq!(misleading_code.kind(), ErrorKind::NotFound);
    assert_eq!(
        misleading_code.provider_code(),
        Some("context_length_exceeded")
    );
}

#[tokio::test]
async fn shared_context_limit_classification_preserves_validated_error_facts() {
    let error = provider_http_error(
        response(
            422,
            r#"{"error":{"message":"too long","code":"context_length_exceeded"}}"#,
        ),
        ErrorPhase::FirstEvent,
        "provider rejected the request",
        &["code"],
    )
    .await
    .with_retry_after_ms(17);
    let classified = reclassify_context_limit(error);

    assert_eq!(classified.kind(), ErrorKind::ContextLimit);
    assert_eq!(classified.status(), Some(422));
    assert_eq!(classified.provider_code(), Some("context_length_exceeded"));
    assert_eq!(classified.retry_after_ms(), Some(17));
    assert_eq!(classified.safe_summary(), "too long");
}

#[tokio::test]
async fn shared_http_error_mapping_distinguishes_quota_and_expired_remote_work() {
    let quota = provider_http_error(
        response(402, r#"{"error":{"message":"quota"}}"#),
        ErrorPhase::FirstEvent,
        "provider rejected the request",
        &["code"],
    )
    .await;
    assert_eq!(quota.kind(), ErrorKind::Quota);

    for (code, kind) in [
        ("insufficient_quota", ErrorKind::Quota),
        ("rate_limit", ErrorKind::RateLimited),
    ] {
        let body = serde_json::json!({"error":{"message":"insufficient_quota","code":code}});
        let reply = response(429, body.to_string());
        let error = provider_http_error(reply, ErrorPhase::FirstEvent, "rejected", &["code"]).await;
        assert_eq!(error.kind(), kind);
        assert_eq!(error.provider_code(), Some(code));
        assert_eq!(error.status(), Some(429));
    }

    let expired = provider_http_error(
        response(404, r#"{"error":{"message":"expired"}}"#),
        ErrorPhase::DeferredPoll,
        "provider rejected the request",
        &["code"],
    )
    .await;
    assert_eq!(expired.kind(), ErrorKind::RemoteExpired);
}

#[tokio::test]
async fn shared_http_error_mapping_never_panics_on_an_invalid_status_argument() {
    let error = provider_http_error(
        response(42, r#"{"error":{"message":"not HTTP"}}"#),
        ErrorPhase::FirstEvent,
        "provider rejected the request",
        &["code"],
    )
    .await;

    assert_eq!(error.kind(), ErrorKind::Transport);
    assert_eq!(error.status(), None);
}

#[test]
fn stream_transport_mapping_preserves_cancellation_and_timeout() {
    let cancelled = transport_stream_error(TransportError::new(
        "http.cancelled",
        "HTTP response body was cancelled",
    ));
    assert_eq!(cancelled.kind(), ErrorKind::Cancelled);

    let timed_out = transport_stream_error(TransportError::new(
        "http.timeout",
        "HTTP request timed out",
    ));
    assert_eq!(timed_out.kind(), ErrorKind::Timeout);
    assert_eq!(timed_out.provider_code(), Some("http.timeout"));

    let invalid = transport_stream_error(TransportError::new("invalid code\n", "invalid code"));
    assert_eq!(invalid.kind(), ErrorKind::Protocol);
    assert_eq!(invalid.dispatch_status(), DispatchStatus::Dispatched);
    assert_eq!(invalid.provider_code(), None);
}

#[test]
fn successful_response_limits_are_output_validation_not_transport_or_protocol() {
    let body = transport_body_error(TransportError::new(
        "http.body_too_large",
        "response body exceeds its byte bound",
    ));
    assert_eq!(body.kind(), ErrorKind::OutputValidation);
    assert_eq!(body.phase(), ErrorPhase::Assemble);

    let json = transport_json_response_error(TransportError::new(
        "json.extract_limit",
        "JSON item exceeds its byte bound",
    ));
    assert_eq!(json.kind(), ErrorKind::OutputValidation);
    assert_eq!(json.phase(), ErrorPhase::Assemble);

    let malformed = transport_json_response_error(TransportError::new(
        "json.extract",
        "JSON response is malformed",
    ));
    assert_eq!(malformed.kind(), ErrorKind::Protocol);
}
