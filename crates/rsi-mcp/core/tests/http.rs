mod support;
use rsi_mcp::{McpError, TransportConfig};
use serde_json::json;
use std::sync::{Arc, atomic::Ordering};
use support::*;
use tokio_util::sync::CancellationToken;
#[tokio::test]
async fn complete_discovery_preserves_metadata_and_credentials_are_resolved_for_each_request() {
    for sse in [false, true] {
        let fixture = HttpFixture::start(Mode {
            sse,
            ..Mode::default()
        })
        .await;
        let credentials = Arc::new(Credentials::default());
        let service = fixture.service(credentials.clone());
        let mut config = fixture.config();
        if let TransportConfig::StreamableHttp {
            credential, url, ..
        } = &mut config.servers[0].transport
        {
            if sse {
                *url = url.replace("127.0.0.1", "localhost");
            }
            *credential =
                Some(rsi_credentials_protocol::CredentialRef::new("rsi.mcp", "fixture").unwrap());
        }
        service.configure(config).await.unwrap();
        assert_eq!(
            service.manifest_snapshot().unwrap_err(),
            McpError::Disconnected
        );
        let frozen = service
            .refresh("fixture", None, CancellationToken::new())
            .await
            .unwrap();
        let snapshot = service.manifest_snapshot().unwrap();
        assert_eq!(
            snapshot,
            rsi_mcp::McpManifest {
                servers: vec![frozen.manifest().clone()]
            }
            .snapshot()
            .unwrap()
        );
        assert_eq!(
            frozen.tools[0].definition.extensions["_meta"]["exact"].to_string(),
            "18446744073709551615"
        );
        assert_eq!(
            service
                .call(
                    &frozen,
                    "echo",
                    json!({"message":"binary-free 中文"}),
                    None,
                    CancellationToken::new()
                )
                .await
                .unwrap()["content"][0]["text"],
            "binary-free 中文"
        );
        assert_eq!(
            service
                .resource(&frozen, "fixture://text", None, CancellationToken::new())
                .await
                .unwrap()["contents"][0]["text"],
            "Frozen-catalog resource 中文"
        );
        assert_eq!(
            service
                .resource(
                    &frozen,
                    "http://127.0.0.1/other",
                    None,
                    CancellationToken::new()
                )
                .await
                .unwrap_err(),
            McpError::NotFound
        );
        assert_eq!(
            credentials.resolutions.load(Ordering::Acquire),
            fixture.credentials_seen.load(Ordering::Acquire)
        );
        assert!(credentials.resolutions.load(Ordering::Acquire) >= 7);
        service.shutdown().await.unwrap();
        fixture.shutdown().await;
    }
}
#[tokio::test]
async fn reconnect_never_substitutes_old_schema_and_retains_last_verified_manifest() {
    let fixture = HttpFixture::start(Mode::default()).await;
    let service = fixture.service(Arc::new(Credentials::default()));
    service.configure(fixture.config()).await.unwrap();
    let old = service
        .refresh("fixture", None, CancellationToken::new())
        .await
        .unwrap();
    fixture.mode.lock().unwrap().changed = true;
    let new = service
        .refresh("fixture", None, CancellationToken::new())
        .await
        .unwrap();
    assert_ne!(old, new);
    assert_eq!(
        service
            .call(
                &old,
                "echo",
                json!({"message":"old"}),
                None,
                CancellationToken::new()
            )
            .await
            .unwrap_err(),
        McpError::CatalogChanged
    );
    assert_eq!(fixture.calls.load(Ordering::Acquire), 0);
    fixture.mode.lock().unwrap().oversize = true;
    assert_eq!(
        service
            .refresh("fixture", None, CancellationToken::new())
            .await
            .unwrap_err(),
        McpError::Capacity
    );
    assert_eq!(
        service.status()[0].last_verified_sha256,
        Some(new.sha256().to_owned())
    );
    assert_eq!(service.status()[0].error, Some(McpError::Capacity));
    assert!(service.manifest_snapshot().is_err());

    *fixture.mode.lock().unwrap() = Mode {
        wait_list: true,
        ..Mode::default()
    };
    let retry = service.refresh("fixture", None, CancellationToken::new());
    tokio::pin!(retry);
    tokio::select! {
        outcome = &mut retry => panic!("retry completed before discovery: {outcome:?}"),
        () = fixture.started.notified() => {}
    }
    let pending = service.status().remove(0);
    assert_eq!(pending.epoch, "4");
    assert_eq!(pending.last_verified_sha256.as_deref(), Some(new.sha256()));
    assert_eq!(pending.error, Some(McpError::Disconnected));
    assert_eq!(
        service.manifest_snapshot().unwrap_err(),
        McpError::Disconnected
    );
    fixture.release.notify_one();
    let verified = retry.await.unwrap();
    assert_eq!(verified, old);
    let ready = service.status().remove(0);
    assert!(ready.ready);
    assert_eq!(ready.epoch, pending.epoch);
    assert_eq!(ready.last_verified_sha256.as_deref(), Some(old.sha256()));
    service.shutdown().await.unwrap();
    fixture.shutdown().await;
}
#[tokio::test]
async fn list_changed_invalidates_the_idle_epoch_before_a_tool_can_start() {
    let fixture = HttpFixture::start(Mode {
        watch: true,
        ..Mode::default()
    })
    .await;
    let service = fixture.service(Arc::new(Credentials::default()));
    service.configure(fixture.config()).await.unwrap();
    let frozen = service
        .refresh("fixture", None, CancellationToken::new())
        .await
        .unwrap();
    fixture.events.send(()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while service.status()[0].ready {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        service
            .call(
                &frozen,
                "echo",
                json!({"message":"stale"}),
                None,
                CancellationToken::new()
            )
            .await
            .unwrap_err(),
        McpError::CatalogChanged
    );
    assert_eq!(fixture.calls.load(Ordering::Acquire), 0);
    service.shutdown().await.unwrap();
    fixture.shutdown().await;
}
#[tokio::test]
async fn cancellation_after_send_closes_epoch_and_does_not_replay_the_call() {
    let fixture = HttpFixture::start(Mode {
        wait_call: true,
        ..Mode::default()
    })
    .await;
    let service = Arc::new(fixture.service(Arc::new(Credentials::default())));
    service.configure(fixture.config()).await.unwrap();
    let frozen = service
        .refresh("fixture", None, CancellationToken::new())
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    let peer = service.clone();
    let schema = frozen.clone();
    let cancellation = cancel.clone();
    let call = tokio::spawn(async move {
        peer.call(
            &schema,
            "echo",
            json!({"message":"once"}),
            None,
            cancellation,
        )
        .await
    });
    fixture.started.notified().await;
    let overlap = service.call(
        &frozen,
        "echo",
        json!({"message":"overlap"}),
        None,
        CancellationToken::new(),
    );
    tokio::pin!(overlap);
    assert!(futures_util::poll!(&mut overlap).is_pending());
    cancel.cancel();
    assert_eq!(call.await.unwrap().unwrap_err(), McpError::OutcomeUnknown);
    assert_eq!(overlap.await.unwrap_err(), McpError::Disconnected);
    fixture.release.notify_one();
    assert_eq!(
        service
            .call(
                &frozen,
                "echo",
                json!({"message":"again"}),
                None,
                CancellationToken::new()
            )
            .await
            .unwrap_err(),
        McpError::Disconnected
    );
    assert_eq!(fixture.calls.load(Ordering::Acquire), 1);
    service.shutdown().await.unwrap();
    fixture.shutdown().await;
}
#[tokio::test]
async fn dropping_a_started_call_cancels_its_exchange_without_cancelling_its_parent() {
    let fixture = HttpFixture::start(Mode {
        wait_call: true,
        ..Mode::default()
    })
    .await;
    let service = fixture.service(Arc::new(Credentials::default()));
    service.configure(fixture.config()).await.unwrap();
    let parent = CancellationToken::new();
    let frozen = service
        .refresh("fixture", None, parent.clone())
        .await
        .unwrap();
    tokio::select! {
        result = service.call(&frozen, "echo", json!({"message":"once"}), None, parent.clone()) =>
            panic!("held request returned early: {result:?}"),
        () = fixture.started.notified() => {}
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while service.status()[0].ready {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!parent.is_cancelled());
    assert_eq!(service.status()[0].error, Some(McpError::Disconnected));
    fixture.release.notify_one();
    service.refresh("fixture", None, parent).await.unwrap();
    assert!(service.status()[0].ready);
    assert_eq!(fixture.calls.load(Ordering::Acquire), 1);
    service.shutdown().await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test]
async fn discovery_matches_exact_names_in_server_order_and_requires_all_selections() {
    let fixture = HttpFixture::start(Mode {
        tool_count: Some(4),
        ..Mode::default()
    })
    .await;
    let service = fixture.service(Arc::new(Credentials::default()));
    let mut config = fixture.config();
    config.servers[0].tools = vec!["extra3".into(), "echo".into()];
    service.configure(config).await.unwrap();
    let frozen = service
        .refresh("fixture", None, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        frozen
            .tools
            .iter()
            .map(|tool| (tool.definition.name.as_str(), tool.selected))
            .collect::<Vec<_>>(),
        [
            ("echo", true),
            ("extra1", false),
            ("extra2", false),
            ("extra3", true)
        ]
    );
    fixture.mode.lock().unwrap().tool_count = Some(3);
    assert_eq!(
        service
            .refresh("fixture", None, CancellationToken::new())
            .await
            .unwrap_err(),
        McpError::NotFound
    );
    assert!(service.manifest_snapshot().is_err());
    assert_eq!(
        service.status()[0].last_verified_sha256.as_deref(),
        Some(frozen.sha256())
    );
    service.shutdown().await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test]
async fn malformed_discovery_never_publishes_a_partial_manifest() {
    for mode in [
        Mode {
            wrong_id: true,
            ..Mode::default()
        },
        Mode {
            duplicate_cursor: true,
            ..Mode::default()
        },
        Mode {
            duplicate_tool: true,
            ..Mode::default()
        },
        Mode {
            changed_session: true,
            ..Mode::default()
        },
    ] {
        let fixture = HttpFixture::start(mode).await;
        let service = fixture.service(Arc::new(Credentials::default()));
        service.configure(fixture.config()).await.unwrap();
        assert_eq!(
            service
                .refresh("fixture", None, CancellationToken::new())
                .await
                .unwrap_err(),
            McpError::Protocol
        );
        assert!(service.manifest_snapshot().is_err());
        assert!(service.status()[0].last_verified_sha256.is_none());
        service.shutdown().await.unwrap();
        fixture.shutdown().await;
    }
}
#[tokio::test]
async fn remote_error_remains_explicit_and_does_not_discard_a_verified_connection() {
    let fixture = HttpFixture::start(Mode {
        remote_error: true,
        ..Mode::default()
    })
    .await;
    let service = fixture.service(Arc::new(Credentials::default()));
    service.configure(fixture.config()).await.unwrap();
    let frozen = service
        .refresh("fixture", None, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        service
            .call(
                &frozen,
                "echo",
                json!({"message":"failure"}),
                None,
                CancellationToken::new()
            )
            .await
            .unwrap_err(),
        McpError::RemoteError
    );
    assert!(service.status()[0].ready);
    service.shutdown().await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test]
async fn encoded_responses_fail_before_decoding_or_manifest_publication() {
    let fixture = HttpFixture::start(Mode {
        encoded_response: true,
        ..Mode::default()
    })
    .await;
    let service = fixture.service(Arc::new(Credentials::default()));
    service.configure(fixture.config()).await.unwrap();
    assert_eq!(
        service
            .refresh("fixture", None, CancellationToken::new())
            .await
            .unwrap_err(),
        McpError::Protocol
    );
    assert!(service.manifest_snapshot().is_err());
    assert_eq!(fixture.calls.load(Ordering::Acquire), 0);
    service.shutdown().await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test]
async fn removed_endpoint_invalidates_frozen_calls_without_dispatch() {
    let fixture = HttpFixture::start(Mode::default()).await;
    let service = fixture.service(Arc::new(Credentials::default()));
    service.configure(fixture.config()).await.unwrap();
    let frozen = service
        .refresh("fixture", None, CancellationToken::new())
        .await
        .unwrap();
    service
        .configure(rsi_mcp::McpConfig::default())
        .await
        .unwrap();
    assert_eq!(
        service
            .call(
                &frozen,
                "echo",
                json!({"message":"removed"}),
                None,
                CancellationToken::new()
            )
            .await
            .unwrap_err(),
        McpError::CatalogChanged
    );
    assert_eq!(
        service
            .refresh("fixture", None, CancellationToken::new())
            .await
            .unwrap_err(),
        McpError::NotFound
    );
    assert_eq!(fixture.calls.load(Ordering::Acquire), 0);
    service.shutdown().await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test]
async fn sse_exchange_and_watch_accept_legal_framing_independently_of_writes() {
    for modern in [false, true] {
        for ending in ["\n", "\r", "\r\n"] {
            for chunk in [1, usize::MAX] {
                let fixture = HttpFixture::start(Mode {
                    modern,
                    watch: true,
                    sse: true,
                    sse_ending: Some(ending),
                    sse_chunk: Some(chunk),
                    sse_bom: true,
                    sse_notifications: 65,
                    sse_tail: true,
                    ..Mode::default()
                })
                .await;
                let service = fixture.service(Arc::new(Credentials::default()));
                service.configure(fixture.config()).await.unwrap();
                let frozen = tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    service.refresh("fixture", None, CancellationToken::new()),
                )
                .await
                .unwrap()
                .unwrap();
                let result = tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    service.call(
                        &frozen,
                        "echo",
                        json!({"message":"中文"}),
                        None,
                        CancellationToken::new(),
                    ),
                )
                .await
                .unwrap()
                .unwrap();
                assert_eq!(result["content"][0]["text"], "中文");
                fixture.events.send(()).unwrap();
                tokio::time::timeout(std::time::Duration::from_secs(2), async {
                    while service.status()[0].ready {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
                assert_eq!(service.status()[0].error, Some(McpError::CatalogChanged));
                service.shutdown().await.unwrap();
                fixture.shutdown().await;
            }
        }
    }
}

#[tokio::test]
async fn streaming_watch_ignores_large_comment_traffic_but_remains_cancellable() {
    for modern in [false, true] {
        let fixture = HttpFixture::start(Mode {
            modern,
            watch: true,
            sse_padding: 100_000,
            sse_chunk: Some(usize::MAX),
            ..Mode::default()
        })
        .await;
        let service = fixture.service(Arc::new(Credentials::default()));
        service.configure(fixture.config()).await.unwrap();
        service
            .refresh("fixture", None, CancellationToken::new())
            .await
            .unwrap();
        fixture.events.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while service.status()[0].ready {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(service.status()[0].error, Some(McpError::CatalogChanged));
        service.shutdown().await.unwrap();
        fixture.shutdown().await;
    }
}

#[tokio::test]
#[ignore = "opt-in controlled single-flight measurement; no timing pass threshold"]
async fn measure_single_flight_busy_cancellation_and_rediscovery() {
    single_flight_cases(&[1, 2, 8, 32], true).await;
}

#[tokio::test]
async fn concurrent_call_waiting_and_cancelled_mutation_never_replay() {
    single_flight_cases(&[2], false).await;
}

async fn single_flight_cases(caller_counts: &[usize], report: bool) {
    for modern in [false, true] {
        for &callers in caller_counts {
            single_flight_case(modern, callers, report).await;
        }
    }
}

async fn single_flight_case(modern: bool, callers: usize, report: bool) {
    let fixture = HttpFixture::start(Mode {
        modern,
        wait_call: true,
        ..Mode::default()
    })
    .await;
    let credentials = Arc::new(Credentials::default());
    let service = Arc::new(fixture.service(credentials.clone()));
    let mut config = fixture.config();
    if let TransportConfig::StreamableHttp { credential, .. } = &mut config.servers[0].transport {
        *credential =
            Some(rsi_credentials_protocol::CredentialRef::new("rsi.mcp", "fixture").unwrap());
    }
    service.configure(config).await.unwrap();
    let frozen = service
        .refresh("fixture", None, CancellationToken::new())
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    let running = {
        let service = service.clone();
        let frozen = frozen.clone();
        let stop = cancel.clone();
        tokio::spawn(async move {
            service
                .call(&frozen, "echo", json!({"message":"mutation"}), None, stop)
                .await
        })
    };
    fixture.started.notified().await;
    let mut waiting = Vec::new();
    let mut busy_ns = Vec::new();
    for _ in 1..callers {
        let begin = std::time::Instant::now();
        let mut request = Box::pin(service.call(
            &frozen,
            "echo",
            json!({"message":"peer"}),
            None,
            CancellationToken::new(),
        ));
        match futures_util::poll!(request.as_mut()) {
            std::task::Poll::Pending => waiting.push(request),
            std::task::Poll::Ready(result) => {
                assert_eq!(result, Err(McpError::Busy));
                busy_ns.push(begin.elapsed().as_nanos());
            }
        }
    }
    let queued = waiting.len();
    assert_eq!(queued, callers.saturating_sub(1).min(8));
    busy_ns.sort_unstable();
    let begin = std::time::Instant::now();
    cancel.cancel();
    assert_eq!(running.await.unwrap(), Err(McpError::OutcomeUnknown));
    let cancel_ns = begin.elapsed().as_nanos();
    for request in waiting {
        assert_eq!(request.await, Err(McpError::Disconnected));
    }
    assert!(!service.status()[0].ready);
    assert_eq!(
        service
            .call(
                &frozen,
                "echo",
                json!({"message":"stale"}),
                None,
                CancellationToken::new()
            )
            .await,
        Err(McpError::Disconnected)
    );
    fixture.release.notify_one();
    fixture.mode.lock().unwrap().wait_call = false;
    let requests_before = credentials.resolutions.load(Ordering::Acquire);
    let begin = std::time::Instant::now();
    service
        .refresh("fixture", None, CancellationToken::new())
        .await
        .unwrap();
    let refresh_ns = begin.elapsed().as_nanos();
    let refresh_requests = credentials.resolutions.load(Ordering::Acquire) - requests_before;
    assert_eq!(
        fixture.calls.load(Ordering::Acquire),
        1,
        "dispatched mutation must never replay"
    );
    if report {
        eprintln!(
            "single_flight {}",
            json!({"modern":modern,"callers":callers,"admitted":1,"queued":queued,"busy":busy_ns.len(),"busy_ns":busy_ns,"cancel_ns":cancel_ns,"rediscovery_ns":refresh_ns,"rediscovery_requests":refresh_requests,"mutation_dispatches":1})
        );
    }
    service.shutdown().await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test]
async fn first_sse_response_survives_duplicate_and_mismatched_coalesced_tail() {
    for modern in [false, true] {
        let fixture = HttpFixture::start(Mode {
            modern,
            sse: true,
            sse_tail: true,
            sse_chunk: Some(usize::MAX),
            ..Mode::default()
        })
        .await;
        let service = fixture.service(Arc::new(Credentials::default()));
        service.configure(fixture.config()).await.unwrap();
        let frozen = service
            .refresh("fixture", None, CancellationToken::new())
            .await
            .unwrap();
        let value = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            service.call(
                &frozen,
                "echo",
                json!({"message":"first response"}),
                None,
                CancellationToken::new(),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(value.to_string().contains("first response"));
        assert!(!value.to_string().contains("poison"));
        assert_eq!(fixture.calls.load(Ordering::Acquire), 1);
        service.shutdown().await.unwrap();
        fixture.shutdown().await;
    }
}

#[tokio::test]
async fn sse_first_response_at_the_total_limit_ignores_coalesced_trailing_bytes() {
    let fixture = HttpFixture::start(Mode {
        modern: true,
        sse: true,
        sse_near_limit: true,
        sse_tail: true,
        sse_chunk: Some(usize::MAX),
        ..Mode::default()
    })
    .await;
    let service = fixture.service(Arc::new(Credentials::default()));
    service.configure(fixture.config()).await.unwrap();
    let manifest = service
        .refresh("fixture", None, CancellationToken::new())
        .await
        .unwrap();
    let value = service
        .call(
            &manifest,
            "echo",
            json!({"message":"near-limit"}),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(value["content"][0]["text"], "near-limit");
    service.shutdown().await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test]
async fn sse_prefix_overflow_still_rejects_without_publishing_a_catalog() {
    let fixture = HttpFixture::start(Mode {
        modern: true,
        sse: true,
        sse_padding: rsi_mcp::MAXIMUM_FRAME_BYTES / ": keepalive\n\n".len() + 1,
        sse_chunk: Some(usize::MAX),
        ..Mode::default()
    })
    .await;
    let service = fixture.service(Arc::new(Credentials::default()));
    service.configure(fixture.config()).await.unwrap();
    assert_eq!(
        service
            .refresh("fixture", None, CancellationToken::new())
            .await
            .unwrap_err(),
        McpError::Capacity
    );
    assert!(!service.status()[0].ready);
    service.shutdown().await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test]
async fn oversized_encoded_request_fails_before_http_dispatch_and_keeps_readiness() {
    let fixture = HttpFixture::start(Mode::default()).await;
    let service = fixture.service(Arc::new(Credentials::default()));
    service.configure(fixture.config()).await.unwrap();
    let manifest = service
        .refresh("fixture", None, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        service
            .call(
                &manifest,
                "echo",
                json!({"message":"x".repeat(rsi_mcp::MAXIMUM_FRAME_BYTES)}),
                None,
                CancellationToken::new()
            )
            .await,
        Err(McpError::Capacity)
    );
    assert_eq!(fixture.calls.load(Ordering::Acquire), 0);
    assert!(service.status()[0].ready);
    service.shutdown().await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test]
async fn connection_waiting_is_bounded_cancellable_and_preserves_prepared_order() {
    let fixture = HttpFixture::start(Mode {
        wait_call: true,
        ..Mode::default()
    })
    .await;
    let service = Arc::new(fixture.service(Arc::new(Credentials::default())));
    service.configure(fixture.config()).await.unwrap();
    let frozen = service
        .refresh("fixture", None, CancellationToken::new())
        .await
        .unwrap();
    let peer = service.clone();
    let schema = frozen.clone();
    let active = tokio::spawn(async move {
        peer.call(
            &schema,
            "echo",
            json!({"message":"active"}),
            None,
            CancellationToken::new(),
        )
        .await
    });
    fixture.started.notified().await;
    let tokens = (0..8).map(|_| CancellationToken::new()).collect::<Vec<_>>();
    let mut waiting = tokens
        .iter()
        .enumerate()
        .map(|(index, token)| {
            Box::pin(service.call(
                &frozen,
                "echo",
                json!({"message":format!("queued-{index}")}),
                None,
                token.clone(),
            ))
        })
        .collect::<Vec<_>>();
    for call in &mut waiting {
        assert!(futures_util::poll!(call.as_mut()).is_pending());
    }
    assert_eq!(
        service
            .call(
                &frozen,
                "echo",
                json!({"message":"overflow"}),
                None,
                CancellationToken::new()
            )
            .await
            .unwrap_err(),
        McpError::Busy
    );
    assert_eq!(fixture.calls.load(Ordering::Acquire), 1);
    tokens[0].cancel();
    assert_eq!(waiting.remove(0).await.unwrap_err(), McpError::Cancelled);
    drop(waiting.remove(0));
    // A rejected oversized payload must release its total-admission slot.
    assert_eq!(
        service
            .call(
                &frozen,
                "echo",
                json!({"message":"x".repeat(rsi_mcp_protocol::MAXIMUM_FRAME_BYTES)}),
                None,
                CancellationToken::new()
            )
            .await
            .unwrap_err(),
        McpError::Capacity
    );
    let mut last = Box::pin(service.call(
        &frozen,
        "echo",
        json!({"message":"last"}),
        None,
        CancellationToken::new(),
    ));
    assert!(futures_util::poll!(last.as_mut()).is_pending());
    fixture.mode.lock().unwrap().wait_call = false;
    fixture.release.notify_one();
    assert_eq!(
        active.await.unwrap().unwrap()["content"][0]["text"],
        "active"
    );
    for (index, call) in waiting.into_iter().enumerate() {
        assert_eq!(
            call.await.unwrap()["content"][0]["text"],
            format!("queued-{}", index + 2)
        );
    }
    assert_eq!(last.await.unwrap()["content"][0]["text"], "last");
    assert_eq!(fixture.calls.load(Ordering::Acquire), 8);
    service.shutdown().await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test]
async fn queued_business_call_keeps_its_original_deadline_after_dispatch() {
    let fixture = HttpFixture::start(Mode {
        wait_call: true,
        ..Mode::default()
    })
    .await;
    let service = Arc::new(fixture.service(Arc::new(Credentials::default())));
    service.configure(fixture.config()).await.unwrap();
    let frozen = service
        .refresh("fixture", None, CancellationToken::new())
        .await
        .unwrap();
    let peer = service.clone();
    let schema = frozen.clone();
    let first = tokio::spawn(async move {
        peer.call(
            &schema,
            "echo",
            json!({"message":"first"}),
            None,
            CancellationToken::new(),
        )
        .await
    });
    fixture.started.notified().await;
    tokio::time::pause();
    let peer = service.clone();
    let schema = frozen.clone();
    let mut second = Box::pin(async move {
        peer.call(
            &schema,
            "echo",
            json!({"message":"second"}),
            None,
            CancellationToken::new(),
        )
        .await
    });
    assert!(futures_util::poll!(second.as_mut()).is_pending());
    tokio::time::advance(std::time::Duration::from_secs(20)).await;
    fixture.release.notify_one();
    // Resume real I/O before waiting on the fixture socket; simulated time must
    // not auto-advance to the active deadline merely because the socket is idle.
    tokio::time::resume();
    first.await.unwrap().unwrap();
    let second = tokio::spawn(second);
    fixture.started.notified().await;
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(11)).await;
    assert_eq!(second.await.unwrap().unwrap_err(), McpError::OutcomeUnknown);
    tokio::time::resume();
    fixture.release.notify_one();
    assert_eq!(fixture.calls.load(Ordering::Acquire), 2);
    service.shutdown().await.unwrap();
    fixture.shutdown().await;
}
