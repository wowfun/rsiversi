use super::*;
use rsi_api_protocol::{ApiError, ApiOutput, ByteBudget, CallOrigin};
use rsi_history_api::ConversationIdentity;
use rsi_history_api::{QueryScope, Reply, Request, Scope};
async fn call(running: &RunningRsi, request: Request) -> Result<Reply, ApiError> {
    call_as(running, CallOrigin::Local, request).await
}
async fn call_as(
    running: &RunningRsi,
    origin: CallOrigin,
    request: Request,
) -> Result<Reply, ApiError> {
    let spec = request.spec();
    let input = ByteBudget::default().encode(&request, spec.maximum_request_bytes)?;
    let ApiOutput::Reply(output) = running
        .api_dispatch()
        .unwrap()
        .admit(&spec.call(), origin)?
        .invoke(input)
        .await?
    else {
        panic!("finite history reply")
    };
    let reply = serde_json::from_slice(output.json.as_bytes()).unwrap();
    rsi_history_api::validate_reply(&request, &reply)?;
    Ok(reply)
}

async fn check_assistant_original(running: &RunningRsi, scope: &Scope) {
    let Reply::Matches { matches, .. } = call(
        running,
        Request::Query {
            scope: QueryScope::Conversation {
                source: scope.clone(),
            },
            query: "hello".into(),
            after: None,
        },
    )
    .await
    .unwrap() else {
        panic!("assistant FTS matches")
    };
    let hit = matches.into_iter().next().expect("assistant response").hit;
    assert_eq!(
        hit.original.record.kind,
        rsi_agent_session_protocol::ReferenceContentKind::Assistant
    );
    let Reply::Original { text, .. } = call(
        running,
        Request::Read {
            scope: scope.clone(),
            hit,
            offset: 0,
        },
    )
    .await
    .unwrap() else {
        panic!("assistant original")
    };
    assert_eq!(text, "hello");
}

async fn check_streamed_label(running: &RunningRsi, scope: &Scope, expected: &str) {
    let ConversationIdentity::Native(id) = &scope.conversation else {
        panic!("native source")
    };
    let spec = rsi_history_api::search_stream();
    let request = rsi_history_api::SearchRequest {
        scope: QueryScope::Conversation {
            source: scope.clone(),
        },
        query: "inspect".into(),
        after: None,
        continuation: None,
    };
    let input = ByteBudget::default()
        .encode(&request, spec.maximum_request_bytes)
        .unwrap();
    let ApiOutput::Stream(mut stream) = running
        .api_dispatch()
        .unwrap()
        .admit(&spec.call(), CallOrigin::Local)
        .unwrap()
        .invoke(input)
        .await
        .unwrap()
    else {
        panic!("stream")
    };
    let message = stream.next().await.unwrap().unwrap();
    let rsi_history_api::SearchFrame::Matches { labels, .. } =
        serde_json::from_slice(message.json.as_bytes()).unwrap()
    else {
        panic!("expected native excerpt")
    };
    assert_eq!(labels.len(), 1);
    assert_eq!(labels[id].title.as_deref(), Some(expected));
    assert!(!labels[id].archived);
}

async fn check_live_rename(running: &RunningRsi, scope: &Scope) {
    use rsi_navigation_api::{NavigationOperation, RenameOutcome, RenameRequest};
    let ConversationIdentity::Native(id) = &scope.conversation else {
        panic!("native source")
    };
    let prompt = "inspect workspace context";
    let title = "New title after indexing";
    check_streamed_label(running, scope, prompt).await;
    let spec = NavigationOperation::Rename.spec();
    let request = RenameRequest {
        session: id.clone(),
        expected_title: Some(prompt.into()),
        title: title.into(),
    };
    let input = ByteBudget::default()
        .encode(&request, spec.maximum_request_bytes)
        .unwrap();
    let ApiOutput::Reply(receipt) = running
        .api_dispatch()
        .unwrap()
        .admit(&spec.call(), CallOrigin::Local)
        .unwrap()
        .invoke(input)
        .await
        .unwrap()
    else {
        panic!("rename receipt")
    };
    assert_eq!(
        serde_json::from_slice::<RenameOutcome>(receipt.json.as_bytes()).unwrap(),
        RenameOutcome::Applied
    );
    check_streamed_label(running, scope, title).await;
}

async fn check_discovery_continuation(running: &RunningRsi, range: QueryScope) {
    let Reply::Progress { progress, .. } = call(
        running,
        Request::Discover {
            scope: range.clone(),
            after: None,
        },
    )
    .await
    .unwrap() else {
        panic!("progress")
    };
    assert_eq!(progress.visible_sources, 1);
    assert!(progress.discovery_complete && progress.pending_sources == 1);
    let token = progress.continuation.unwrap();
    let foreign = CallOrigin::Device(rsi_api_protocol::AuthenticatedDevice::new(
        rsi_api_protocol::DeviceId::from_bytes([7; 16]),
        tokio_util::sync::CancellationToken::new(),
    ));
    assert!(
        matches!(call_as(running, foreign, Request::Discover { scope: range.clone(), after: Some(token.clone()) }).await, Err(ApiError::Invalid(reason)) if reason.contains("Stale discovery"))
    );
    assert!(
        matches!(call(running, Request::Discover { scope: QueryScope::AccessibleHost, after: Some(token.clone()) }).await, Err(ApiError::Invalid(reason)) if reason.contains("Stale discovery"))
    );
    let Reply::Progress { progress, .. } = call(
        running,
        Request::Discover {
            scope: range.clone(),
            after: Some(token.clone()),
        },
    )
    .await
    .unwrap() else {
        panic!("progress")
    };
    assert_eq!(progress.visible_sources, 1);
    assert!(progress.discovery_complete && progress.pending_sources > 0);
    assert!(
        matches!(call(running, Request::Discover { scope: range.clone(), after: Some(token) }).await, Err(ApiError::Invalid(reason)) if reason.contains("Stale discovery"))
    );
    assert!(!progress.capacity_limited);
    let Reply::Matches {
        matches, progress, ..
    } = call(
        running,
        Request::Query {
            scope: range,
            query: "inspect".into(),
            after: None,
        },
    )
    .await
    .unwrap()
    else {
        panic!("query across every discovered source")
    };
    assert!(!matches.is_empty() && matches.len() <= 64);
    assert_eq!(progress.visible_sources, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[expect(
    clippy::too_many_lines,
    reason = "one public workflow retains exact source identities through mutation, retirement and cold recovery"
)]
async fn history_search_rereads_original_freezes_into_an_unpublished_draft_and_rebuilds_corrupt_cache()
 {
    let (endpoint, provider) = provider().await;
    let fixture = fixture(&endpoint);
    let profile = host_profile(&fixture);
    let running = RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &profile)
        .await
        .unwrap();
    let service = running.session_service().unwrap();
    let registry = running.workspace_registry().unwrap();
    let workspace = registry.get_or_create(&fixture.workspace).await.unwrap();
    let source = service
        .create(CreateSession {
            fork: None,
            workspace_id: workspace.id.clone(),
            session_id: SessionId::new("history-source").unwrap(),
            agent_preset_id: None,
        })
        .await
        .unwrap();
    let target = service
        .create(CreateSession {
            fork: None,
            workspace_id: workspace.id.clone(),
            session_id: SessionId::new("history-target").unwrap(),
            agent_preset_id: None,
        })
        .await
        .unwrap();
    run_message_to_terminal(&source, "history-first").await;
    let scope = Scope {
        workspace: rsi_workspace_protocol::WorkspaceKey::from_coordinates(&workspace.coordinates),
        conversation: ConversationIdentity::Native(
            source.header().await.unwrap().session_id().clone(),
        ),
    };
    let search = || Request::Query {
        scope: QueryScope::Conversation {
            source: scope.clone(),
        },
        query: "inspect".into(),
        after: None,
    };
    let Reply::Matches {
        progress,
        matches: hits,
        ..
    } = call(&running, search()).await.unwrap()
    else {
        panic!("hits")
    };
    assert!(hits.is_empty());
    assert_eq!(progress.pending_sources, 1);
    let Reply::Coverage { coverage } = call(
        &running,
        Request::Advance {
            scope: scope.clone(),
        },
    )
    .await
    .unwrap() else {
        panic!("coverage")
    };
    assert!(!coverage.has_more);
    assert_eq!(coverage.omissions, "0");
    let Reply::Matches { matches: hits, .. } = call(&running, search()).await.unwrap() else {
        panic!("hits")
    };
    assert!(!hits.is_empty());
    let hit = hits[0].hit.clone();
    assert_eq!(
        hit.original.record.kind,
        rsi_agent_session_protocol::ReferenceContentKind::Human
    );
    let Reply::Original { text, .. } = call(
        &running,
        Request::Read {
            scope: scope.clone(),
            hit: hit.clone(),
            offset: 0,
        },
    )
    .await
    .unwrap() else {
        panic!("original")
    };
    assert_eq!(text, "inspect workspace context");
    check_assistant_original(&running, &scope).await;
    check_live_rename(&running, &scope).await;
    let target_id = target.header().await.unwrap().session_id().clone();
    let freeze = || Request::Freeze {
        scope: scope.clone(),
        hit: hit.clone(),
        target: target_id.clone(),
        start: 0,
        end: 7,
    };
    let Reply::Frozen { reference } = call(&running, freeze()).await.unwrap() else {
        panic!("frozen")
    };
    assert_eq!(reference.preview, "inspect");
    target
        .preview_reference(reference.clone(), 0, 65536)
        .await
        .unwrap();
    let mut forged = hit.clone();
    forged.original.text_sha256 = "a".repeat(64);
    assert!(
        call(
            &running,
            Request::Read {
                scope: scope.clone(),
                hit: forged,
                offset: 0
            }
        )
        .await
        .is_err()
    );
    let foreign_dir = fixture.temporary.path().join("foreign-history");
    std::fs::create_dir(&foreign_dir).unwrap();
    let foreign = registry.get_or_create(&foreign_dir).await.unwrap();
    let foreign_target = service
        .create(CreateSession {
            fork: None,
            workspace_id: foreign.id.clone(),
            session_id: SessionId::new("history-cross-project-target").unwrap(),
            agent_preset_id: None,
        })
        .await
        .unwrap();
    let Reply::Frozen {
        reference: cross_project,
    } = call(
        &running,
        Request::Freeze {
            scope: scope.clone(),
            hit: hit.clone(),
            target: foreign_target.header().await.unwrap().session_id().clone(),
            start: 0,
            end: 7,
        },
    )
    .await
    .unwrap()
    else {
        panic!("cross-project capture")
    };
    assert_eq!(
        foreign_target
            .preview_reference(cross_project, 0, 65536)
            .await
            .unwrap()
            .text,
        "inspect"
    );
    let mut continuation = None;
    let suffix = foreign_target
        .capture_reference(source.header().await.unwrap().session_id().clone())
        .await
        .unwrap();
    assert!(
        foreign_target
            .preview_reference(suffix, 0, 65536)
            .await
            .unwrap()
            .text
            .contains("inspect")
    );
    for _ in 0..16 {
        let Reply::Progress { progress, .. } = call(
            &running,
            Request::Discover {
                scope: QueryScope::AccessibleHost,
                after: continuation,
            },
        )
        .await
        .unwrap() else {
            panic!("source discovery")
        };
        continuation = progress.continuation;
        if continuation.is_none() {
            break;
        }
    }
    assert!(
        continuation.is_none(),
        "finite native discovery and indexing terminate"
    );
    let Reply::Matches { matches, .. } = call(
        &running,
        Request::Query {
            scope: QueryScope::AccessibleHost,
            query: "inspect".into(),
            after: None,
        },
    )
    .await
    .unwrap() else {
        panic!("global candidates")
    };
    assert!(matches.iter().any(|m| m.scope == scope && m.hit == hit));
    let Reply::Progress { sources, next, .. } = call(
        &running,
        Request::Reset {
            scope: QueryScope::Workspace {
                workspace: rsi_workspace_protocol::WorkspaceKey::from_coordinates(
                    &workspace.coordinates,
                ),
            },
            after: None,
        },
    )
    .await
    .unwrap() else {
        panic!("workspace reset")
    };
    assert!(next.is_none());
    assert!(sources.iter().all(|s| s.coverage.indexed_through == "0"));
    let Reply::Matches { matches, .. } = call(
        &running,
        Request::Query {
            scope: QueryScope::Workspace {
                workspace: rsi_workspace_protocol::WorkspaceKey::from_coordinates(
                    &workspace.coordinates,
                ),
            },
            query: "inspect".into(),
            after: None,
        },
    )
    .await
    .unwrap() else {
        panic!("reset search")
    };
    assert!(matches.is_empty());
    assert!(
        call(
            &running,
            Request::Reset {
                scope: QueryScope::AccessibleHost,
                after: None
            }
        )
        .await
        .is_err()
    );
    call(
        &running,
        Request::Advance {
            scope: scope.clone(),
        },
    )
    .await
    .unwrap();
    assert!(
        call(
            &running,
            Request::Advance {
                scope: Scope {
                    workspace: rsi_workspace_protocol::WorkspaceKey::from_coordinates(
                        &foreign.coordinates
                    ),
                    conversation: scope.conversation.clone()
                }
            }
        )
        .await
        .is_err()
    );
    run_message_to_terminal(&source, "history-growth").await;
    let Reply::Frozen { reference: again } = call(&running, freeze()).await.unwrap() else {
        panic!("frozen")
    };
    assert_ne!(reference.snapshot.capture_id, again.snapshot.capture_id);
    let mut same_capture = again;
    same_capture
        .snapshot
        .capture_id
        .clone_from(&reference.snapshot.capture_id);
    assert_eq!(reference, same_capture);
    let Reply::Matches { progress, .. } = call(&running, search()).await.unwrap() else {
        panic!("hits")
    };
    assert_eq!(progress.pending_sources, 1);
    // Exercise an actual FTS candidate beyond the old latest-1024-Facts boundary.
    for turn in 0..110 {
        run_message_to_terminal(&source, &format!("history-old-hit-{turn}")).await;
    }
    let mut indexed = false;
    for _ in 0..32 {
        let Reply::Coverage { coverage } = call(
            &running,
            Request::Advance {
                scope: scope.clone(),
            },
        )
        .await
        .unwrap() else {
            panic!("coverage")
        };
        if !coverage.has_more {
            indexed = true;
            break;
        }
    }
    assert!(
        indexed,
        "finite source should finish indexing within 8192 records"
    );
    let Reply::Matches {
        progress,
        matches: hits,
        next,
    } = call(&running, search()).await.unwrap()
    else {
        panic!("hits")
    };
    assert_eq!(progress.pending_sources, 0);
    let Reply::Progress { sources, .. } = call(
        &running,
        Request::Progress {
            scope: QueryScope::Conversation {
                source: scope.clone(),
            },
            after: None,
        },
    )
    .await
    .unwrap() else {
        panic!("expected source progress")
    };
    assert!(
        rsi_history_api::decimal(&sources[0].coverage.observed_through).unwrap()
            > hit.original.record.sequence + 1024
    );
    assert_eq!(
        hits.first().unwrap().hit.original.record,
        hit.original.record
    );
    assert!(
        next.is_some(),
        "more than 64 matching original messages need a bounded page"
    );
    let Reply::Frozen { reference: old } = call(
        &running,
        Request::Freeze {
            scope: scope.clone(),
            hit: hits[0].hit.clone(),
            target: target_id,
            start: 0,
            end: 7,
        },
    )
    .await
    .unwrap() else {
        panic!("frozen")
    };
    assert_eq!(old.preview, "inspect");
    assert_eq!(
        target.preview_reference(old, 0, 65536).await.unwrap().text,
        "inspect"
    );
    drop((source, target, foreign_target, service, registry));
    assert!(running.shutdown().await.is_clean());
    // Rebuilding this cache must leave durable Agent data untouched.
    let agent_db = fixture.paths.state().join("agent/sessions.sqlite3");
    // Keep an independent reader across boot and discovery so data_version
    // observes every Agent commit, including writes buffered in the WAL.
    // Shutdown may reclaim previously free SQLite pages.
    let probe = rusqlite::Connection::open_with_flags(
        &agent_db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let version = || {
        probe
            .query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    std::fs::write(
        fixture.paths.cache().join("history/v1/history.sqlite3"),
        b"not a SQLite cache",
    )
    .unwrap();
    let running = RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &profile)
        .await
        .unwrap();
    let Reply::Matches {
        progress,
        matches: hits,
        ..
    } = call(&running, search()).await.unwrap()
    else {
        panic!("hits")
    };
    assert_eq!(progress.pending_sources, 1);
    assert!(hits.is_empty());
    // Reuse the long original. Two 256-Fact windows cannot exhaust it.
    check_discovery_continuation(
        &running,
        QueryScope::Workspace {
            workspace: scope.workspace.clone(),
        },
    )
    .await;
    check_assistant_original(&running, &scope).await;
    assert_eq!(version(), before);
    drop(probe);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[expect(
    clippy::too_many_lines,
    reason = "one public workflow retains exact source identities through mutation, retirement and cold recovery"
)]
async fn history_observed_epoch_replacement_rejects_old_candidates_but_keeps_frozen_bytes() {
    use rsi_acp_protocol::{
        observation::{ConversationId, Status},
        service::{ExternalConversations as _, Setup},
    };
    let (endpoint, provider) = provider().await;
    let fixture = fixture(&endpoint);
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../fixtures/rsi/acp/agent.py")
        .canonicalize()
        .unwrap();
    let config = serde_json::json!({"directory":fixture.paths.state().join("acp"),"endpoints":[{"id":"history-peer","enabled":true,"cwd":fixture.workspace,"sandbox":"danger-full-access","launch":{"program":"/usr/bin/python3","arguments":["-u",script,fixture.workspace,"normal"],"environment":{"FIXTURE_SECRET":{"kind":"literal","value":"private-fixture-secret"}}},"mcp_servers":[{"name":"private","launch":{"program":"/usr/bin/python3","environment":{"MCP_SECRET":{"kind":"literal","value":"private-fixture-secret"}}}}]}]});
    let mut document: toml::Value =
        toml::from_str(&std::fs::read_to_string(&fixture.profile).unwrap()).unwrap();
    document["steps"].as_array_mut().unwrap().push(
        toml::Value::try_from(
            serde_json::json!({"kind":"patch","target":"rsi-acp","config":config}),
        )
        .unwrap(),
    );
    std::fs::write(&fixture.profile, toml::to_string(&document).unwrap()).unwrap();
    let daemon = DaemonFixture::new(&fixture).await;
    let direct = rsi_acp_api::Client::new(daemon.connection.api_client());
    let client = rsi_history_api::Client::new(daemon.connection.api_client());
    let id = ConversationId::new("history-observed").unwrap();
    direct.start(id.clone(), "history-peer").await.unwrap();
    direct.submit(&id, "human evidence").await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while direct.view(&id).await.unwrap().snapshot.status != Status::Completed {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let workspace = daemon
        .running
        .workspace_registry()
        .unwrap()
        .get_or_create(&fixture.workspace)
        .await
        .unwrap();
    let target = daemon
        .running
        .session_service()
        .unwrap()
        .create(CreateSession {
            fork: None,
            workspace_id: workspace.id.clone(),
            session_id: SessionId::new("observed-target").unwrap(),
            agent_preset_id: None,
        })
        .await
        .unwrap();
    let scope = Scope {
        workspace: rsi_workspace_protocol::WorkspaceKey::from_coordinates(&workspace.coordinates),
        conversation: ConversationIdentity::External(id.clone()),
    };
    client
        .call(Request::Advance {
            scope: scope.clone(),
        })
        .await
        .unwrap();
    let Reply::Matches { matches: hits, .. } = client
        .call(Request::Query {
            scope: QueryScope::Conversation {
                source: scope.clone(),
            },
            query: "fixture-output".into(),
            after: None,
        })
        .await
        .unwrap()
    else {
        panic!("hits")
    };
    assert_eq!(hits.len(), 1);
    let hit = hits[0].hit.clone();
    let Reply::Frozen { reference } = client
        .call(Request::Freeze {
            scope: scope.clone(),
            hit: hit.clone(),
            target: target.header().await.unwrap().session_id().clone(),
            start: 0,
            end: 7,
        })
        .await
        .unwrap()
    else {
        panic!("frozen")
    };
    assert_eq!(reference.preview, "fixture");
    let old = direct.view(&id).await.unwrap().snapshot.epoch;
    direct.close(&id).await.unwrap();
    let loaded = direct.reconnect(&id, Setup::Load).await.unwrap();
    assert!(loaded.epoch > old);
    assert!(
        client
            .call(Request::Read {
                scope: scope.clone(),
                hit,
                offset: 0
            })
            .await
            .is_err()
    );
    assert_eq!(
        target
            .preview_reference(reference, 0, 65536)
            .await
            .unwrap()
            .text,
        "fixture"
    );
    let Reply::Matches {
        progress,
        matches: hits,
        ..
    } = client
        .call(Request::Query {
            scope: QueryScope::Conversation {
                source: scope.clone(),
            },
            query: "replayed".into(),
            after: None,
        })
        .await
        .unwrap()
    else {
        panic!("hits")
    };
    assert_eq!(progress.pending_sources, 1);
    assert!(hits.is_empty());
    let mut frames = client
        .search(rsi_history_api::SearchRequest {
            scope: QueryScope::Conversation { source: scope },
            query: "replayed".into(),
            after: None,
            continuation: None,
        })
        .await
        .unwrap();
    let rsi_history_api::SearchFrame::Matches { matches, labels } =
        frames.next().await.unwrap().unwrap()
    else {
        panic!("expected replayed match")
    };
    assert_eq!(matches.len(), 1);
    assert!(labels.is_empty());
    let first = &matches[0].highlights[0];
    assert_eq!(first.end - first.start, "replayed".len());
    let rsi_history_api::SearchFrame::Done { progress, next } =
        frames.next().await.unwrap().unwrap()
    else {
        panic!("expected complete page")
    };
    assert_eq!(progress.pending_sources, 0);
    assert_eq!(progress.visible_sources, 1);
    assert!(next.is_none());
    assert!(frames.next().await.is_none());
    drop(frames);
    direct.close(&id).await.unwrap();
    drop((target, client, direct));
    daemon.shutdown().await;
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn imported_history_resumes_from_the_saved_workspace_without_running_its_replies() {
    use rsi_agent_session_protocol::ImportedReply;
    use rsi_session_protocol::{ChatExchange, ChatImport};
    let (endpoint, requests, provider) = capturing_provider().await;
    let fixture = fixture(&endpoint);
    let boot = || RunningRsi::boot(composition(fixture.paths.clone()), &fixture.profile);
    let host = boot().await.unwrap();
    let workspace = host
        .workspace_registry()
        .unwrap()
        .get_or_create(&fixture.workspace)
        .await
        .unwrap()
        .id;
    let service = host.session_service().unwrap();
    let limits = service.chat_import_limits().await.unwrap().unwrap();
    assert_eq!(limits.max_sessions, 1000);
    assert_eq!(
        limits.max_conversation_bytes,
        rsi_session_protocol::MAXIMUM_CHAT_IMPORT_BYTES
    );
    let make = || ChatImport {
        workspace_id: workspace.clone(),
        created_at_ms: 10,
        title: Some("Imported conversation 这是一个来自归档的标题".into()),
        exchanges: vec![
            ChatExchange {
                asked_at_ms: 11,
                ended_at_ms: 13,
                question: "ARCHIVE_QUESTION".into(),
                reply: ImportedReply::Answer {
                    text: "ARCHIVE_ANSWER".into(),
                    reasoning: Some("PRIVATE_THOUGHT".into()),
                },
            },
            ChatExchange {
                asked_at_ms: 14,
                ended_at_ms: 17,
                question: "ARCHIVE_NEXT".into(),
                reply: ImportedReply::Unfinished {},
            },
        ],
    };
    let saved = service.import_chat(make()).await.unwrap();
    assert!(saved.enrolled);
    assert_ne!(
        service.import_chat(make()).await.unwrap().session_id,
        saved.session_id
    );
    assert!(requests.lock().unwrap().is_empty());
    drop(service);
    assert!(host.shutdown().await.is_clean());
    let host = boot().await.unwrap();
    let handle = host
        .session_service()
        .unwrap()
        .attach(&saved.session_id)
        .await
        .unwrap();
    let page = handle.conversation_history_before(None, 16).await.unwrap();
    assert!(!page.running && page.turn_usage.is_empty());
    assert_eq!((page.durable_seq, page.durable_control_seq), (2, 1));
    assert_eq!(page.entries.len(), 4);
    assert_eq!(
        page.entries[1].reasoning.as_deref(),
        Some("PRIVATE_THOUGHT")
    );
    assert!(page.entries[3].is_error);
    assert_imported_exports(&handle).await;
    run_message_with_text_to_terminal(&handle, "continue-import", "NEW_REQUEST").await;
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let messages = requests[0]["messages"].to_string();
        let mut rest = messages.as_str();
        for marker in [
            "ARCHIVE_QUESTION",
            "ARCHIVE_ANSWER",
            "ARCHIVE_NEXT",
            "NEW_REQUEST",
        ] {
            rest = rest
                .split_once(marker)
                .expect("imported context in order")
                .1;
        }
        assert!(!messages.contains("PRIVATE_THOUGHT"));
        assert!(!messages.contains("original reply"));
    }
    assert!(host.shutdown().await.is_clean());
    provider.abort();
}

async fn assert_imported_exports(handle: &Arc<dyn rsi_session_protocol::SessionHandle>) {
    use rsi_session_protocol::export::{ExportEvent, ExportFormat, ExportOptions};
    for format in [ExportFormat::Markdown, ExportFormat::Json] {
        for include in ["m", "r"] {
            let mut options = ExportOptions {
                format,
                ..Default::default()
            };
            options.select(include).unwrap();
            let mut export = handle.export(options).await.unwrap();
            let mut text = String::new();
            while let Some(item) = export.next().await {
                if let ExportEvent::Chunk { text: chunk, .. } = item.unwrap() {
                    text.push_str(&chunk);
                }
            }
            assert!(text.contains("ARCHIVE_QUESTION") && text.contains("ARCHIVE_ANSWER"));
            assert_eq!(text.contains("PRIVATE_THOUGHT"), include == "r");
            assert!(!text.contains("effect_id"));
        }
    }
}
