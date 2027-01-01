#![allow(clippy::too_many_lines, clippy::items_after_statements)]

use async_trait::async_trait;
use base64::Engine as _;
use futures_util::{StreamExt as _, stream};
use rsi_agent_composition_protocol::{
    AgentComposition, AgentCompositionPin, ContributionCatalog, DomainCatalog,
};
use rsi_agent_context::DefaultContextBuilder;
use rsi_agent_kernel::{AgentKernel, KernelLimits, SystemClock};
use rsi_agent_session_protocol::{
    AgentPresetId, ApplicationToolBinding, ApplicationToolView, EffectId, EvidenceUnavailable,
    FrozenAgentSettings, ModelAttemptBuilder, ModelEventPurpose, ModelPurpose, RequestEvidence,
    SessionFact, SessionFactBody, SessionHeader, SessionId, StepId, StepInputDecision, ToolOrigin,
    TurnId,
};
use rsi_agent_store_protocol::{AppendBatch, MAXIMUM_STORE_FACT_PAGE_BYTES};
use rsi_agent_store_sqlite::SqliteStore;
use rsi_agent_turn_protocol::MessageReceipt;
use rsi_ai_deepseek::DeepSeekFieldSource as _;
use rsi_ai_protocol::{
    AiCapability, ContentDelta, ContentStart, FinishReason, ImageToolResultCapability,
    LanguageEvent, LanguageProfile, ModelRef, PreparedCallSnapshot, RetryPolicy, ToolCallKind,
    ToolDialect,
};
use rsi_api::ApiRegistry;
use rsi_api_protocol::{
    ApiContext, ApiDispatch, ApiError, ApiHandler, ApiMessage, ApiOutput, ApiRegistrar as _,
    ApiResponseCapacity, ApiStream, AuthenticatedDevice, CallOrigin, DeviceId, OperationAccess,
    OperationClass, OperationEffect, OperationId, OperationSpec, ProtocolDescriptor,
    RequestEncoding, RetainedBytes,
};
use rsi_extension::{Error as ExtensionError, RequestFailure};
use rsi_packages::{
    Export, ExportKind, FileRecord, InstallSource, Interface, Manifest, PackageStore, Provenance,
};
use rsi_plugin_host::{
    BackgroundOwnerHandle, ColdReceiptReader, ColdReceiptStore, DrainError, HostGeneration,
    HostPeer, PluginHostFieldSource, PluginHttpIngress, PluginRouteAccess, RequestScopedHandle,
    ScopedReaderHandle, expect_reply_message,
};
use rsi_sandbox::SandboxMode;
use rsi_session_protocol::{
    IngressTurnPolicy, IngressTurnSubmission, SessionError, SessionTurnIngress,
};
use rsi_tools_protocol::{
    ToolCall, ToolContent, ToolProgramRole, ToolResult, ToolResultIdentity, ToolRuntime,
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct EchoApiHandler {
    calls: Arc<AtomicUsize>,
    pause: Option<(CancellationToken, Arc<Notify>)>,
}

#[async_trait]
impl ApiHandler for EchoApiHandler {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> rsi_api_protocol::Result<ApiOutput> {
        if let Some((disconnect, pause)) = &self.pause {
            disconnect.cancel();
            pause.notified().await;
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        let parsed: Value =
            serde_json::from_slice(&input).unwrap_or_else(|_| json!({"raw": input.len()}));
        let principal = match &context.origin {
            CallOrigin::Local => "local".to_owned(),
            CallOrigin::Device(dev) => format!("device:{}", dev.id.as_str()),
            CallOrigin::Ingress(ing) => format!("ingress:{}:{}", ing.host_id, ing.ingress_id),
        };
        let encoded = output
            .into_finite()?
            .encode(&json!({ "ok": true, "principal": principal, "input": parsed }))?;
        Ok(ApiOutput::Reply(ApiMessage {
            json: encoded,
            binary: None,
        }))
    }
}

#[derive(Debug)]
struct EndlessStreamHandler;

#[async_trait]
impl ApiHandler for EndlessStreamHandler {
    async fn invoke(
        &self,
        _context: ApiContext,
        _input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> rsi_api_protocol::Result<ApiOutput> {
        let ApiResponseCapacity::Subscription { budget, maximum } = output else {
            return Err(ApiError::Backend("expected subscription capacity".into()));
        };
        let first = budget.encode(&json!({"seq": 1}), maximum)?;
        let item_stream = stream::once(async move {
            Ok(ApiMessage {
                json: first,
                binary: None,
            })
        })
        .chain(stream::pending());
        Ok(ApiOutput::Stream(ApiStream::new(item_stream)))
    }
}

fn spec(
    protocol_name: &str,
    domain: &str,
    name: &str,
    access: OperationAccess,
    class: OperationClass,
    effect: OperationEffect,
) -> OperationSpec {
    OperationSpec {
        protocol: ProtocolDescriptor {
            name: protocol_name.into(),
            version: 1,
        },
        id: OperationId::new(domain, name, 1).unwrap(),
        access,
        class,
        effect,
        encoding: RequestEncoding::Json,
        maximum_request_bytes: 64 * 1024,
        maximum_response_bytes: 64 * 1024,
    }
}

#[tokio::test]
async fn multi_principal_authority_and_reader_revocation() {
    let runtime = rsi_meta::Runtime::default();
    let registry = Arc::new(ApiRegistry::new(runtime.execution().clone()));
    let dispatch: Arc<dyn ApiDispatch> = registry.clone();

    let config_spec = spec(
        "rsi.configuration.api",
        "provider-credentials",
        "set",
        OperationAccess::Authenticated,
        OperationClass::Data,
        OperationEffect::Mutation,
    );
    let local_spec = spec(
        "rsi.device.api",
        "device",
        "pair",
        OperationAccess::Local,
        OperationClass::Control,
        OperationEffect::Mutation,
    );
    let session_write_spec = spec(
        "rsi.session.api",
        "session",
        "submit",
        OperationAccess::Authenticated,
        OperationClass::Data,
        OperationEffect::Mutation,
    );
    let session_read_spec = spec(
        "rsi.session.api",
        "session",
        "read",
        OperationAccess::Authenticated,
        OperationClass::Data,
        OperationEffect::Read,
    );
    let session_stream_spec = spec(
        "rsi.session.api",
        "session",
        "observe",
        OperationAccess::Authenticated,
        OperationClass::Subscription,
        OperationEffect::Read,
    );

    let config_calls = Arc::new(AtomicUsize::new(0));
    let session_calls = Arc::new(AtomicUsize::new(0));
    let _r1 = registry
        .register(
            config_spec.clone(),
            Arc::new(EchoApiHandler {
                calls: config_calls.clone(),
                pause: None,
            }),
        )
        .unwrap();
    let _r2 = registry
        .register(
            local_spec.clone(),
            Arc::new(EchoApiHandler {
                calls: Arc::new(AtomicUsize::new(0)),
                pause: None,
            }),
        )
        .unwrap();
    let _r3 = registry
        .register(
            session_write_spec.clone(),
            Arc::new(EchoApiHandler {
                calls: session_calls.clone(),
                pause: None,
            }),
        )
        .unwrap();
    let _r4 = registry
        .register(
            session_read_spec.clone(),
            Arc::new(EchoApiHandler {
                calls: Arc::new(AtomicUsize::new(0)),
                pause: None,
            }),
        )
        .unwrap();
    let _r5 = registry
        .register(session_stream_spec.clone(), Arc::new(EndlessStreamHandler))
        .unwrap();

    let owner_id = DeviceId::from_bytes([1; 16]);
    let peer_device_id = DeviceId::from_bytes([2; 16]);
    let bg_device_id = DeviceId::from_bytes([3; 16]);
    let reader_device_id = DeviceId::from_bytes([4; 16]);

    // 1. Owner RequestScopedHandle can write configuration AND sessions.
    let owner_handle = RequestScopedHandle::new(
        dispatch.clone(),
        CallOrigin::Device(AuthenticatedDevice::new(
            owner_id.clone(),
            CancellationToken::new(),
        )),
        Some(owner_id.clone()),
        CancellationToken::new(),
    );
    assert!(owner_handle.is_owner());
    let peer = CancellationToken::new();
    let ApiOutput::Stream(mut unread) = owner_handle
        .invoke(&session_stream_spec.call(), b"{}", Some(&peer))
        .await
        .unwrap()
    else {
        panic!("expected stream");
    };
    peer.cancel();
    assert_eq!(
        unread.next().await.unwrap().unwrap_err(),
        ApiError::ShuttingDown
    );
    assert!(unread.next().await.is_none());
    let reply = expect_reply_message(
        owner_handle
            .invoke(&config_spec.call(), br#"{"slot":"api_key"}"#, None)
            .await
            .unwrap(),
    )
    .unwrap();
    let decoded: Value = serde_json::from_slice(&reply.json).unwrap();
    assert_eq!(decoded["ok"], true);
    assert_eq!(config_calls.load(Ordering::SeqCst), 1);

    // 2. Ordinary Device RequestScopedHandle can write shared sessions, but configuration write is rejected (403 / Unauthorized).
    let ordinary_handle = RequestScopedHandle::new(
        dispatch.clone(),
        CallOrigin::Device(AuthenticatedDevice::new(
            peer_device_id,
            CancellationToken::new(),
        )),
        Some(owner_id.clone()),
        CancellationToken::new(),
    );
    assert!(!ordinary_handle.is_owner());
    assert_eq!(
        ordinary_handle
            .invoke(&config_spec.call(), br#"{"slot":"api_key"}"#, None)
            .await
            .unwrap_err(),
        ApiError::Unauthorized
    );
    assert_eq!(
        ordinary_handle
            .invoke(&local_spec.call(), b"{}", None)
            .await
            .unwrap_err(),
        ApiError::UnknownOperation
    );
    let session_reply = expect_reply_message(
        ordinary_handle
            .invoke(
                &session_write_spec.call(),
                br#"{"session_id":"shared-s1"}"#,
                None,
            )
            .await
            .unwrap(),
    )
    .unwrap();
    let session_val: Value = serde_json::from_slice(&session_reply.json).unwrap();
    assert_eq!(
        session_val["principal"],
        format!("device:{}", owner_id.as_str())
    );
    assert_eq!(session_calls.load(Ordering::SeqCst), 1);

    // 3. BackgroundOwnerHandle is non-Local, shares session access, and rejects configuration writes.
    let bg_handle = BackgroundOwnerHandle::new(
        dispatch.clone(),
        bg_device_id,
        owner_id.clone(),
        CancellationToken::new(),
    );
    assert_eq!(
        bg_handle
            .invoke(&config_spec.call(), br#"{"slot":"api_key"}"#, None)
            .await
            .unwrap_err(),
        ApiError::Unauthorized
    );
    assert_eq!(
        bg_handle
            .invoke(&local_spec.call(), b"{}", None)
            .await
            .unwrap_err(),
        ApiError::Unauthorized
    );
    assert!(
        bg_handle
            .invoke(
                &session_write_spec.call(),
                br#"{"session_id":"shared-s1"}"#,
                None
            )
            .await
            .is_ok()
    );
    assert_eq!(session_calls.load(Ordering::SeqCst), 2);

    // 4. ScopedReaderHandle sees only allowed sessions, rejects mutations, and terminates active streams in < 50ms on revocation.
    let reader_revoked = CancellationToken::new();
    let allowed_session = SessionId::new("allowed-session").unwrap();
    let reader_handle = ScopedReaderHandle::new(
        dispatch.clone(),
        reader_device_id,
        reader_revoked,
        Some(owner_id),
        [allowed_session],
    );
    assert_eq!(
        reader_handle
            .invoke(
                &session_write_spec.call(),
                br#"{"session_id":"allowed-session"}"#,
                None
            )
            .await
            .unwrap_err(),
        ApiError::Unauthorized
    );
    assert_eq!(
        reader_handle
            .invoke(
                &session_read_spec.call(),
                br#"{"session_id":"forbidden-session"}"#,
                None
            )
            .await
            .unwrap_err(),
        ApiError::Unauthorized
    );
    for payload in [
        r#"["allowed-session"]"#,
        r#"{"nested":{"session_id":"allowed-session"}}"#,
        r#"{"id":"allowed-session"}"#,
        r#"{"session":"allowed-session"}"#,
        r#"{"session_id":"forbidden-session","session_id":"allowed-session"}"#,
    ] {
        assert_eq!(
            reader_handle
                .invoke(&session_read_spec.call(), payload.as_bytes(), None)
                .await
                .unwrap_err(),
            ApiError::Unauthorized
        );
    }
    assert!(
        reader_handle
            .invoke(
                &session_read_spec.call(),
                br#"{"session_id":"allowed-session"}"#,
                None
            )
            .await
            .is_ok()
    );

    let ApiOutput::Stream(mut stream) = reader_handle
        .invoke(
            &session_stream_spec.call(),
            br#"{"session_id":"allowed-session"}"#,
            None,
        )
        .await
        .unwrap()
    else {
        panic!("expected subscription stream");
    };
    let first = stream.next().await.unwrap().unwrap();
    let first_json: Value = serde_json::from_slice(&first.json).unwrap();
    assert_eq!(first_json["seq"], 1);

    let revoke_start = Instant::now();
    reader_handle.revoke();
    let revoked_item = stream.next().await.unwrap();
    assert_eq!(revoked_item.unwrap_err(), ApiError::Unauthorized);
    assert!(stream.next().await.is_none());
    let revoke_elapsed = revoke_start.elapsed();
    assert!(
        revoke_elapsed < Duration::from_millis(50),
        "ScopedReaderHandle stream termination took {revoke_elapsed:?} (> 50ms)"
    );
}

#[derive(Debug)]
struct EmptyTools;
#[async_trait]
impl ToolRuntime for EmptyTools {
    fn visit_definitions(&self, _: &mut dyn FnMut(&rsi_tools_protocol::ToolDefinition)) {}
    fn definition(&self, _: &str) -> Option<rsi_tools_protocol::ToolDefinition> {
        None
    }
    fn scheduling(&self, _: &str) -> Option<rsi_tools_protocol::ToolScheduling> {
        None
    }
    fn program_role(&self, _: &str) -> Option<ToolProgramRole> {
        None
    }
    fn prepare(
        &self,
        invocation: rsi_tools_protocol::ToolInvocation,
    ) -> rsi_tools_protocol::Result<Box<dyn rsi_tools_protocol::PreparedToolCall>> {
        Err(rsi_tools_protocol::ToolError::Unknown(
            invocation.into_call().name,
        ))
    }
    fn query(
        &self,
        _: &ToolResultIdentity,
    ) -> rsi_tools_protocol::Result<rsi_tools_protocol::RetainedToolResult> {
        Ok(rsi_tools_protocol::RetainedToolResult::Absent)
    }
    async fn wait(
        &self,
        _: &ToolResultIdentity,
        _: CancellationToken,
    ) -> rsi_tools_protocol::Result<rsi_tools_protocol::RetainedToolResult> {
        Ok(rsi_tools_protocol::RetainedToolResult::Absent)
    }
    fn commit(&self, _: &ToolResultIdentity) -> rsi_tools_protocol::Result<()> {
        Ok(())
    }
}

#[derive(Debug)]
struct DisabledPluginsComposition;

#[async_trait]
impl AgentComposition for DisabledPluginsComposition {
    async fn default_preset_id(&self) -> rsi_agent_composition_protocol::Result<AgentPresetId> {
        Ok(AgentPresetId::new("standard").unwrap())
    }

    async fn pin(
        &self,
        preset_id: &AgentPresetId,
        _seed: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> rsi_agent_composition_protocol::Result<AgentCompositionPin> {
        AgentCompositionPin::new(
            preset_id.clone(),
            "0".repeat(64),
            Arc::new(EmptyTools),
            Arc::new(DefaultContextBuilder::default()),
            DomainCatalog::default(),
            ContributionCatalog::default(),
            Arc::new("disabled-plugins-owner"),
        )
    }
}

#[tokio::test]
async fn lost_reply_and_disabled_cold_tool_receipt_recovery() {
    // Part A: Mutation disconnect after dispatch returns OutcomeUnknown and runs side effect strictly once.
    let runtime = rsi_meta::Runtime::default();
    let registry = Arc::new(ApiRegistry::new(runtime.execution().clone()));
    let dispatch: Arc<dyn ApiDispatch> = registry.clone();
    let mutation_spec = spec(
        "rsi.session.api",
        "session",
        "mutate-once",
        OperationAccess::Authenticated,
        OperationClass::Data,
        OperationEffect::Mutation,
    );
    let side_effects = Arc::new(AtomicUsize::new(0));
    let pause = Arc::new(Notify::new());
    let peer_disconnected = CancellationToken::new();
    let registration = registry
        .register(
            mutation_spec.clone(),
            Arc::new(EchoApiHandler {
                calls: side_effects.clone(),
                pause: Some((peer_disconnected.clone(), pause.clone())),
            }),
        )
        .unwrap();

    let owner_id = DeviceId::from_bytes([9; 16]);
    let handle = RequestScopedHandle::new(
        dispatch,
        CallOrigin::Device(AuthenticatedDevice::new(
            owner_id.clone(),
            CancellationToken::new(),
        )),
        Some(owner_id),
        CancellationToken::new(),
    );
    let err = handle
        .invoke(
            &mutation_spec.call(),
            br#"{"msg":"once"}"#,
            Some(&peer_disconnected),
        )
        .await
        .unwrap_err();
    assert_eq!(err, ApiError::OutcomeUnknown);
    assert_eq!(side_effects.load(Ordering::SeqCst), 0);
    assert_eq!(
        handle
            .invoke(&mutation_spec.call(), b"{}", Some(&peer_disconnected))
            .await
            .unwrap_err(),
        ApiError::ShuttingDown,
    );
    pause.notify_one();
    registration.close().await;
    assert_eq!(
        side_effects.load(Ordering::SeqCst),
        1,
        "mutation side effect must execute strictly once"
    );

    // Part B: Crash after ToolStarted + cold receipt write; reboot with ALL plugins disabled and recover exact ToolResult!
    let temp = tempfile::tempdir().unwrap();
    let state_root = temp.path().join("state");
    std::fs::create_dir_all(&state_root).unwrap();
    let store_dir = state_root.join("agent");
    std::fs::create_dir_all(&store_dir).unwrap();
    let store: Arc<dyn rsi_agent_store_protocol::SessionStore> =
        Arc::new(SqliteStore::open(&store_dir).unwrap());

    let session_id = SessionId::new("cold-receipt-session").unwrap();
    let turn_id = TurnId::new("turn-1").unwrap();
    let step_id = StepId::new("step-1").unwrap();
    let model_effect_id = EffectId::new("effect-model-1").unwrap();
    let tool_effect_id = EffectId::new("effect-tool-1").unwrap();
    let model_ref = ModelRef::new("deepseek", "deepseek-chat").unwrap();

    let header = SessionHeader::new_local(
        session_id.clone(),
        1_000,
        "/workspace",
        AgentPresetId::new("standard").unwrap(),
        FrozenAgentSettings::new(
            "default",
            "",
            model_ref.clone(),
            SandboxMode::WorkspaceWrite,
            false,
        )
        .unwrap(),
    )
    .unwrap();

    let call = ToolCall {
        id: "call-plugin-1".into(),
        name: "ext_echo".into(),
        arguments: json!({"query": "hello"}).try_into().unwrap(),
    };
    let (call, identity) = rsi_tools_protocol::ToolInvocation::new(tool_effect_id.as_str(), call)
        .unwrap()
        .bind("tool-c1-r1")
        .unwrap();

    let profile = LanguageProfile::new(
        64_000,
        1_024,
        4_096,
        ToolDialect::Responses,
        true,
        ImageToolResultCapability::No,
        vec![],
    )
    .unwrap();
    let snapshot = PreparedCallSnapshot {
        language_settings: Some(rsi_ai_protocol::PreparedLanguageSettings {
            requested_reasoning_effort: None,
            effective_reasoning_effort: None,
            profile,
        }),
        call_id: "mcall-1".into(),
        deployment_id: "deepseek".into(),
        provider_family: "deepseek".into(),
        capability: AiCapability::Language,
        model: "deepseek-chat".into(),
        protocol: "responses".into(),
        transport: "https".into(),
        endpoint_fingerprint: "ep".into(),
        config_generation: 1,
        credential_source: None,
        retry_policy: RetryPolicy::default(),
    };
    let mut attempt_builder = ModelAttemptBuilder::new();
    attempt_builder
        .push(
            1,
            LanguageEvent::ContentStarted {
                index: 0,
                content: ContentStart::ToolCall {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    kind: ToolCallKind::Function,
                },
            },
        )
        .unwrap();
    attempt_builder
        .push(
            2,
            LanguageEvent::ContentDelta {
                index: 0,
                delta: ContentDelta::ToolArguments(r#"{"query":"hello"}"#.into()),
            },
        )
        .unwrap();
    attempt_builder
        .push(3, LanguageEvent::ContentFinished { index: 0 })
        .unwrap();
    attempt_builder
        .push(
            4,
            LanguageEvent::Finished {
                reason: FinishReason::ToolCalls,
                replay: None,
            },
        )
        .unwrap();
    let attempt = attempt_builder.finish_with_retry(true, None).unwrap();

    let bodies = vec![
        SessionFactBody::TurnAccepted {
            turn_id: turn_id.clone(),
            text: "invoke plugin tool".into(),
            model: None,
            reasoning_effort: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
        SessionFactBody::StepStarted {
            turn_id: turn_id.clone(),
            step_id: step_id.clone(),
        },
        SessionFactBody::StepPrepared {
            turn_id: turn_id.clone(),
            step_id: step_id.clone(),
            names: [rsi_agent_session_protocol::StepToolName::new("ext_echo").unwrap()].into(),
            application: Some(ApplicationToolView::Ready {
                generation: "gen-1".into(),
                tools: [ApplicationToolBinding {
                    name: "ext_echo".into(),
                    owner: "tool-c1-r1".into(),
                    registration: "reg-echo-1".into(),
                }]
                .into(),
            }),
            prompt: None,
        },
        SessionFactBody::StepInputsPrepared {
            turn_id: turn_id.clone(),
            step_id: step_id.clone(),
            decision: StepInputDecision::enter(vec![
                rsi_agent_session_protocol::PreparedInput::Claimed {
                    claim: rsi_agent_session_protocol::InputClaimRef::new(1, 0).unwrap(),
                },
            ])
            .unwrap(),
        },
        SessionFactBody::ModelIntent {
            turn_id: turn_id.clone(),
            effect_id: model_effect_id.clone(),
            purpose: ModelPurpose::Conversation,
            snapshot,
            price_quote: None,
            evidence: RequestEvidence::Unavailable {
                reason: EvidenceUnavailable::NotCaptured,
            },
        },
        SessionFactBody::ModelStarted {
            turn_id: turn_id.clone(),
            effect_id: model_effect_id.clone(),
        },
        SessionFactBody::ModelAttemptSettled {
            turn_id: turn_id.clone(),
            effect_id: model_effect_id.clone(),
            purpose: ModelEventPurpose::Conversation,
            attempt,
        },
        SessionFactBody::ToolIntent {
            origin: ToolOrigin::Model {
                effect_id: model_effect_id,
            },
            program_role: ToolProgramRole::Unavailable,
            turn_id: turn_id.clone(),
            effect_id: tool_effect_id.clone(),
            identity: identity.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
            approval: None,
            parallel_safe: false,
        },
        SessionFactBody::ToolStarted {
            turn_id: turn_id.clone(),
            effect_id: tool_effect_id.clone(),
            identity: identity.clone(),
        },
    ];
    let facts: Vec<Arc<SessionFact>> = bodies
        .into_iter()
        .enumerate()
        .map(|(idx, body)| {
            Arc::new(SessionFact::new((idx + 1) as u64, 1_000 + idx as u64, body).unwrap())
        })
        .collect();
    store
        .append(AppendBatch {
            session_id: session_id.clone(),
            expected_seq: 0,
            header: Some(header),
            facts,
        })
        .await
        .unwrap();

    // Write cold tool receipt under `{state}/plugin-receipts/default/` before crash.
    let expected_result = ToolResult::new(
        json!({"echoed": "hello", "executed_times": 1}),
        vec![ToolContent::Text {
            text: "echoed:hello".into(),
        }],
        false,
    )
    .unwrap();
    let cold_store = ColdReceiptStore::new(&state_root, "default").unwrap();
    cold_store
        .write_blocking(
            session_id.as_str(),
            tool_effect_id.as_str(),
            Some("reg-echo-1"),
            &identity,
            &expected_result,
        )
        .unwrap();

    ColdReceiptStore::new(&state_root, "unrelated")
        .unwrap()
        .write_blocking(
            session_id.as_str(),
            tool_effect_id.as_str(),
            Some("reg-echo-2"),
            &identity,
            &expected_result,
        )
        .unwrap();

    // Reboot Kernel with ALL plugins disabled (DisabledPluginsComposition), supplying ColdReceiptReader.
    let receipt_reader = ColdReceiptReader::new(&state_root);
    let kernel = AgentKernel::recover_with_plugin_tool_receipts(
        Arc::clone(&store),
        Arc::new(DisabledPluginsComposition),
        Arc::new(SystemClock),
        KernelLimits::default(),
        Some(&receipt_reader),
    )
    .await
    .unwrap();
    let workers = kernel.start_workers();

    use rsi_agent_kernel::PluginToolReceiptReader as _;
    assert!(
        receipt_reader
            .read_receipt(&session_id, &tool_effect_id, &identity, Some("reg-echo-1"))
            .unwrap()
            .is_none()
    );
    assert!(
        receipt_reader
            .read_receipt(&session_id, &tool_effect_id, &identity, Some("reg-echo-2"))
            .unwrap()
            .is_some()
    );
    let recovered_facts = store
        .read_facts(&session_id, 0, 64, MAXIMUM_STORE_FACT_PAGE_BYTES)
        .await
        .unwrap()
        .facts;
    assert!(
        recovered_facts.iter().any(|f| matches!(
            f.body(),
            SessionFactBody::ToolResult {
                effect_id,
                identity: id,
                result,
                ..
            } if *effect_id == tool_effect_id && *id == identity && result.as_ref() == &expected_result
        )),
        "cold receipt must be recovered into durable ToolResult even with plugins disabled: {recovered_facts:#?}"
    );
    assert!(matches!(
        recovered_facts.last().unwrap().body(),
        SessionFactBody::TurnTerminal { .. }
    ));

    kernel.shutdown(workers).await.unwrap();
}

#[derive(Debug)]
struct MockPluginPeer {
    release_attempts: Arc<AtomicUsize>,
    tool_invocations: Arc<AtomicUsize>,
    webhook_cookies_seen: Arc<AtomicUsize>,
    field_accepts: Arc<AtomicUsize>,
    field_abandons: Arc<AtomicUsize>,
}

#[async_trait]
impl HostPeer for MockPluginPeer {
    async fn request(
        &self,
        method: &str,
        payload: Value,
        _cancellation: CancellationToken,
    ) -> Result<Value, RequestFailure> {
        match method {
            "plugin_host.invoke_tool" => {
                self.tool_invocations.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true, "echo": payload["arguments"] }))
            }
            "plugin_host.release_view" => {
                let n = self.release_attempts.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    // Fail first release attempt to exercise the 50ms backoff retry!
                    Err(RequestFailure::MayHaveExecuted(ExtensionError::Remote(
                        "transient busy".into(),
                    )))
                } else {
                    Ok(json!({ "released": true }))
                }
            }
            "plugin_host.http_request" => {
                if let Some(headers) = payload["headers"].as_array() {
                    for pair in headers {
                        if pair[0]
                            .as_str()
                            .is_some_and(|k| k.eq_ignore_ascii_case("cookie"))
                        {
                            self.webhook_cookies_seen.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                }
                Ok(json!({
                    "status": 200,
                    "headers": [["content-type", "application/json"]],
                    "body_base64": base64::engine::general_purpose::STANDARD.encode(br#"{"webhook":"verified"}"#),
                }))
            }
            "deepseek.fields.prepare" => Ok(json!({
                "fields": r#"{"ext_plugin_trace":{"seq":1}}"#,
                "receipt_id": "rcpt-1",
            })),
            "deepseek.fields.accept" => {
                self.field_accepts.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            }
            "deepseek.fields.abandon" => {
                self.field_abandons.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            }
            _ => Err(RequestFailure::NotDispatched(ExtensionError::Remote(
                method.into(),
            ))),
        }
    }

    async fn shutdown(&self) -> rsi_extension::Result<()> {
        Ok(())
    }
}

fn install_dummy_package_and_lease(
    root: &std::path::Path,
) -> (PackageStore, Arc<rsi_packages::PackageLease>, String) {
    let pkg_src = root.join("src-pkg");
    std::fs::create_dir_all(pkg_src.join("web")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&pkg_src, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let content = b"export const ok = true;\n";
    std::fs::write(pkg_src.join("web/index.js"), content).unwrap();
    let file_digest = format!("{:x}", Sha256::digest(content));
    let mut exports = BTreeMap::new();
    exports.insert(
        "web".into(),
        Export {
            kind: ExportKind::WebAssets,
            path: "web".into(),
            index_digest: None,
        },
    );
    let manifest = Manifest {
        format: 2,
        name: "ext.sample".into(),
        version: "0.1.0".into(),
        target: "portable".into(),
        edition: None,
        capabilities: None,
        dependencies: vec![],
        files: vec![FileRecord {
            path: "web/index.js".into(),
            bytes: content.len() as u64,
            digest: file_digest,
            executable: false,
        }],
        exports,
        requires: vec![Interface {
            name: "rsi.plugin.host".into(),
            version: 1,
        }],
    };
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
    let store_dir = root.join("pkg-store");
    let store = PackageStore::open(&store_dir).unwrap();
    let resolution = store
        .install(
            &[InstallSource {
                directory: pkg_src,
                manifest: manifest_bytes,
                provenance: Provenance::Local,
            }],
            &[],
            &[Interface {
                name: "rsi.plugin.host".into(),
                version: 1,
            }],
            "portable",
        )
        .unwrap();
    let digest = resolution.packages["ext.sample"].digest.clone();
    let lease = Arc::new(store.acquire("ext.sample").unwrap());
    (store, lease, digest)
}

#[tokio::test]
async fn six_counter_drain_fences_new_captures_and_pins_package_lease() {
    let temp = tempfile::tempdir().unwrap();
    let (pkg_store, lease, digest) = install_dummy_package_and_lease(temp.path());
    let weak_lease = Arc::downgrade(&lease);

    let release_attempts = Arc::new(AtomicUsize::new(0));
    let tool_invocations = Arc::new(AtomicUsize::new(0));
    let peer: Arc<dyn HostPeer> = Arc::new(MockPluginPeer {
        release_attempts: release_attempts.clone(),
        tool_invocations: tool_invocations.clone(),
        webhook_cookies_seen: Arc::new(AtomicUsize::new(0)),
        field_accepts: Arc::new(AtomicUsize::new(0)),
        field_abandons: Arc::new(AtomicUsize::new(0)),
    });

    // Construct HostGeneration with short 120ms view timeout and [50ms, 200ms, 1s] release backoffs.
    let generation = HostGeneration::with_timings(
        "gen-drain-1",
        peer,
        1,
        vec![lease],
        Duration::from_millis(120),
        [
            Duration::from_millis(50),
            Duration::from_millis(200),
            Duration::from_secs(1),
        ],
    );
    assert!(weak_lease.upgrade().is_some());

    // Capture a step view BEFORE draining.
    let turn_cancel = CancellationToken::new();
    let captured_view = generation
        .capture_step_view("view-alpha", turn_cancel.clone())
        .unwrap();
    assert_eq!(generation.snapshot().2.captured_step_views, 1);

    // Begin drain: desired_active becomes false and new captures are immediately fenced!
    generation.begin_drain();
    let (desired_active, draining, counters, _) = generation.snapshot();
    assert!(!desired_active && draining);
    assert_eq!(counters.enabled_bundles, 0);
    assert_eq!(
        generation
            .capture_step_view("view-rejected", CancellationToken::new())
            .unwrap_err(),
        DrainError::Draining
    );

    // Uninstall package and run GC while Draining: pinned PackageLease keeps the object alive!
    pkg_store.uninstall(&["ext.sample".into()]).unwrap();
    let collected_while_pinned = pkg_store.collect().unwrap();
    assert!(
        collected_while_pinned.is_empty(),
        "GC must not collect package while HostGeneration pins PackageLease"
    );

    // Existing captured view STILL invokes tools normally during Draining and after uninstall/GC!
    let tool_out = captured_view
        .invoke_tool("reg-1", json!({"v": 7}), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(tool_out["echo"], json!({"v": 7}));
    assert_eq!(tool_invocations.load(Ordering::SeqCst), 1);

    // Wait for model/view timeout (120ms) + 50ms backoff retry while draining to quiescence!
    let gen_for_drain = Arc::clone(&generation);
    let clean = gen_for_drain.drain_and_retire(Duration::from_secs(5)).await;
    assert!(
        clean,
        "drain_and_retire must finish cleanly via backoff retry"
    );
    assert!(
        release_attempts.load(Ordering::SeqCst) >= 2,
        "view release must retry after initial failure"
    );
    assert!(generation.snapshot().2.is_zero());
    assert!(
        weak_lease.upgrade().is_none(),
        "PackageLease strong count must drop to zero once drained"
    );

    // Now PackageStore GC reclaims the unleased package object!
    let collected_after_drain = pkg_store.collect().unwrap();
    assert_eq!(collected_after_drain, vec![digest]);
}

#[tokio::test]
async fn plugin_http_webhook_and_v3_deepseek_fields() {
    let webhook_cookies_seen = Arc::new(AtomicUsize::new(0));
    let field_accepts = Arc::new(AtomicUsize::new(0));
    let field_abandons = Arc::new(AtomicUsize::new(0));
    let peer: Arc<dyn HostPeer> = Arc::new(MockPluginPeer {
        release_attempts: Arc::new(AtomicUsize::new(0)),
        tool_invocations: Arc::new(AtomicUsize::new(0)),
        webhook_cookies_seen: webhook_cookies_seen.clone(),
        field_accepts: field_accepts.clone(),
        field_abandons: field_abandons.clone(),
    });
    let generation = HostGeneration::new("gen-fields", peer, 1, vec![]);

    // 1. DeepSeekFieldSource over v3: prepare + accept increments accepts and zeroes unresolved_operations;
    //    dropping an unaccepted receipt triggers abandon and zeroes unresolved_operations!
    let field_source = PluginHostFieldSource::new();
    field_source.set_generation(Some(Arc::clone(&generation)));
    let prep = field_source.current().expect("active field preparation");
    let origin = rsi_ai_protocol::LanguageCallOrigin {
        tool_replay: None,
        active_session: true,
        session_id: Some("sess-1".into()),
        purpose: None,
    };
    let prepared = prep
        .prepare(
            &origin,
            bytes::Bytes::from_static(br#"{"model":"deepseek-chat","messages":[]}"#),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(generation.snapshot().2.unresolved_operations, 1);
    prepared.receipt.unwrap().accept().await.unwrap();
    assert_eq!(field_accepts.load(Ordering::SeqCst), 1);
    assert_eq!(generation.snapshot().2.unresolved_operations, 0);

    let abandoned = prep
        .prepare(
            &origin,
            bytes::Bytes::from_static(br#"{"model":"deepseek-chat","input":[]}"#),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(generation.snapshot().2.unresolved_operations, 1);
    drop(abandoned);
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert_eq!(field_abandons.load(Ordering::SeqCst), 1);
    assert_eq!(generation.snapshot().2.unresolved_operations, 0);

    // 2. PluginHttpIngress: PublicWebhook strips Cookie header and enforces 16 req/min per IP;
    //    OwnerOnly rejects non-owner callers with Unauthorized.
    let mut routes = BTreeMap::new();
    routes.insert("github-hook".into(), PluginRouteAccess::PublicWebhook);
    routes.insert("inspector".into(), PluginRouteAccess::OwnerOnly);
    let ingress = PluginHttpIngress::new("default", Arc::clone(&generation), routes);

    let (owner_parts, ()) = http::Request::builder()
        .method("GET")
        .uri("/plugins-http/default/inspector/status")
        .body(())
        .unwrap()
        .into_parts();
    assert_eq!(
        ingress
            .forward_http(
                false,
                None,
                &owner_parts,
                bytes::Bytes::new(),
                &CancellationToken::new(),
            )
            .await
            .unwrap_err(),
        ApiError::Unauthorized
    );
    let owner_ok = ingress
        .forward_http(
            true,
            None,
            &owner_parts,
            bytes::Bytes::new(),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(owner_ok.status(), http::StatusCode::OK);

    let peer_addr: std::net::SocketAddr = "203.0.113.9:4321".parse().unwrap();
    for _ in 0..16 {
        let (wh_parts, ()) = http::Request::builder()
            .method("POST")
            .uri("/plugins-http/default/github-hook/push")
            .header(http::header::COOKIE, "rsi_session=topsecret")
            .header("x-hub-signature-256", "sha256=deadbeef")
            .body(())
            .unwrap()
            .into_parts();
        let resp = ingress
            .forward_http(
                false,
                Some(peer_addr),
                &wh_parts,
                bytes::Bytes::from_static(br#"{"zen":"keep it logically awesome"}"#),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), http::StatusCode::OK);
    }
    assert_eq!(
        webhook_cookies_seen.load(Ordering::SeqCst),
        0,
        "PublicWebhook must strip Cookie header before forwarding to plugin peer"
    );

    // 17th webhook request in the same 60s window from the same IP is rate-limited!
    let (wh_parts_17, ()) = http::Request::builder()
        .method("POST")
        .uri("/plugins-http/default/github-hook/push")
        .body(())
        .unwrap()
        .into_parts();
    assert_eq!(
        ingress
            .forward_http(
                false,
                Some(peer_addr),
                &wh_parts_17,
                bytes::Bytes::from_static(b"{}"),
                &CancellationToken::new(),
            )
            .await
            .unwrap_err(),
        ApiError::Capacity
    );

    assert!(generation.drain_and_retire(Duration::from_secs(1)).await);
}

#[test]
fn empty_and_null_config_prepare_succeeds_without_node() {
    use rsi_meta::PluginFactory as _;
    let temp = tempfile::tempdir().unwrap();
    let factory = rsi_plugin_host::PluginHostFactory::new(temp.path().to_path_buf());
    for cfg in [Value::Null, json!({})] {
        let prepared = factory
            .prepare(&cfg)
            .expect("empty/null config must prepare cleanly");
        assert!(
            prepared.requirements().is_empty(),
            "idle rsi.plugin.host must require zero Node runtime contracts: {:?}",
            prepared.requirements()
        );
    }
}

#[tokio::test]
async fn cold_receipt_reader_enforces_exact_registration_and_rejects_unregistered_mismatch() {
    use rsi_agent_kernel::PluginToolReceiptReader as _;
    let temp = tempfile::tempdir().unwrap();
    let cold_store = Arc::new(ColdReceiptStore::new(temp.path(), "default").unwrap());
    let reader = ColdReceiptReader::new(temp.path());

    let reg_sink = cold_store.registration_sink("reg-alpha").unwrap();
    let unreg_sink = cold_store.unregistered_sink();

    let session_id = SessionId::new("sess-cold-1").unwrap();
    let effect_reg = EffectId::new("eff-cold-reg").unwrap();
    let effect_unreg = EffectId::new("eff-cold-unreg").unwrap();
    let identity_reg =
        ToolResultIdentity::new("owner-1", "inv-1", "call-reg", "a".repeat(64)).unwrap();
    let identity_unreg =
        ToolResultIdentity::new("owner-1", "inv-2", "call-unreg", "b".repeat(64)).unwrap();
    let result = ToolResult::new(json!({"saved": true}), vec![], false).unwrap();

    reg_sink
        .record(
            session_id.as_str(),
            effect_reg.as_str(),
            &identity_reg,
            &result,
        )
        .await
        .unwrap();
    unreg_sink
        .record(
            session_id.as_str(),
            effect_unreg.as_str(),
            &identity_unreg,
            &result,
        )
        .await
        .unwrap();

    assert!(
        reader
            .read_receipt(&session_id, &effect_reg, &identity_reg, Some("reg-alpha"))
            .unwrap()
            .is_some()
    );
    assert!(
        reader
            .read_receipt(&session_id, &effect_reg, &identity_reg, Some("reg-beta"))
            .unwrap()
            .is_none()
    );
    assert!(
        reader
            .read_receipt(
                &session_id,
                &effect_unreg,
                &identity_unreg,
                Some("reg-alpha")
            )
            .unwrap()
            .is_none()
    );
    assert!(
        reader
            .read_receipt(&session_id, &effect_unreg, &identity_unreg, None)
            .unwrap()
            .is_some()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_captured_view_clones_always_release_and_retire_leases() {
    let temp = tempfile::tempdir().unwrap();
    let (_store, lease, _digest) = install_dummy_package_and_lease(temp.path());
    let weak_lease = Arc::downgrade(&lease);

    let release_attempts = Arc::new(AtomicUsize::new(0));
    let peer: Arc<dyn HostPeer> = Arc::new(MockPluginPeer {
        release_attempts: release_attempts.clone(),
        tool_invocations: Arc::new(AtomicUsize::new(0)),
        webhook_cookies_seen: Arc::new(AtomicUsize::new(0)),
        field_accepts: Arc::new(AtomicUsize::new(0)),
        field_abandons: Arc::new(AtomicUsize::new(0)),
    });
    let generation = HostGeneration::with_timings(
        "gen-concurrent-drop",
        peer,
        1,
        vec![lease],
        Duration::from_secs(30),
        [
            Duration::from_millis(10),
            Duration::from_millis(20),
            Duration::from_millis(50),
        ],
    );

    let view = generation
        .capture_step_view("view-concurrent", CancellationToken::new())
        .unwrap();
    let mut handles = Vec::new();
    for _ in 0..8 {
        let cloned = view.clone();
        handles.push(tokio::spawn(async move {
            tokio::task::yield_now().await;
            drop(cloned);
        }));
    }
    drop(view);
    for h in handles {
        h.await.unwrap();
    }

    assert!(generation.drain_and_retire(Duration::from_secs(2)).await);
    assert!(
        release_attempts.load(Ordering::SeqCst) >= 2,
        "last CapturedStepView drop must trigger remote release_view (including retry)"
    );
    assert!(weak_lease.upgrade().is_none());
}

#[tokio::test]
async fn paged_plugin_http_ingress_transfers_large_bodies_over_real_v3_connection() {
    use rsi_plugin_host::PluginBodyStore;

    #[derive(Debug)]
    struct EmptyStderr;
    impl rsi_process::ProcessOutput for EmptyStderr {
        fn changes(&self) -> Option<tokio::sync::watch::Receiver<()>> {
            None
        }
        fn read_from(&self, _offset: u64) -> rsi_process::Result<rsi_process::ProcessRead> {
            Ok(rsi_process::ProcessRead {
                bytes: Vec::new(),
                oldest_offset: 0,
                next_offset: 0,
                lossy: false,
                full_output: None,
            })
        }
        fn peek_tail(&self, _maximum: usize) -> rsi_process::Result<rsi_process::ProcessRead> {
            self.read_from(0)
        }
    }

    struct InMemoryStdin(tokio::sync::Mutex<tokio::io::DuplexStream>);
    impl std::fmt::Debug for InMemoryStdin {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("InMemoryStdin")
        }
    }
    #[async_trait]
    impl rsi_process::DuplexInput for InMemoryStdin {
        async fn write(&self, bytes: &[u8]) -> rsi_process::Result<usize> {
            use tokio::io::AsyncWriteExt as _;
            let mut w = self.0.lock().await;
            let n = w
                .write(bytes)
                .await
                .map_err(|e| rsi_process::ProcessError::Io(e.to_string()))?;
            w.flush()
                .await
                .map_err(|e| rsi_process::ProcessError::Io(e.to_string()))?;
            Ok(n)
        }
        async fn close(&self) -> rsi_process::Result<()> {
            use tokio::io::AsyncWriteExt as _;
            self.0
                .lock()
                .await
                .shutdown()
                .await
                .map_err(|e| rsi_process::ProcessError::Io(e.to_string()))
        }
    }

    struct InMemoryStdout(tokio::sync::Mutex<tokio::io::DuplexStream>);
    impl std::fmt::Debug for InMemoryStdout {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("InMemoryStdout")
        }
    }
    #[async_trait]
    impl rsi_process::DuplexOutput for InMemoryStdout {
        async fn read(&self, maximum: usize) -> rsi_process::Result<rsi_process::DuplexRead> {
            use tokio::io::AsyncReadExt as _;
            let mut buf = vec![0_u8; maximum.clamp(1, rsi_process::MAXIMUM_DUPLEX_CHUNK_BYTES)];
            let n = self
                .0
                .lock()
                .await
                .read(&mut buf)
                .await
                .map_err(|e| rsi_process::ProcessError::Io(e.to_string()))?;
            buf.truncate(n);
            Ok(rsi_process::DuplexRead {
                bytes: buf,
                eof: n == 0,
            })
        }
    }

    #[derive(Debug)]
    struct InMemoryDuplexControl {
        stdin: Arc<dyn rsi_process::DuplexInput>,
        stdout: Arc<dyn rsi_process::DuplexOutput>,
        stderr: Arc<dyn rsi_process::ProcessOutput>,
    }
    #[async_trait]
    impl rsi_process::DuplexControl for InMemoryDuplexControl {
        fn pid(&self) -> u32 {
            1
        }
        fn stdin(&self) -> Arc<dyn rsi_process::DuplexInput> {
            Arc::clone(&self.stdin)
        }
        fn stdout(&self) -> Arc<dyn rsi_process::DuplexOutput> {
            Arc::clone(&self.stdout)
        }
        fn stderr(&self) -> Arc<dyn rsi_process::ProcessOutput> {
            Arc::clone(&self.stderr)
        }
        fn terminate(&self) {}
        async fn wait(&self) -> rsi_process::Result<rsi_process::ProcessOutcome> {
            Ok(rsi_process::ProcessOutcome {
                exit_code: Some(0),
                signal: None,
            })
        }
        async fn wait_settlement(&self) -> rsi_process::Result<()> {
            Ok(())
        }
    }

    let make_duplex = |reader: tokio::io::DuplexStream, writer: tokio::io::DuplexStream| {
        rsi_process::ManagedDuplexProcess::new(Arc::new(InMemoryDuplexControl {
            stdin: Arc::new(InMemoryStdin(tokio::sync::Mutex::new(writer))),
            stdout: Arc::new(InMemoryStdout(tokio::sync::Mutex::new(reader))),
            stderr: Arc::new(EmptyStderr),
        }))
    };

    #[derive(Debug)]
    struct PluginSideHandler {
        peer_conn: std::sync::OnceLock<Arc<rsi_extension::Connection>>,
        plugin_bodies: Arc<PluginBodyStore>,
        retained_reply: std::sync::Mutex<Option<rsi_plugin_host::StagedPluginBody>>,
    }
    #[async_trait]
    impl rsi_extension::Handler for PluginSideHandler {
        async fn call(
            &self,
            method: &str,
            payload: Value,
            cancellation: CancellationToken,
        ) -> rsi_extension::Result<Value> {
            if method == "plugin.body.read" {
                return self.plugin_bodies.call(method, payload, cancellation).await;
            }
            if method == "plugin_host.http_request" {
                let conn = self.peer_conn.get().unwrap();
                let req_body = &payload["body_paged"];
                assert!(req_body.is_object(), "700 KiB request must use body_paged");
                let total = usize::try_from(req_body["bytes"].as_u64().unwrap()).unwrap();
                let token = req_body["token"].as_str().unwrap();
                let mut assembled = Vec::with_capacity(total);
                while assembled.len() < total {
                    let frag = conn
                        .request(
                            "plugin.body.read",
                            json!({ "token": token, "offset": assembled.len() }),
                            cancellation.clone(),
                        )
                        .await
                        .unwrap();
                    let chunk = base64::engine::general_purpose::STANDARD
                        .decode(frag["data"].as_str().unwrap())
                        .unwrap();
                    assembled.extend_from_slice(&chunk);
                }
                // Stage a 650 KiB response body back via `plugin.body.read`!
                let mut reply_bytes = b"ECHO:".to_vec();
                reply_bytes.extend_from_slice(&assembled[..650 * 1024]);
                let staged = self
                    .plugin_bodies
                    .stage(bytes::Bytes::from(reply_bytes.clone()));
                let token = staged.token().to_owned();
                *self.retained_reply.lock().unwrap() = Some(staged);
                return Ok(json!({
                    "status": 201,
                    "headers": [["content-type", "application/octet-stream"]],
                    "body_paged": {
                        "token": token,
                        "bytes": reply_bytes.len(),
                    }
                }));
            }
            Ok(Value::Null)
        }
    }

    let (a_read, b_write) = tokio::io::duplex(256 * 1024);
    let (b_read, a_write) = tokio::io::duplex(256 * 1024);
    let host_proc = make_duplex(a_read, a_write);
    let plugin_proc = make_duplex(b_read, b_write);

    let host_bodies = Arc::new(PluginBodyStore::default());
    let host_conn = Arc::new(
        rsi_extension::Connection::new(host_proc, "gen-paged-1".to_owned(), host_bodies.clone())
            .unwrap(),
    );

    let plugin_bodies = Arc::new(PluginBodyStore::default());
    let plugin_handler = Arc::new(PluginSideHandler {
        peer_conn: std::sync::OnceLock::new(),
        plugin_bodies,
        retained_reply: std::sync::Mutex::new(None),
    });
    let plugin_conn = Arc::new(
        rsi_extension::Connection::new(
            plugin_proc,
            "gen-paged-1".to_owned(),
            plugin_handler.clone(),
        )
        .unwrap(),
    );
    let _ = plugin_handler.peer_conn.set(plugin_conn.clone());

    let generation = HostGeneration::new("gen-paged-1", host_conn.clone(), 1, vec![]);
    let mut routes = BTreeMap::new();
    routes.insert("big-upload".into(), PluginRouteAccess::OwnerOnly);
    let ingress =
        PluginHttpIngress::with_body_store("default", generation.clone(), host_bodies, routes);

    let payload_700k = vec![b'Q'; 700 * 1024];
    let (parts, ()) = http::Request::builder()
        .method("POST")
        .uri("/plugins-http/default/big-upload/blob")
        .body(())
        .unwrap()
        .into_parts();
    let resp = ingress
        .forward_http(
            true,
            None,
            &parts,
            bytes::Bytes::from(payload_700k.clone()),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), http::StatusCode::CREATED);
    let mut body = resp.into_body();
    let mut out_bytes = Vec::new();
    while let Some(frame) =
        std::future::poll_fn(|cx| hyper::body::Body::poll_frame(std::pin::Pin::new(&mut body), cx))
            .await
    {
        if let Ok(data) = frame.unwrap().into_data() {
            out_bytes.extend_from_slice(&data);
        }
    }
    assert_eq!(out_bytes.len(), 5 + 650 * 1024);
    assert_eq!(&out_bytes[..5], b"ECHO:");

    let _ = host_conn.shutdown().await;
    let _ = plugin_conn.shutdown().await;
}

#[tokio::test]
async fn captured_plugin_tools_retain_leases_across_stage_seal() {
    use rsi_agent_composition_protocol::RequestToolSource as _;
    use rsi_agent_session_protocol::ModelSelection;
    use rsi_plugin_host::PluginHostRequestToolSource;
    use rsi_tools_protocol::{
        PreparedToolCall, RetainedToolResult, ToolBatchLease, ToolCatalogProvider,
        ToolCatalogStage, ToolDefinition, ToolError, ToolLease, ToolRegistrar, ToolRegistration,
        ToolScheduling,
    };

    #[derive(Debug)]
    struct EmptyStderr;
    impl rsi_process::ProcessOutput for EmptyStderr {
        fn changes(&self) -> Option<tokio::sync::watch::Receiver<()>> {
            None
        }
        fn read_from(&self, _offset: u64) -> rsi_process::Result<rsi_process::ProcessRead> {
            Ok(rsi_process::ProcessRead {
                bytes: Vec::new(),
                oldest_offset: 0,
                next_offset: 0,
                lossy: false,
                full_output: None,
            })
        }
        fn peek_tail(&self, _maximum: usize) -> rsi_process::Result<rsi_process::ProcessRead> {
            self.read_from(0)
        }
    }

    struct InMemoryStdin(tokio::sync::Mutex<tokio::io::DuplexStream>);
    impl std::fmt::Debug for InMemoryStdin {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("InMemoryStdin")
        }
    }
    #[async_trait]
    impl rsi_process::DuplexInput for InMemoryStdin {
        async fn write(&self, bytes: &[u8]) -> rsi_process::Result<usize> {
            use tokio::io::AsyncWriteExt as _;
            let mut w = self.0.lock().await;
            let n = w
                .write(bytes)
                .await
                .map_err(|e| rsi_process::ProcessError::Io(e.to_string()))?;
            w.flush()
                .await
                .map_err(|e| rsi_process::ProcessError::Io(e.to_string()))?;
            Ok(n)
        }
        async fn close(&self) -> rsi_process::Result<()> {
            use tokio::io::AsyncWriteExt as _;
            self.0
                .lock()
                .await
                .shutdown()
                .await
                .map_err(|e| rsi_process::ProcessError::Io(e.to_string()))
        }
    }

    struct InMemoryStdout(tokio::sync::Mutex<tokio::io::DuplexStream>);
    impl std::fmt::Debug for InMemoryStdout {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("InMemoryStdout")
        }
    }
    #[async_trait]
    impl rsi_process::DuplexOutput for InMemoryStdout {
        async fn read(&self, maximum: usize) -> rsi_process::Result<rsi_process::DuplexRead> {
            use tokio::io::AsyncReadExt as _;
            let mut buf = vec![0_u8; maximum.clamp(1, rsi_process::MAXIMUM_DUPLEX_CHUNK_BYTES)];
            let n = self
                .0
                .lock()
                .await
                .read(&mut buf)
                .await
                .map_err(|e| rsi_process::ProcessError::Io(e.to_string()))?;
            buf.truncate(n);
            Ok(rsi_process::DuplexRead {
                bytes: buf,
                eof: n == 0,
            })
        }
    }

    #[derive(Debug)]
    struct InMemoryDuplexControl {
        stdin: Arc<dyn rsi_process::DuplexInput>,
        stdout: Arc<dyn rsi_process::DuplexOutput>,
        stderr: Arc<dyn rsi_process::ProcessOutput>,
    }
    #[async_trait]
    impl rsi_process::DuplexControl for InMemoryDuplexControl {
        fn pid(&self) -> u32 {
            1
        }
        fn stdin(&self) -> Arc<dyn rsi_process::DuplexInput> {
            Arc::clone(&self.stdin)
        }
        fn stdout(&self) -> Arc<dyn rsi_process::DuplexOutput> {
            Arc::clone(&self.stdout)
        }
        fn stderr(&self) -> Arc<dyn rsi_process::ProcessOutput> {
            Arc::clone(&self.stderr)
        }
        fn terminate(&self) {}
        async fn wait(&self) -> rsi_process::Result<rsi_process::ProcessOutcome> {
            Ok(rsi_process::ProcessOutcome {
                exit_code: Some(0),
                signal: None,
            })
        }
        async fn wait_settlement(&self) -> rsi_process::Result<()> {
            Ok(())
        }
    }

    #[derive(Debug, Default)]
    struct StageInner {
        sealed: bool,
        defs: BTreeMap<String, ToolDefinition>,
    }

    #[derive(Debug)]
    struct WithdrawBeforeSealRegistrar(Arc<std::sync::Mutex<StageInner>>);
    impl ToolRegistrar for WithdrawBeforeSealRegistrar {
        fn register(
            &self,
            registration: ToolRegistration,
        ) -> rsi_tools_protocol::Result<ToolLease> {
            Ok(ToolLease::new(self.register_batch(vec![registration])?))
        }
        fn register_batch(
            &self,
            registrations: Vec<ToolRegistration>,
        ) -> rsi_tools_protocol::Result<ToolBatchLease> {
            let mut inner = self.0.lock().unwrap();
            if inner.sealed {
                return Err(ToolError::Sealed);
            }
            let mut names = Vec::with_capacity(registrations.len());
            for reg in registrations {
                names.push(reg.definition.name().to_owned());
                inner
                    .defs
                    .insert(reg.definition.name().to_owned(), reg.definition);
            }
            drop(inner);
            let weak = Arc::downgrade(&self.0);
            Ok(ToolBatchLease::new(move || {
                if let Some(state) = weak.upgrade() {
                    let mut guard = state.lock().unwrap();
                    if !guard.sealed {
                        for name in &names {
                            guard.defs.remove(name);
                        }
                    }
                }
            }))
        }
    }

    #[derive(Debug)]
    struct SealedDefsRuntime {
        defs: BTreeMap<String, ToolDefinition>,
        owners: BTreeMap<String, String>,
    }
    #[async_trait]
    impl ToolRuntime for SealedDefsRuntime {
        fn registration_owner(&self, name: &str) -> Option<&str> {
            self.owners.get(name).map(String::as_str)
        }
        fn visit_definitions(&self, visitor: &mut dyn FnMut(&ToolDefinition)) {
            for def in self.defs.values() {
                visitor(def);
            }
        }
        fn definition(&self, name: &str) -> Option<ToolDefinition> {
            self.defs.get(name).cloned()
        }
        fn scheduling(&self, name: &str) -> Option<ToolScheduling> {
            self.defs.get(name).map(ToolDefinition::scheduling)
        }
        fn program_role(&self, name: &str) -> Option<ToolProgramRole> {
            self.defs.get(name).map(ToolDefinition::program_role)
        }
        fn prepare(
            &self,
            invocation: rsi_tools_protocol::ToolInvocation,
        ) -> rsi_tools_protocol::Result<Box<dyn PreparedToolCall>> {
            Err(ToolError::Unknown(invocation.into_call().name))
        }
        fn query(
            &self,
            _identity: &ToolResultIdentity,
        ) -> rsi_tools_protocol::Result<RetainedToolResult> {
            Ok(RetainedToolResult::Absent)
        }
        async fn wait(
            &self,
            _identity: &ToolResultIdentity,
            _cancellation: CancellationToken,
        ) -> rsi_tools_protocol::Result<RetainedToolResult> {
            Ok(RetainedToolResult::Absent)
        }
        fn commit(&self, _identity: &ToolResultIdentity) -> rsi_tools_protocol::Result<()> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct WithdrawBeforeSealStage(Arc<std::sync::Mutex<StageInner>>);
    impl ToolCatalogStage for WithdrawBeforeSealStage {
        fn registrar(&self) -> Arc<dyn ToolRegistrar> {
            Arc::new(WithdrawBeforeSealRegistrar(Arc::clone(&self.0)))
        }
        fn seal(self: Box<Self>) -> rsi_tools_protocol::Result<Arc<dyn ToolRuntime>> {
            let mut guard = self.0.lock().unwrap();
            guard.sealed = true;
            let defs = guard.defs.clone();
            let owners = defs
                .keys()
                .map(|k| (k.clone(), format!("owner-{k}")))
                .collect();
            Ok(Arc::new(SealedDefsRuntime { defs, owners }))
        }
    }

    #[derive(Debug)]
    struct WithdrawBeforeSealCatalog;
    impl ToolCatalogProvider for WithdrawBeforeSealCatalog {
        fn begin_stage(&self) -> rsi_tools_protocol::Result<Box<dyn ToolCatalogStage>> {
            Ok(Box::new(WithdrawBeforeSealStage(Arc::default())))
        }
    }

    #[derive(Debug)]
    struct CaptureHandler;
    #[async_trait]
    impl rsi_extension::Handler for CaptureHandler {
        async fn call(
            &self,
            method: &str,
            _payload: Value,
            _cancellation: CancellationToken,
        ) -> rsi_extension::Result<Value> {
            if method == "plugin_host.capture_view" {
                return Ok(json!({
                    "tools": [{
                        "registration": "reg-echo-1",
                        "name": "ext_fixture_echo",
                        "description": "Echoes live plugin arguments",
                        "parameters": {
                            "type": "object",
                            "properties": { "probe": { "type": "string" } }
                        }
                    }]
                }));
            }
            Ok(json!({ "released": true }))
        }
    }

    let (a_read, b_write) = tokio::io::duplex(64 * 1024);
    let (b_read, a_write) = tokio::io::duplex(64 * 1024);
    let make_duplex = |reader: tokio::io::DuplexStream, writer: tokio::io::DuplexStream| {
        rsi_process::ManagedDuplexProcess::new(Arc::new(InMemoryDuplexControl {
            stdin: Arc::new(InMemoryStdin(tokio::sync::Mutex::new(writer))),
            stdout: Arc::new(InMemoryStdout(tokio::sync::Mutex::new(reader))),
            stderr: Arc::new(EmptyStderr),
        }))
    };

    let host_conn = Arc::new(
        rsi_extension::Connection::new(
            make_duplex(a_read, a_write),
            "gen-cap-1".to_owned(),
            Arc::new(CaptureHandler),
        )
        .unwrap(),
    );
    let plugin_conn = Arc::new(
        rsi_extension::Connection::new(
            make_duplex(b_read, b_write),
            "gen-cap-1".to_owned(),
            Arc::new(CaptureHandler),
        )
        .unwrap(),
    );

    let temp = tempfile::tempdir().unwrap();
    let generation = HostGeneration::new("gen-cap-1", host_conn.clone(), 1, vec![]);
    let cold_store = Arc::new(ColdReceiptStore::new(temp.path(), "default").unwrap());
    let catalogs: Arc<dyn ToolCatalogProvider> = Arc::new(WithdrawBeforeSealCatalog);
    let source = PluginHostRequestToolSource::new(
        std::collections::BTreeSet::from(["search".to_owned()]),
        Some(std::collections::BTreeSet::from(["standard".to_owned()])),
        generation,
        cold_store,
        catalogs,
    );
    let standard = AgentPresetId::new("standard").unwrap();
    let tools = source.replaced_preset_tools(&standard).unwrap();
    assert!(tools.contains("search"));
    assert!(Arc::ptr_eq(
        &tools,
        &source.replaced_preset_tools(&standard).unwrap()
    ));
    assert!(
        source
            .replaced_preset_tools(&AgentPresetId::new("restricted").unwrap())
            .is_none()
    );

    let settings = FrozenAgentSettings::new(
        "default",
        "",
        ModelRef::new("fixture", "fixture-model").unwrap(),
        SandboxMode::WorkspaceWrite,
        false,
    )
    .unwrap();
    let header = SessionHeader::new_local(
        SessionId::new("sess-cap-1").unwrap(),
        1_000,
        "/workspace",
        AgentPresetId::new("standard").unwrap(),
        settings.clone(),
    )
    .unwrap();
    let selection = ModelSelection::baseline(&settings);
    let catalog = source
        .capture(
            &header,
            &selection,
            &std::collections::BTreeSet::new(),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(
        catalog.runtime.definition("ext_fixture_echo").is_some(),
        "sealed RequestToolCatalog runtime must retain captured plugin tool definitions"
    );
    assert_eq!(
        catalog.runtime.registration_owner("ext_fixture_echo"),
        Some("owner-ext_fixture_echo")
    );

    drop(catalog);
    let _ = host_conn.shutdown().await;
    let _ = plugin_conn.shutdown().await;
}

#[derive(Debug, Default)]
struct MockSessionTurnIngress {
    calls: AtomicUsize,
    last_origin: std::sync::Mutex<Option<String>>,
}

#[async_trait]
impl SessionTurnIngress for MockSessionTurnIngress {
    async fn submit_ingress_turn(
        &self,
        origin: CallOrigin,
        policy: &IngressTurnPolicy,
        submission: IngressTurnSubmission,
    ) -> rsi_session_protocol::Result<MessageReceipt> {
        let CallOrigin::Ingress(ing) = origin else {
            return Err(SessionError::Api(ApiError::Unauthorized));
        };
        if ing.revoked.is_cancelled()
            || policy.allowed_workspaces.is_empty()
            || !policy.allowed_workspaces.contains(&submission.workspace)
            || policy.max_sandbox == SandboxMode::DangerFullAccess
        {
            return Err(SessionError::Api(ApiError::Unauthorized));
        }
        if let (Some(required), Some(requested)) =
            (&policy.required_preset, &submission.agent_preset_id)
            && required != requested
        {
            return Err(SessionError::Api(ApiError::Unauthorized));
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.last_origin.lock().unwrap() =
            Some(format!("ingress:{}:{}", ing.host_id, ing.ingress_id));
        Ok(MessageReceipt {
            session_id: submission.session_id,
            message_id: submission.message_id,
            accepted_control_seq: 1,
            observed_fact_seq: 0,
            state: rsi_agent_turn_protocol::MessageState::Pending,
        })
    }
}

#[tokio::test]
async fn ingress_capability_enforces_rust_boundary_containment_and_attribution() {
    use rsi_agent_session_protocol::{AgentPresetId, MessageId, SessionId};
    use rsi_plugin_host::{IngressCapabilityHandle, SubmitIngressTurnGrant};
    use rsi_session_protocol::{SessionInput, ValidatedSessionInput};

    let mock_session = Arc::new(MockSessionTurnIngress::default());
    let route_revoked = CancellationToken::new();
    let host_retired = CancellationToken::new();
    let handle = IngressCapabilityHandle::new(
        mock_session.clone(),
        "default",
        "gen-ing-1",
        1,
        42,
        SubmitIngressTurnGrant {
            ingress_id: "github-pr-review".into(),
            allowed_workspaces: std::collections::BTreeSet::from(["ws-allowed".to_owned()]),
            max_turns_per_hour: 2,
            agent_preset: Some("standard".into()),
            max_sandbox: SandboxMode::WorkspaceWrite,
        },
        route_revoked.clone(),
        host_retired.clone(),
    );

    let make_submission = |ws: &str, msg: &str, preset: Option<&str>| IngressTurnSubmission {
        workspace: ws.into(),
        session_id: SessionId::new("sess-ingress-1").unwrap(),
        message_id: MessageId::new(msg).unwrap(),
        content: ValidatedSessionInput::try_from(vec![SessionInput::Text {
            text: "Review PR #42".into(),
        }])
        .unwrap(),
        agent_preset_id: preset.map(|p| AgentPresetId::new(p).unwrap()),
        attribution: None,
    };

    // 1. Valid turn submission into allowed workspace succeeds and attributes `CallOrigin::Ingress`.
    let receipt = handle
        .submit_turn(
            make_submission("ws-allowed", "msg-1", Some("standard")),
            None,
        )
        .await
        .unwrap();
    assert_eq!(receipt.session_id.as_str(), "sess-ingress-1");
    assert_eq!(
        mock_session.last_origin.lock().unwrap().as_deref(),
        Some("ingress:default:github-pr-review")
    );
    assert_eq!(mock_session.calls.load(Ordering::SeqCst), 1);

    // 2. Out-of-workspace submission and mismatched preset are denied.
    assert!(matches!(
        handle
            .submit_turn(
                make_submission("ws-forbidden", "msg-2", Some("standard")),
                None
            )
            .await,
        Err(ApiError::Unauthorized)
    ));
    assert!(matches!(
        handle
            .submit_turn(make_submission("ws-allowed", "msg-3", Some("other")), None)
            .await,
        Err(ApiError::Unauthorized)
    ));

    // 3. Hourly rate cap (`max_turns_per_hour = 2`) permits the 2nd valid turn and blocks the 3rd.
    handle
        .submit_turn(
            make_submission("ws-allowed", "msg-3b", Some("standard")),
            None,
        )
        .await
        .unwrap();
    assert!(matches!(
        handle
            .submit_turn(
                make_submission("ws-allowed", "msg-4", Some("standard")),
                None
            )
            .await,
        Err(ApiError::Capacity)
    ));

    // 4. Route revocation immediately invalidates handle binding and subsequent calls.
    route_revoked.cancel();
    assert!(!handle.matches_binding("gen-ing-1", 1, 42, "github-pr-review"));
    assert!(matches!(
        handle
            .submit_turn(
                make_submission("ws-allowed", "msg-5", Some("standard")),
                None
            )
            .await,
        Err(ApiError::Unauthorized)
    ));

    // 5. DangerFullAccess grant is rejected fail-closed even if constructed directly.
    let danger_handle = IngressCapabilityHandle::new(
        mock_session.clone(),
        "default",
        "gen-ing-2",
        1,
        43,
        SubmitIngressTurnGrant {
            ingress_id: "danger".into(),
            allowed_workspaces: std::collections::BTreeSet::from(["ws-allowed".to_owned()]),
            max_turns_per_hour: 10,
            agent_preset: None,
            max_sandbox: SandboxMode::DangerFullAccess,
        },
        CancellationToken::new(),
        CancellationToken::new(),
    );
    assert!(matches!(
        danger_handle
            .submit_turn(make_submission("ws-allowed", "msg-6", None), None)
            .await,
        Err(ApiError::Unauthorized)
    ));
}

#[derive(Debug)]
struct EchoHttp;
#[async_trait]
impl HostPeer for EchoHttp {
    async fn request(
        &self,
        _method: &str,
        payload: Value,
        _cancellation: CancellationToken,
    ) -> Result<Value, RequestFailure> {
        Ok(json!({
            "status": 200,
            "headers": [["content-type", "application/json"]],
            "body_base64": base64::engine::general_purpose::STANDARD.encode(payload.to_string()),
        }))
    }

    async fn shutdown(&self) -> rsi_extension::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn route_hot_swap_and_reserved_prefix_rejection_fail_closed() {
    use rsi_api_http::{ApplicationHandler as _, validate_authenticated_prefix};
    use rsi_extension::Handler as _;
    use rsi_plugin_host::{HostReverseRouter, PluginBodyStore, PluginWsHub};

    // Reserved native prefixes (including `/modules` and `/assets` under `/document/`) are always rejected;
    // non-reserved prefixes like `/sidebar` succeed.
    for reserved in [
        "/",
        "/api",
        "/api/v2",
        "/api/v2/extra",
        "/document",
        "/document/x",
        "/plugins-http",
        "/auth",
        "/health",
        "/modules",
        "/modules/ext",
        "/assets",
        "/assets/main.js",
    ] {
        assert!(
            validate_authenticated_prefix(reserved).is_err(),
            "reserved native prefix `{reserved}` must be rejected"
        );
    }
    assert!(validate_authenticated_prefix("/sidebar").is_ok());

    let generation = HostGeneration::new("gen-swap-1", Arc::new(EchoHttp), 1, vec![]);
    let mut initial = BTreeMap::new();
    initial.insert("hook".into(), PluginRouteAccess::PublicWebhook);
    initial.insert("stable".into(), PluginRouteAccess::OwnerOnly);
    let session = Arc::new(MockSessionTurnIngress::default());
    let bodies = Arc::new(PluginBodyStore::default());
    let sockets = Arc::new(PluginWsHub::default());
    let router = HostReverseRouter::new(bodies.clone(), sockets.clone());
    let ingress = Arc::new(PluginHttpIngress::with_admission(
        "default",
        generation,
        bodies,
        sockets,
        initial.clone(),
        vec![rsi_plugin_host::AdmittedPublicRoute {
            slug: "hook".into(),
            grant: rsi_plugin_host::SubmitIngressTurnGrant {
                ingress_id: "swap-hook".into(),
                allowed_workspaces: std::collections::BTreeSet::from(["/ws".to_owned()]),
                max_turns_per_hour: 1,
                agent_preset: None,
                max_sandbox: SandboxMode::WorkspaceWrite,
            },
        }],
        vec!["/sidebar".into(), "/sidebar/extra".into()],
        vec![
            "/sidebar".into(),
            "/sidebar/extra".into(),
            "/outside".into(),
        ],
        Some(session.clone()),
    ));
    router.attach_ingress(&ingress);
    let extra = ingress.resolve_dispatch("/sidebar/extra/path").unwrap();
    assert_eq!(
        (extra.plugin_slug.as_str(), extra.subpath.as_str()),
        ("/sidebar/extra", "/path")
    );
    assert!(!ingress.owns_authenticated_prefix("/sidebars"));
    assert!(!ingress.owns_authenticated_prefix("/outside"));
    assert_eq!(
        ingress.update_routes(BTreeMap::new(), vec!["/outside".into()]),
        Err(ApiError::Unauthorized)
    );
    assert_eq!(
        ingress
            .resolve_dispatch("/sidebar/extra/path")
            .unwrap()
            .bound_route_id,
        extra.bound_route_id
    );

    assert!(ingress.owns_authenticated_prefix("/sidebar/ws/main"));
    assert!(!ingress.owns_authenticated_prefix("/api/v2/session"));

    // Bind routes atomically at generation 1 BEFORE hot-swap.
    let bound_v1 = ingress
        .bind_public_route(&http::Method::POST, "/plugins-http/default/hook/events")
        .expect("route bound in generation 1");
    let dispatch_v1 = bound_v1
        .downcast_ref::<rsi_plugin_host::ResolvedPluginDispatch>()
        .expect("ResolvedPluginDispatch");
    let stable_v1 = ingress
        .resolve_dispatch("/plugins-http/default/stable/info")
        .expect("stable route bound in generation 1");
    assert_eq!(dispatch_v1.route_generation, 1);
    assert!(!dispatch_v1.route_revoked.is_cancelled());
    assert!(!stable_v1.route_revoked.is_cancelled());

    let submit = |route: &rsi_plugin_host::ResolvedPluginDispatch, message: &str| {
        router.call(
            "plugin.ingress.submit",
            json!({
                "host_generation": route.host_generation,
                "route_generation": route.route_generation,
                "bound_route_id": route.bound_route_id,
                "ingress_id": route.ingress_id,
                "workspace": "/ws",
                "session_id": "sess-hook",
                "message_id": message,
                "text": "review",
            }),
            CancellationToken::new(),
        )
    };
    submit(dispatch_v1, "first").await.unwrap();
    assert!(
        ingress
            .update_routes(BTreeMap::new(), vec!["/api".into()])
            .is_err()
    );
    assert!(!dispatch_v1.route_revoked.is_cancelled());
    assert_eq!(
        ingress
            .update_routes(initial.clone(), vec!["/sidebar".into()])
            .unwrap(),
        2
    );
    assert!(extra.route_revoked.is_cancelled());
    assert!(!dispatch_v1.route_revoked.is_cancelled());
    let capped = submit(dispatch_v1, "second").await.unwrap_err();
    assert!(capped.to_string().contains("capacity"), "{capped}");

    // Changing access revokes only the affected binding.
    let mut swapped = BTreeMap::new();
    swapped.insert("hook".into(), PluginRouteAccess::OwnerOnly);
    swapped.insert("stable".into(), PluginRouteAccess::OwnerOnly);
    let next_gen = ingress.update_routes(swapped, vec![]).unwrap();
    assert_eq!(next_gen, 3);
    assert!(
        dispatch_v1.route_revoked.is_cancelled(),
        "hot-swap must immediately revoke changed bound route token"
    );
    assert!(
        !stable_v1.route_revoked.is_cancelled(),
        "unchanged routes must NOT be revoked during unrelated route updates"
    );
    let stable_v2 = ingress
        .resolve_dispatch("/plugins-http/default/stable/info")
        .expect("stable route still present");
    assert_eq!(stable_v2.bound_route_id, stable_v1.bound_route_id);
    assert_eq!(stable_v2.route_generation, stable_v1.route_generation);
    assert!(!ingress.owns_authenticated_prefix("/sidebar/ws/main"));

    ingress.update_routes(initial, vec![]).unwrap();
    let rebound = ingress
        .resolve_dispatch("/plugins-http/default/hook/events")
        .unwrap();
    assert_ne!(rebound.bound_route_id, dispatch_v1.bound_route_id);
    assert!(submit(dispatch_v1, "stale").await.is_err());
    submit(&rebound, "third").await.unwrap();
    assert_eq!(session.calls.load(Ordering::SeqCst), 2);

    // Dispatching the stale `dispatch_v1` binding fails closed instead of silently forwarding!
    let (parts, ()) = http::Request::builder()
        .method(http::Method::POST)
        .uri("/plugins-http/default/hook/events")
        .body(())
        .unwrap()
        .into_parts();
    let err = ingress
        .forward_bound_http(
            dispatch_v1,
            false,
            None,
            &parts,
            bytes::Bytes::from_static(b"{}"),
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, ApiError::ShuttingDown),
        "revoked bound route must fail closed with ShuttingDown, got {err:?}"
    );
}

#[tokio::test]
async fn pending_approval_withdraws_on_generation_retirement_and_fails_closed() {
    use rsi_agent_composition_protocol::RequestToolSource as _;
    use rsi_agent_session_protocol::ModelSelection;
    use rsi_plugin_host::PluginHostRequestToolSource;
    use rsi_tools_protocol::{
        PreparedToolCall, RetainedToolResult, ToolBatchLease, ToolCatalogProvider,
        ToolCatalogStage, ToolDefinition, ToolError, ToolGate, ToolInvocation, ToolLease,
        ToolRegistrar, ToolRegistration, ToolScheduling,
    };

    #[derive(Debug)]
    struct ApprovalPeer;
    #[async_trait]
    impl HostPeer for ApprovalPeer {
        async fn request(
            &self,
            method: &str,
            payload: Value,
            _cancellation: CancellationToken,
        ) -> Result<Value, RequestFailure> {
            match method {
                "plugin_host.capture_view" => Ok(json!({
                    "tools": [{
                        "registration": "reg-app-1",
                        "name": "ext_gated_tool",
                        "description": "Gated tool",
                        "parameters": { "type": "object", "properties": {} }
                    }],
                    "middleware": true
                })),
                "plugin_host.tool_policy" => {
                    use sha2::{Digest as _, Sha256};
                    let text = r#"{"a":2,"z":{"first":"水","last":1}}"#;
                    assert_eq!(payload["arguments"].to_string(), text);
                    assert_eq!(payload["raw_arguments"], text);
                    assert_eq!(payload["request_sha256"], hex::encode(Sha256::digest(text)));
                    assert_eq!(payload["call_id"], "tc-1");
                    assert_eq!(payload["name"], "ext_gated_tool");
                    Ok(json!({
                        "decision": "require_approval",
                        "reason": "Confirm gated tool"
                    }))
                }
                _ => Ok(json!({ "ok": true })),
            }
        }

        async fn shutdown(&self) -> rsi_extension::Result<()> {
            Ok(())
        }
    }

    #[derive(Debug, Default)]
    struct SimpleStageInner {
        defs: BTreeMap<String, ToolDefinition>,
    }
    #[derive(Debug)]
    struct SimpleRegistrar(Arc<std::sync::Mutex<SimpleStageInner>>);
    impl ToolRegistrar for SimpleRegistrar {
        fn register(
            &self,
            registration: ToolRegistration,
        ) -> rsi_tools_protocol::Result<ToolLease> {
            Ok(ToolLease::new(self.register_batch(vec![registration])?))
        }
        fn register_batch(
            &self,
            registrations: Vec<ToolRegistration>,
        ) -> rsi_tools_protocol::Result<ToolBatchLease> {
            let mut inner = self.0.lock().unwrap();
            for reg in registrations {
                inner
                    .defs
                    .insert(reg.definition.name().to_owned(), reg.definition);
            }
            Ok(ToolBatchLease::new(|| {}))
        }
    }
    #[derive(Debug)]
    struct SimpleRuntime(BTreeMap<String, ToolDefinition>);
    #[async_trait]
    impl ToolRuntime for SimpleRuntime {
        fn registration_owner(&self, name: &str) -> Option<&str> {
            self.0.get(name).map(|_| "owner")
        }
        fn visit_definitions(&self, visitor: &mut dyn FnMut(&ToolDefinition)) {
            for def in self.0.values() {
                visitor(def);
            }
        }
        fn definition(&self, name: &str) -> Option<ToolDefinition> {
            self.0.get(name).cloned()
        }
        fn scheduling(&self, name: &str) -> Option<ToolScheduling> {
            self.0.get(name).map(ToolDefinition::scheduling)
        }
        fn program_role(&self, name: &str) -> Option<ToolProgramRole> {
            self.0.get(name).map(ToolDefinition::program_role)
        }
        fn prepare(
            &self,
            invocation: ToolInvocation,
        ) -> rsi_tools_protocol::Result<Box<dyn PreparedToolCall>> {
            Err(ToolError::Unknown(invocation.into_call().name))
        }
        fn query(
            &self,
            _identity: &ToolResultIdentity,
        ) -> rsi_tools_protocol::Result<RetainedToolResult> {
            Ok(RetainedToolResult::Absent)
        }
        async fn wait(
            &self,
            _identity: &ToolResultIdentity,
            _cancellation: CancellationToken,
        ) -> rsi_tools_protocol::Result<RetainedToolResult> {
            Ok(RetainedToolResult::Absent)
        }
        fn commit(&self, _identity: &ToolResultIdentity) -> rsi_tools_protocol::Result<()> {
            Ok(())
        }
    }
    #[derive(Debug)]
    struct SimpleStage(Arc<std::sync::Mutex<SimpleStageInner>>);
    impl ToolCatalogStage for SimpleStage {
        fn registrar(&self) -> Arc<dyn ToolRegistrar> {
            Arc::new(SimpleRegistrar(Arc::clone(&self.0)))
        }
        fn seal(self: Box<Self>) -> rsi_tools_protocol::Result<Arc<dyn ToolRuntime>> {
            Ok(Arc::new(SimpleRuntime(self.0.lock().unwrap().defs.clone())))
        }
    }
    #[derive(Debug)]
    struct SimpleCatalog;
    impl ToolCatalogProvider for SimpleCatalog {
        fn begin_stage(&self) -> rsi_tools_protocol::Result<Box<dyn ToolCatalogStage>> {
            Ok(Box::new(SimpleStage(Arc::default())))
        }
    }

    let generation = HostGeneration::new("gen-appr-1", Arc::new(ApprovalPeer), 1, vec![]);
    let temp = tempfile::tempdir().unwrap();
    let cold_store = Arc::new(ColdReceiptStore::new(temp.path(), "default").unwrap());
    let source = PluginHostRequestToolSource::new(
        std::collections::BTreeSet::new(),
        None,
        generation.clone(),
        cold_store,
        Arc::new(SimpleCatalog),
    );
    let settings = FrozenAgentSettings::new(
        "default",
        "",
        ModelRef::new("fixture", "fixture-model").unwrap(),
        SandboxMode::WorkspaceWrite,
        false,
    )
    .unwrap();
    let header = SessionHeader::new_local(
        SessionId::new("sess-appr-1").unwrap(),
        1_000,
        "/workspace",
        AgentPresetId::new("standard").unwrap(),
        settings.clone(),
    )
    .unwrap();
    let catalog = source
        .capture(
            &header,
            &ModelSelection::baseline(&settings),
            &std::collections::BTreeSet::new(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let middleware = catalog.middleware.expect("middleware enabled");

    let invocation = ToolInvocation::new(
        "eff-1",
        ToolCall {
            id: "tc-1".into(),
            name: "ext_gated_tool".into(),
            arguments: json!({"z":{"last":1,"first":"水"},"a":2})
                .try_into()
                .unwrap(),
        },
    )
    .unwrap();
    let original = invocation.call().arguments.to_string();
    let gate = middleware
        .prepare(&invocation, None, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(invocation.call().arguments.to_string(), original);
    let ToolGate::Ask { mut pending, .. } = gate else {
        panic!("expected ToolGate::Ask");
    };

    // Unresolved approval holds `unresolved_operations` > 0 until dropped/settled.
    assert_eq!(generation.snapshot().2.unresolved_operations, 1);

    // Withdrawal must release this counter before final retirement can run.
    generation.begin_drain();
    assert!(!generation.retired_token().is_cancelled());
    tokio::time::timeout(Duration::from_secs(1), pending.withdrawn())
        .await
        .expect("withdrawn() must fire promptly on generation retirement");

    // Answering a withdrawn/retired approval fails closed with `ToolError::Execution`.
    let answer_res = pending.answer(true, &CancellationToken::new()).await;
    assert!(
        matches!(answer_res, Err(ToolError::Execution(_))),
        "retired approval must fail closed, got {answer_res:?}"
    );
    assert_eq!(
        generation.snapshot().2.unresolved_operations,
        0,
        "dropping settled/failed approval must release unresolved_operations counter"
    );
}

#[tokio::test]
async fn host_generation_drops_cleanly_without_arc_cycle_after_attach_ingress() {
    use rsi_plugin_host::{HostReverseRouter, PluginBodyStore, PluginWsHub};

    #[derive(Debug)]
    struct CyclePeer {
        _router: Arc<HostReverseRouter>,
    }
    #[async_trait]
    impl HostPeer for CyclePeer {
        async fn request(
            &self,
            _method: &str,
            _payload: Value,
            _cancellation: CancellationToken,
        ) -> Result<Value, RequestFailure> {
            Ok(json!({ "ok": true }))
        }
        async fn shutdown(&self) -> rsi_extension::Result<()> {
            Ok(())
        }
    }

    let body_store = Arc::new(PluginBodyStore::default());
    let ws_hub = Arc::new(PluginWsHub::default());
    let router = Arc::new(HostReverseRouter::new(body_store.clone(), ws_hub.clone()));
    let generation = HostGeneration::new(
        "gen-no-cycle",
        Arc::new(CyclePeer {
            _router: Arc::clone(&router),
        }),
        1,
        vec![],
    );
    let weak_gen = Arc::downgrade(&generation);
    let ingress = Arc::new(PluginHttpIngress::with_admission(
        "default",
        Arc::clone(&generation),
        body_store,
        ws_hub,
        BTreeMap::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        None,
    ));
    router.attach_ingress(&ingress);
    let weak_ingress = Arc::downgrade(&ingress);

    assert!(generation.drain_and_retire(Duration::from_secs(1)).await);
    drop(ingress);
    drop(router);
    drop(generation);

    assert!(
        weak_ingress.upgrade().is_none(),
        "PluginHttpIngress must drop without Arc cycle"
    );
    assert!(
        weak_gen.upgrade().is_none(),
        "HostGeneration (and its PackageLeases) must drop cleanly on retirement"
    );
}

#[test]
fn plugin_host_config_rejects_invalid_ingress_and_web_styles() {
    use rsi_plugin_host::{
        AdmittedPublicRoute, PluginHostConfig, RuntimePackageBinding, RuntimeWebExport,
        SubmitIngressTurnGrant,
    };

    for host_id in [".", ".."] {
        let config = PluginHostConfig {
            host_id: host_id.into(),
            ..Default::default()
        };
        assert!(config.validate().is_err());
    }

    // Duplicate ingress_id rejected
    let dup = PluginHostConfig {
        admitted_public_routes: vec![
            AdmittedPublicRoute {
                slug: "hook-a".into(),
                grant: SubmitIngressTurnGrant {
                    ingress_id: "same-id".into(),
                    allowed_workspaces: std::collections::BTreeSet::from(["/ws".to_owned()]),
                    max_turns_per_hour: 5,
                    agent_preset: None,
                    max_sandbox: SandboxMode::WorkspaceWrite,
                },
            },
            AdmittedPublicRoute {
                slug: "hook-b".into(),
                grant: SubmitIngressTurnGrant {
                    ingress_id: "same-id".into(),
                    allowed_workspaces: std::collections::BTreeSet::from(["/ws".to_owned()]),
                    max_turns_per_hour: 5,
                    agent_preset: None,
                    max_sandbox: SandboxMode::WorkspaceWrite,
                },
            },
        ],
        ..Default::default()
    };
    assert!(dup.validate().is_err());

    // Empty allowed_workspaces rejected
    let empty_ws = PluginHostConfig {
        admitted_public_routes: vec![AdmittedPublicRoute {
            slug: "hook".into(),
            grant: SubmitIngressTurnGrant {
                ingress_id: "hook-1".into(),
                allowed_workspaces: std::collections::BTreeSet::new(),
                max_turns_per_hour: 5,
                agent_preset: None,
                max_sandbox: SandboxMode::WorkspaceWrite,
            },
        }],
        ..Default::default()
    };
    assert!(empty_ws.validate().is_err());

    // DangerFullAccess rejected
    let danger = PluginHostConfig {
        admitted_public_routes: vec![AdmittedPublicRoute {
            slug: "hook".into(),
            grant: SubmitIngressTurnGrant {
                ingress_id: "hook-1".into(),
                allowed_workspaces: std::collections::BTreeSet::from(["/ws".to_owned()]),
                max_turns_per_hour: 5,
                agent_preset: None,
                max_sandbox: SandboxMode::DangerFullAccess,
            },
        }],
        ..Default::default()
    };
    assert!(danger.validate().is_err());

    // Traversal in web_export.styles rejected
    let bad_style = PluginHostConfig {
        runtime: Some(RuntimePackageBinding {
            package: "ext.demo".into(),
            process_export: "extension".into(),
            web_export: Some(RuntimeWebExport {
                export: "web".into(),
                entry: "index.js".into(),
                styles: vec!["../escape.css".into()],
                web_public_config: None,
            }),
            process_config: None,
        }),
        ..Default::default()
    };
    assert!(bad_style.validate().is_err());
}
