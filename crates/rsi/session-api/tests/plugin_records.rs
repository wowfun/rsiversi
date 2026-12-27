#![allow(
    clippy::too_many_lines,
    clippy::default_trait_access,
    clippy::match_wildcard_for_single_variants
)]
use async_trait::async_trait;
use futures_util::StreamExt as _;
use rsi_agent_composition_protocol::{
    AgentComposition, AgentCompositionError, AgentCompositionPin,
};
use rsi_agent_kernel::AgentKernel;
use rsi_agent_session_protocol::{
    AgentPresetId, AppendPluginRecordsRequest, DomainRequestId, DomainStateValue,
    EvidenceUnavailable, FeedbackNote, FeedbackRating, ForkPoint, ForkTurnSelection,
    FrozenAgentSettings, MessageDelivery, MessageFeedback, MessageFeedbackChange,
    MessageFeedbackOutcome, MessageId, ModelAttemptBuilder, ModelEventPurpose, PluginProducerId,
    PluginRecord, PluginRecordSegmentRequest, PluginRecordsAppendOutcome, RequestEvidence,
    SessionFactBody, TurnOutcome,
};
use rsi_agent_store_protocol::{
    CasGcRequest, MaintenanceOperationId, PurgeRequest, PurgeTarget, SessionStore as _,
};
use rsi_agent_store_sqlite::SqliteStore;
use rsi_agent_turn_protocol::{ObservationCursor, PublishAttempt, TurnExecution as _};
use rsi_ai_protocol::{
    AiCapability, AiError, ContentDelta, ContentStart, FinishReason, ImageCall, ImageRequest,
    ImageToolResultCapability, LanguageCall, LanguageEvent, LanguageProfile, LanguageRequest,
    ModelRef, PreparedCallSnapshot, PreparedImageCall, PreparedLanguageCall,
    PreparedLanguageSettings, RetryPolicy, ToolDialect,
};
use rsi_api::ApiRegistry;
use rsi_api_protocol::{
    ApiClient, ApiDispatch as _, ApiOutput, ByteBudget, CallOrigin, ConnectionDescription,
    EndpointId, HostEpoch, OperationClass, OperationSpec, RetainedBytes,
};
use rsi_media_protocol::{Media, MediaError, MediaRef, StoredMedia};
use rsi_sandbox::SandboxMode;
use rsi_session::LocalSessionService;
use rsi_session_api::{SessionApi, SessionClient};
use rsi_session_protocol::{
    AgentSettingsSource, CreateSession, ForkDraft, NoApprovalControl, SessionInput,
    SessionService as _, SubmitInput, ValidatedSessionInput,
};
use rsi_tools_protocol::{
    PreparedToolCall, RetainedToolResult, ToolError, ToolResultIdentity, ToolRuntime,
};
use rsi_workspace_protocol::{
    WorkspaceCursor, WorkspaceId, WorkspacePage, WorkspaceRecord, WorkspaceRegistry,
    WorkspaceStatus,
};
use serde_json::json;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct InProcessApiClient {
    registry: Arc<ApiRegistry>,
    description: ConnectionDescription,
    inputs: ByteBudget,
}

impl InProcessApiClient {
    fn new(registry: Arc<ApiRegistry>, description: ConnectionDescription) -> Self {
        Self {
            registry,
            description,
            inputs: ByteBudget::default(),
        }
    }
}

#[async_trait]
impl ApiClient for InProcessApiClient {
    fn description(&self) -> &ConnectionDescription {
        &self.description
    }
    async fn operations(&self) -> rsi_api_protocol::Result<rsi_api_protocol::OperationCatalog> {
        rsi_api_protocol::OperationCatalog::new(self.registry.operations()?)
    }
    async fn operation(
        &self,
        key: &rsi_api_protocol::OperationKey,
    ) -> rsi_api_protocol::Result<OperationSpec> {
        self.registry.operation(key, &CallOrigin::Local)
    }
    fn input_budget(&self, _: OperationClass) -> ByteBudget {
        self.inputs.clone()
    }
    async fn call(
        &self,
        operation: &OperationSpec,
        input: RetainedBytes,
    ) -> rsi_api_protocol::Result<ApiOutput> {
        self.registry
            .admit(&operation.call(), CallOrigin::Local)?
            .invoke(input)
            .await
    }
}

#[derive(Debug)]
struct EmptyTools;

#[async_trait]
impl ToolRuntime for EmptyTools {
    fn visit_definitions(&self, _: &mut dyn FnMut(&rsi_tools_protocol::ToolDefinition)) {}
    fn scheduling(&self, _: &str) -> Option<rsi_tools_protocol::ToolScheduling> {
        None
    }
    fn program_role(&self, _: &str) -> Option<rsi_tools_protocol::ToolProgramRole> {
        None
    }
    fn program_roles(
        &self,
    ) -> std::collections::BTreeMap<String, rsi_tools_protocol::ToolProgramRole> {
        std::collections::BTreeMap::new()
    }
    fn definition(&self, _: &str) -> Option<rsi_tools_protocol::ToolDefinition> {
        None
    }
    fn prepare(
        &self,
        _: rsi_tools_protocol::ToolInvocation,
    ) -> Result<Box<dyn PreparedToolCall>, ToolError> {
        Err(ToolError::Sealed)
    }
    fn query(&self, _: &ToolResultIdentity) -> Result<RetainedToolResult, ToolError> {
        Err(ToolError::Sealed)
    }
    async fn wait(
        &self,
        _: &ToolResultIdentity,
        _: CancellationToken,
    ) -> Result<RetainedToolResult, ToolError> {
        Err(ToolError::Sealed)
    }
    fn commit(&self, _: &ToolResultIdentity) -> Result<(), ToolError> {
        Err(ToolError::Sealed)
    }
}

#[derive(Debug)]
struct TestComposition;

#[async_trait]
impl AgentComposition for TestComposition {
    async fn default_preset_id(&self) -> Result<AgentPresetId, AgentCompositionError> {
        Ok(AgentPresetId::new("default").unwrap())
    }
    async fn pin(
        &self,
        preset_id: &AgentPresetId,
        _seed: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> Result<AgentCompositionPin, AgentCompositionError> {
        AgentCompositionPin::new(
            preset_id.clone(),
            "a".repeat(64),
            Arc::new(EmptyTools),
            Arc::new(rsi_agent_context::DefaultContextBuilder::default()),
            rsi_agent_composition_protocol::DomainCatalog::default(),
            rsi_agent_composition_protocol::ContributionCatalog::default(),
            Arc::new(()),
        )
    }
}

#[derive(Debug)]
struct TestWorkspace(PathBuf);

fn workspace_id() -> WorkspaceId {
    WorkspaceId::parse("a".repeat(64)).unwrap()
}

#[async_trait]
impl WorkspaceRegistry for TestWorkspace {
    async fn find(
        &self,
        _: &rsi_workspace_protocol::WorkspaceKey,
    ) -> rsi_workspace_protocol::Result<Option<WorkspaceRecord>> {
        self.get(&workspace_id()).await.map(Some)
    }
    async fn display_order(
        &self,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceDisplayOrder> {
        unreachable!()
    }
    async fn insert_before(
        &self,
        _: &WorkspaceId,
        _: Option<&WorkspaceId>,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceDisplayOrder> {
        unreachable!()
    }
    async fn check_folders(
        &self,
        _: &rsi_workspace_protocol::WorkspaceId,
        _: Vec<String>,
    ) -> rsi_workspace_protocol::Result<Vec<rsi_workspace_protocol::WorkspaceStatus>> {
        unreachable!("folder checks are not used by this fixture")
    }
    async fn update(
        &self,
        _: &WorkspaceId,
        _: Option<rsi_workspace_protocol::WorkspaceName>,
        _: Option<Vec<String>>,
    ) -> rsi_workspace_protocol::Result<WorkspaceRecord> {
        unreachable!()
    }
    async fn order_seed(
        &self,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceOrderSeed> {
        unreachable!()
    }
    async fn get(&self, id: &WorkspaceId) -> rsi_workspace_protocol::Result<WorkspaceRecord> {
        Ok(WorkspaceRecord {
            extra_paths: Vec::new(),
            environment_revision: 1,
            name: None,
            created_at_ms: None,
            renamed_at_ms: None,
            id: id.clone(),
            coordinates: rsi_workspace_protocol::ExecutionCoordinates::new(
                rsi_workspace_protocol::ExecutionLocation::Local,
                self.0.to_str().unwrap(),
            )
            .unwrap(),
        })
    }
    async fn list(
        &self,
        _: Option<WorkspaceCursor>,
        _: usize,
    ) -> rsi_workspace_protocol::Result<WorkspacePage> {
        Ok(WorkspacePage {
            records: vec![],
            next: None,
        })
    }
    async fn register_at(
        &self,
        _: &rsi_workspace_protocol::ExecutionLocation,
        _: &Path,
    ) -> rsi_workspace_protocol::Result<WorkspaceRecord> {
        self.get(&workspace_id()).await
    }
    async fn status(&self, _: &WorkspaceId) -> rsi_workspace_protocol::Result<WorkspaceStatus> {
        Ok(WorkspaceStatus::Ok)
    }
    async fn delete_registration(&self, _: &WorkspaceId) -> rsi_workspace_protocol::Result<bool> {
        Ok(false)
    }
}

#[derive(Debug)]
struct TestSettings;
impl AgentSettingsSource for TestSettings {
    fn current(&self) -> rsi_session_protocol::Result<FrozenAgentSettings> {
        Ok(FrozenAgentSettings::new(
            "default",
            "system",
            ModelRef::new("test", "model").unwrap(),
            SandboxMode::ReadOnly,
            false,
        )
        .unwrap())
    }
}

#[derive(Debug)]
struct TestLanguage;
#[async_trait]
impl LanguageCall for TestLanguage {
    fn describe(
        &self,
        model: &ModelRef,
    ) -> Result<rsi_ai_protocol::LanguageModelDescription, AiError> {
        let profile = LanguageProfile::new(
            128_000,
            4_096,
            16_384,
            ToolDialect::Responses,
            false,
            ImageToolResultCapability::No,
            Vec::new(),
        )
        .unwrap();
        Ok(rsi_ai_protocol::LanguageModelDescription::new(
            model.clone(),
            profile,
            1,
            "fixture",
            "fixture",
            "memory",
            "fixture",
        )
        .unwrap())
    }
    async fn prepare(
        &self,
        _: ModelRef,
        _: LanguageRequest,
    ) -> Result<Box<dyn PreparedLanguageCall>, AiError> {
        unreachable!()
    }
}

#[derive(Debug)]
struct NoImage;
#[async_trait]
impl ImageCall for NoImage {
    fn describe(&self, _: &ModelRef) -> Result<(), AiError> {
        unreachable!()
    }
    async fn prepare(
        &self,
        _: ModelRef,
        _: ImageRequest,
    ) -> Result<Box<dyn PreparedImageCall>, AiError> {
        unreachable!()
    }
}

#[derive(Debug)]
struct NoMedia;
#[async_trait]
impl Media for NoMedia {
    async fn import_image_with_options(
        &self,
        _: bytes::Bytes,
        _: rsi_media_protocol::ImageImportOptions,
    ) -> rsi_media_protocol::Result<MediaRef> {
        unreachable!()
    }
    async fn read(&self, r: &MediaRef) -> rsi_media_protocol::Result<StoredMedia> {
        Err(MediaError::NotFound(r.id.clone()))
    }
}

struct Stack {
    store: Arc<SqliteStore>,
    kernel: Arc<AgentKernel>,
    workers: rsi_agent_kernel::KernelWorkers,
    api: SessionApi,
    transport: Arc<InProcessApiClient>,
    client: SessionClient,
}

impl Stack {
    async fn open(store_dir: &Path, ws_dir: &Path) -> Self {
        let store = Arc::new(SqliteStore::open(store_dir).unwrap());
        let composition = Arc::new(TestComposition);
        let kernel = Arc::new(
            AgentKernel::recover(store.clone(), composition.clone())
                .await
                .unwrap(),
        );
        let workers = kernel.start_workers();
        let execution = rsi_meta::Execution::native(tokio::runtime::Handle::current());
        let ws_canon =
            rsi_workspace_protocol::canonical_native_path(ws_dir.canonicalize().unwrap());
        let service: Arc<dyn rsi_session_protocol::SessionIngress> =
            Arc::new(LocalSessionService::new(
                execution.clone(),
                kernel.clone(),
                kernel.clone(),
                kernel.clone(),
                store.clone(),
                rsi_agent_context::ContextBudget::default(),
                composition,
                Arc::new(TestWorkspace(ws_canon)),
                Arc::new(TestSettings),
                Arc::new(TestLanguage),
                Arc::new(NoImage),
                Arc::new(NoMedia),
                Arc::new(NoApprovalControl),
            ));
        let registry = Arc::new(ApiRegistry::new(execution));
        let api = SessionApi::register(registry.as_ref(), &service).unwrap();
        let desc = ConnectionDescription {
            wire_version: rsi_api_protocol::API_WIRE_VERSION,
            endpoint_id: EndpointId::from_bytes([7; 16]),
            host_epoch: HostEpoch::from_bytes([8; 16]),
        };
        let local_api = Arc::new(InProcessApiClient::new(registry, desc));
        let client = SessionClient::new(local_api.clone());
        Self {
            store,
            kernel,
            workers,
            api,
            transport: local_api,
            client,
        }
    }

    async fn close(self) {
        self.api.close().await;
        self.kernel.shutdown(self.workers).await.unwrap();
    }
}

fn text_input(text: &str) -> ValidatedSessionInput {
    ValidatedSessionInput::try_from(vec![SessionInput::Text { text: text.into() }]).unwrap()
}

#[tokio::test]
async fn history_uses_the_session_id_for_first_and_continuation_pages() {
    use rsi_agent_session_protocol::SessionId;
    use serde_json::Value;

    let temp = tempfile::tempdir().unwrap();
    let stack = Stack::open(&temp.path().join("store"), temp.path()).await;
    let session_id = SessionId::new("history-reader").unwrap();
    let handle = stack
        .client
        .create(CreateSession {
            fork: None,
            workspace_id: workspace_id(),
            session_id: session_id.clone(),
            agent_preset_id: None,
        })
        .await
        .unwrap();
    let header = handle.header().await.unwrap();
    let operation = rsi_session_api::Operation::History.spec();
    let read = async |target: Value, before: Option<u64>| {
        rsi_api_protocol::call_json::<_, Value, Value>(
            stack.transport.as_ref(),
            &operation,
            &json!({"target":target,"input":{"limit":1,"before":before,"include_coordinates":before.is_none()}}),
        )
        .await
        .unwrap()
    };
    let opened = read(json!(session_id), None).await.unwrap();
    let target = json!(session_id);
    assert_eq!(opened["target"], target);
    assert_eq!(opened["coordinates"], json!(header.coordinates()));
    let bound = read(target, Some(1)).await.unwrap();
    assert_eq!(bound["body"], opened["body"]);
    assert!(bound.get("coordinates").is_none());
    assert_eq!(
        read(json!("absent-session"), Some(1)).await.unwrap_err()["code"],
        "not_found"
    );
    stack.close().await;
}

#[tokio::test]
async fn identified_submission_and_recovery_use_the_scoped_session_id() {
    use rsi_agent_session_protocol::SessionId;
    use rsi_session_api::Operation;
    use serde_json::Value;

    let temp = tempfile::tempdir().unwrap();
    let stack = Stack::open(&temp.path().join("store"), temp.path()).await;
    let id = SessionId::new("first-prompt").unwrap();
    let _draft = stack
        .client
        .create(CreateSession {
            workspace_id: workspace_id(),
            session_id: id.clone(),
            agent_preset_id: None,
            fork: None,
        })
        .await
        .unwrap();
    let call = async |operation: Operation, target: Value, input: &Value| {
        rsi_api_protocol::call_json::<_, Value, Value>(
            stack.transport.as_ref(),
            &operation.spec(),
            &json!({"target":target,"input":input}),
        )
        .await
        .unwrap()
    };
    let message = json!("identified");
    let request = json!({"message_id":message,"delivery":"next_step","content":[{"kind":"text","text":"context"}]});
    let missing = json!("absent-session");
    assert_eq!(
        call(Operation::Submit, missing.clone(), &request)
            .await
            .unwrap_err()["code"],
        "not_found"
    );
    assert_eq!(
        call(Operation::MessageStatus, json!(id), &message)
            .await
            .unwrap_err()["code"],
        "not_found"
    );
    let accepted = call(Operation::Submit, json!(id), &request).await.unwrap();
    assert_eq!(accepted["target"], json!(id));
    assert_eq!(accepted["body"]["session_id"], json!(id));
    assert_eq!(accepted["body"]["message_id"], message);
    let status = call(Operation::MessageStatus, json!(id), &message)
        .await
        .unwrap();
    assert_eq!(status["target"], json!(id));
    assert_eq!(status["body"]["message_id"], message);
    assert_eq!(
        status["body"]["accepted_control_seq"],
        accepted["body"]["accepted_control_seq"]
    );
    assert_eq!(
        call(Operation::MessageStatus, missing.clone(), &message)
            .await
            .unwrap_err()["code"],
        "not_found"
    );
    let stop = json!({"target":{"kind":"session","id":{"keep_inbox":false}},"reason":"user"});
    assert_eq!(
        call(Operation::Cancel, missing, &stop).await.unwrap_err()["code"],
        "not_found"
    );
    assert_eq!(
        call(Operation::Cancel, json!(id), &stop).await.unwrap()["target"],
        json!(id)
    );
    stack.close().await;
}

async fn run_simulated_turn(
    kernel: &AgentKernel,
    executor_name: &str,
    answer_text: &str,
) -> (rsi_agent_session_protocol::TurnId, u64) {
    let claim = kernel
        .claim(executor_name, CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let turn_id = claim.turn_id().clone();
    kernel.claim_pending_step_messages(&claim).await.unwrap();
    let (step_id, _) = kernel
        .request_step(&claim, None, Vec::new(), CancellationToken::new())
        .await
        .unwrap();
    let page = kernel
        .read_facts(&claim, claim.accepted_seq().saturating_sub(1), 16)
        .await
        .unwrap();
    let mut prepared_messages = Vec::new();
    for fact in &page.facts {
        for ordinal in 0..fact.claimed_input_count() {
            prepared_messages.push(rsi_agent_session_protocol::PreparedInput::Claimed {
                claim: rsi_agent_session_protocol::InputClaimRef::new(
                    fact.seq(),
                    u32::try_from(ordinal).unwrap(),
                )
                .unwrap(),
            });
        }
    }
    let decision = rsi_agent_session_protocol::StepInputDecision::enter(prepared_messages).unwrap();
    let effect_id = rsi_agent_session_protocol::EffectId::new(format!("eff-{turn_id}")).unwrap();
    let snapshot = PreparedCallSnapshot {
        call_id: format!("call-{turn_id}"),
        deployment_id: "test".into(),
        provider_family: "fixture".into(),
        capability: AiCapability::Language,
        model: "model".into(),
        protocol: "fixture".into(),
        transport: "memory".into(),
        endpoint_fingerprint: "fixture".into(),
        config_generation: 1,
        credential_source: None,
        retry_policy: RetryPolicy::default(),
        language_settings: Some(
            PreparedLanguageSettings::new(
                LanguageProfile::new(
                    128_000,
                    4_096,
                    16_384,
                    ToolDialect::Responses,
                    false,
                    ImageToolResultCapability::No,
                    Vec::new(),
                )
                .unwrap(),
                None,
            )
            .unwrap(),
        ),
    };
    kernel
        .publish(
            &claim,
            vec![
                SessionFactBody::StepInputsPrepared {
                    turn_id: turn_id.clone(),
                    step_id,
                    decision,
                },
                SessionFactBody::ModelIntent {
                    turn_id: turn_id.clone(),
                    effect_id: effect_id.clone(),
                    snapshot,
                    purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
                    price_quote: None,
                    evidence: RequestEvidence::Unavailable {
                        reason: EvidenceUnavailable::NotCaptured,
                    },
                },
                SessionFactBody::ModelStarted {
                    turn_id: turn_id.clone(),
                    effect_id: effect_id.clone(),
                },
            ],
        )
        .await
        .unwrap();
    let mut builder = ModelAttemptBuilder::default();
    builder
        .push(
            1,
            LanguageEvent::ContentStarted {
                index: 0,
                content: ContentStart::Text,
            },
        )
        .unwrap();
    builder
        .push(
            2,
            LanguageEvent::ContentDelta {
                index: 0,
                delta: ContentDelta::Text(answer_text.into()),
            },
        )
        .unwrap();
    builder
        .push(3, LanguageEvent::ContentFinished { index: 0 })
        .unwrap();
    builder
        .push(
            4,
            LanguageEvent::Finished {
                reason: FinishReason::Stop,
                replay: None,
            },
        )
        .unwrap();
    let attempt = builder.finish(true).unwrap();
    let published = match kernel
        .publish(
            &claim,
            vec![SessionFactBody::ModelAttemptSettled {
                purpose: ModelEventPurpose::Conversation,
                turn_id: turn_id.clone(),
                effect_id,
                attempt,
            }],
        )
        .await
        .unwrap()
    {
        PublishAttempt::Published(facts) => facts,
        PublishAttempt::FlushRequired { .. } => panic!("unexpected flush required"),
    };
    let settled_seq = published.facts()[0].seq();
    kernel.flush(&claim, settled_seq).await.unwrap();
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    (turn_id, settled_seq)
}

#[tokio::test]
async fn native_feedback_and_plugin_records_idle_fork_and_purge() {
    let temp = tempfile::tempdir().unwrap();
    let store_dir = temp.path().join("store");
    let ws_dir = temp.path().join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();

    let stack = Stack::open(&store_dir, &ws_dir).await;
    let _executor = stack.kernel.register("exec-1".into()).unwrap();

    let session_id = rsi_agent_session_protocol::SessionId::new("plugin-records-e2e").unwrap();
    let handle = stack
        .client
        .create(CreateSession {
            fork: None,
            workspace_id: workspace_id(),
            session_id: session_id.clone(),
            agent_preset_id: None,
        })
        .await
        .unwrap();

    // Submit Turn 1 and settle an assistant answer Fact.
    let mut obs = handle
        .observe(ObservationCursor {
            control_seq: 0,
            fact_seq: 0,
        })
        .await
        .unwrap();
    handle
        .submit(SubmitInput {
            origin: Default::default(),
            message_id: MessageId::new("msg-1").unwrap(),
            delivery: MessageDelivery::NextTurn,
            content: text_input("hello turn 1"),
            attribution: None,
            model: None,
            reasoning_effort: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), obs.next())
        .await
        .unwrap();
    let (turn_1, answer_1_seq) = run_simulated_turn(&stack.kernel, "exec-1", "Answer one").await;
    handle.wait_idle().await.unwrap();
    drop(obs);

    // 1. Native MessageFeedback via `change-message-feedback` while idle.
    let fb_outcome = handle
        .change_message_feedback(MessageFeedbackChange {
            message_seq: NonZeroU64::new(answer_1_seq).unwrap(),
            if_version: None,
            value: Some(MessageFeedback {
                rating: FeedbackRating::Positive,
                category: None,
                note: Some(FeedbackNote::try_from("clear answer".to_owned()).unwrap()),
            }),
        })
        .await
        .unwrap();
    assert!(matches!(
        fb_outcome,
        MessageFeedbackOutcome::Saved { current: Some(_) }
    ));

    // 2. Idle `append-plugin-records` (no active Turn!) for ActionCard + `/feedback` note + idempotent retry.
    let producer = PluginProducerId::new("ext.cards").unwrap();
    let cut_1 = stack.store.read_watermarks(&session_id).await.unwrap();
    let append_1 = AppendPluginRecordsRequest {
        request_id: DomainRequestId::new("req-idle-1").unwrap(),
        producer: producer.clone(),
        expected_revision: None,
        records: vec![
            PluginRecord {
                fact_anchor: cut_1.durable_fact_seq,
                kind: "action-cards/decision".into(),
                payload: json!({"cardId": "card-1", "decision": "accepted"}),
            },
            PluginRecord {
                fact_anchor: cut_1.durable_fact_seq,
                kind: "feedback/record".into(),
                payload: json!({"text": "free-form plugin feedback"}),
            },
        ],
        sessions: vec![],
        checkpoint: Some(DomainStateValue::new(json!({"cursor": 2})).unwrap()),
    };
    let out_1 = handle
        .append_plugin_records(append_1.clone())
        .await
        .unwrap();
    let rev_1 = match &out_1 {
        PluginRecordsAppendOutcome::Committed { view, .. } => view.revision,
        other => panic!("expected Committed, got {other:?}"),
    };
    // Idempotent retry of same request_id returns identical Committed outcome!
    let retry_1 = handle
        .append_plugin_records(append_1.clone())
        .await
        .unwrap();
    assert_eq!(out_1, retry_1);

    // Mutated retry with the same request_id fails closed with CommandConflict without corrupting stored records!
    let mut conflicting_retry = append_1;
    conflicting_retry.checkpoint = Some(DomainStateValue::new(json!({"cursor": 999})).unwrap());
    let conflict_err = handle
        .append_plugin_records(conflicting_retry)
        .await
        .unwrap_err();
    assert!(
        matches!(
            conflict_err,
            rsi_session_protocol::SessionError::CommandConflict { .. }
        ),
        "expected CommandConflict on mutated retry, got {conflict_err:?}"
    );
    assert_eq!(
        handle.plugin_records().await.unwrap().state.producers[&producer].checkpoint,
        Some(DomainStateValue::new(json!({"cursor": 2})).unwrap())
    );

    // Submit Turn 2 and append a post-Turn-1 plugin record.
    handle
        .submit(SubmitInput {
            origin: Default::default(),
            message_id: MessageId::new("msg-2").unwrap(),
            delivery: MessageDelivery::NextTurn,
            content: text_input("hello turn 2"),
            attribution: None,
            model: None,
            reasoning_effort: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let (turn_2, _) = run_simulated_turn(&stack.kernel, "exec-1", "Answer two").await;
    handle.wait_idle().await.unwrap();

    let cut_2 = stack.store.read_watermarks(&session_id).await.unwrap();
    let out_2 = handle
        .append_plugin_records(AppendPluginRecordsRequest {
            request_id: DomainRequestId::new("req-idle-2").unwrap(),
            producer: producer.clone(),
            expected_revision: Some(rev_1),
            records: vec![
                PluginRecord {
                    fact_anchor: cut_1.durable_fact_seq,
                    kind: "hook/late".into(),
                    payload: json!({"turn": 1}),
                },
                PluginRecord {
                    fact_anchor: cut_2.durable_fact_seq,
                    kind: "hook/post-turn".into(),
                    payload: json!({"turn": 2}),
                },
            ],
            sessions: vec![],
            checkpoint: Some(DomainStateValue::new(json!({"cursor": 3})).unwrap()),
        })
        .await
        .unwrap();
    assert!(matches!(
        out_2,
        PluginRecordsAppendOutcome::Committed { .. }
    ));
    drop(handle);

    // 3. Stop everything (sidecar offline, cold restart) and reopen from SQLite + CAS!
    stack.close().await;
    let stack = Stack::open(&store_dir, &ws_dir).await;
    let _executor = stack.kernel.register("exec-2".into()).unwrap();
    let reopened = stack.client.attach(&session_id).await.unwrap();
    let fb = reopened
        .message_feedback(NonZeroU64::new(answer_1_seq).unwrap())
        .await
        .unwrap()
        .expect("saved native rating");
    assert_eq!(fb.value.rating, FeedbackRating::Positive);

    let view = reopened.plugin_records().await.unwrap();
    let prod = &view.state.producers[&producer];
    assert_eq!(prod.segments.len(), 2);
    assert_eq!(prod.record_count(), 4);
    let seg_0 = reopened
        .read_plugin_record_segment(PluginRecordSegmentRequest {
            producer: producer.clone(),
            first: 0,
        })
        .await
        .unwrap();
    assert_eq!(seg_0.records.len(), 2);
    assert_eq!(seg_0.records[0].kind, "action-cards/decision");

    let source = stack.store.header(&session_id).await.unwrap();
    let complete = rsi_agent_turn_protocol::TurnService::prepare_fork(
        stack.kernel.as_ref(),
        rsi_agent_turn_protocol::PrepareFork {
            session_id: rsi_agent_session_protocol::SessionId::new("plugin-records-complete")
                .unwrap(),
            created_at_ms: source.created_at_ms() + 1,
            agent_preset_id: source.agent_preset_id().clone(),
            source,
            point: ForkPoint::through(&turn_2),
            turns: ForkTurnSelection::All,
            cancellation: CancellationToken::new(),
        },
    )
    .await
    .unwrap();
    let records = complete
        .baseline()
        .commit()
        .unwrap()
        .updates()
        .iter()
        .find(|update| {
            update.snapshot().identity().id() == rsi_agent_session_protocol::PLUGIN_RECORDS_DOMAIN
        })
        .unwrap()
        .snapshot();
    assert_eq!(
        rsi_agent_session_protocol::PluginRecords::from_snapshot(records).unwrap(),
        view.state
    );
    drop(complete);

    // 4. Offline Fork through Turn 1 (zero external plugin ForkTransform / zero Node processes):
    // retains Turn 1 records (`fact_anchor <= turn_1_cut`) and drops Turn 2 record!
    let fork_id = rsi_agent_session_protocol::SessionId::new("plugin-records-fork").unwrap();
    let forked = stack
        .client
        .create(CreateSession {
            fork: Some(ForkDraft {
                source_session_id: session_id.clone(),
                point: ForkPoint::through(&turn_1),
                turns: ForkTurnSelection::All,
            }),
            workspace_id: workspace_id(),
            session_id: fork_id.clone(),
            agent_preset_id: None,
        })
        .await
        .unwrap();
    let draft_view = forked.plugin_records().await.unwrap();
    assert_eq!(draft_view.durable_fact_seq, 0);
    assert_eq!(draft_view.state.producers[&producer].record_count(), 3);
    let draft_segment = forked
        .read_plugin_record_segment(PluginRecordSegmentRequest {
            producer: producer.clone(),
            first: 2,
        })
        .await
        .unwrap();
    assert!(matches!(
        stack.store.header(&fork_id).await,
        Err(rsi_agent_store_protocol::StoreError::NotFound(_))
    ));
    // Publish forked draft by running a settled Turn so no pending mailbox message blocks purge.
    forked
        .submit(SubmitInput {
            origin: Default::default(),
            message_id: MessageId::new("fork-publish").unwrap(),
            delivery: MessageDelivery::NextTurn,
            content: text_input("publish fork"),
            attribution: None,
            model: None,
            reasoning_effort: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let _ = run_simulated_turn(&stack.kernel, "exec-2", "Fork answer").await;
    forked.wait_idle().await.unwrap();
    let fork_view = forked.plugin_records().await.unwrap();
    let fork_prod = &fork_view.state.producers[&producer];
    assert_eq!(draft_view.revision, fork_view.revision);
    assert_eq!(draft_view.state, fork_view.state);
    assert_eq!(fork_prod.segments.len(), 2);
    assert_eq!(fork_prod.record_count(), 3);
    assert_eq!(fork_prod.segments[0], prod.segments[0]);
    let partial = forked
        .read_plugin_record_segment(PluginRecordSegmentRequest {
            producer: producer.clone(),
            first: 2,
        })
        .await
        .unwrap();
    assert_eq!(partial.records.len(), 1);
    assert_eq!(draft_segment, partial);
    assert_eq!(partial.records[0].kind, "hook/late");
    assert_eq!(partial.records[0].fact_anchor, cut_1.durable_fact_seq);
    assert!(
        fork_prod.checkpoint.is_none(),
        "truncated fork must clear stale post-cut checkpoint"
    );

    // 5. Purge child fork then parent Session via `purge` v2, then verify CAS GC reclaims all segment blobs!
    drop(forked);

    let fork_header = stack.store.header(&fork_id).await.unwrap();
    let fork_cut = stack.store.read_watermarks(&fork_id).await.unwrap();
    let (entered, hold) = stack.store.pause_next_purge_admission();
    let purge = stack.client.purge(PurgeRequest {
        operation_id: MaintenanceOperationId::new("purge-fork").unwrap(),
        targets: vec![PurgeTarget {
            session_id: fork_id.clone(),
            header_sha256: fork_header.fingerprint().to_owned(),
            fact_seq: fork_cut.durable_fact_seq,
            control_seq: fork_cut.durable_control_seq,
        }],
    });
    let read_parent = async {
        tokio::time::timeout(std::time::Duration::from_secs(10), entered)
            .await
            .expect("purge did not reach Store admission")
            .unwrap();
        let page = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            reopened.history_before(None, 1),
        )
        .await;
        drop(hold);
        page
    };
    let (purged, page) = tokio::join!(purge, read_parent);
    assert_eq!(
        page.expect("parent history blocked by child purge")
            .unwrap()
            .facts
            .len(),
        1
    );
    drop(reopened);
    let purge_fork = purged.unwrap().expect("purge fork succeeded");
    assert!(purge_fork.store.complete);

    let unreferenced = stack.client.preview_cas_gc(16).await.unwrap();
    assert_eq!(unreferenced.len(), 1);
    assert_eq!(unreferenced[0].object.sha256, partial.segment.sha256);

    let parent_header = stack.store.header(&session_id).await.unwrap();
    let parent_cut = stack.store.read_watermarks(&session_id).await.unwrap();
    let purge_parent = stack
        .client
        .purge(PurgeRequest {
            operation_id: MaintenanceOperationId::new("purge-parent").unwrap(),
            targets: vec![PurgeTarget {
                session_id: session_id.clone(),
                header_sha256: parent_header.fingerprint().to_owned(),
                fact_seq: parent_cut.durable_fact_seq,
                control_seq: parent_cut.durable_control_seq,
            }],
        })
        .await
        .unwrap()
        .expect("purge parent succeeded");
    assert!(purge_parent.store.complete);

    let unreferenced = stack.client.preview_cas_gc(16).await.unwrap();
    assert_eq!(
        unreferenced.len(),
        3,
        "both parent segments and the child's partial segment become eligible after purge"
    );
    for (idx, target) in unreferenced.into_iter().enumerate() {
        let gc = stack
            .client
            .collect_cas(CasGcRequest {
                operation_id: MaintenanceOperationId::new(format!("gc-{idx}")).unwrap(),
                target,
            })
            .await
            .unwrap();
        assert!(gc.complete);
    }
    assert!(stack.client.preview_cas_gc(16).await.unwrap().is_empty());
    stack.close().await;
}

#[tokio::test]
async fn over_limit_plugin_records_append_writes_zero_orphan_cas_blobs() {
    let temp = tempfile::tempdir().unwrap();
    let store_dir = temp.path().join("store");
    let ws_dir = temp.path().join("ws");
    std::fs::create_dir_all(&store_dir).unwrap();
    std::fs::create_dir_all(&ws_dir).unwrap();

    let stack = Stack::open(&store_dir, &ws_dir).await;
    let _executor = stack.kernel.register("exec-preflight".into()).unwrap();
    let session_id =
        rsi_agent_session_protocol::SessionId::new("plugin-records-preflight").unwrap();
    let handle = stack
        .client
        .create(CreateSession {
            fork: None,
            workspace_id: workspace_id(),
            session_id: session_id.clone(),
            agent_preset_id: None,
        })
        .await
        .unwrap();
    handle
        .submit(SubmitInput {
            origin: Default::default(),
            message_id: MessageId::new("m-preflight-1").unwrap(),
            delivery: MessageDelivery::NextTurn,
            content: text_input("hello preflight"),
            attribution: None,
            model: None,
            reasoning_effort: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let (_, answer_seq) = run_simulated_turn(&stack.kernel, "exec-preflight", "Done").await;
    handle.wait_idle().await.unwrap();

    let producer = PluginProducerId::new("ext.preflight").unwrap();
    let initial_sessions: Vec<_> = (0..60)
        .map(|i| rsi_agent_session_protocol::SessionId::new(format!("child-session-{i}")).unwrap())
        .collect();
    let out_ok = handle
        .append_plugin_records(AppendPluginRecordsRequest {
            request_id: DomainRequestId::new("req-preflight-ok").unwrap(),
            producer: producer.clone(),
            expected_revision: None,
            records: vec![],
            sessions: initial_sessions,
            checkpoint: None,
        })
        .await
        .unwrap();
    assert!(matches!(
        out_ok,
        PluginRecordsAppendOutcome::Committed { .. }
    ));
    assert!(stack.client.preview_cas_gc(16).await.unwrap().is_empty());

    // Now submit a record segment TOGETHER with 5 more sessions (60 + 5 = 65 > MAXIMUM_PRODUCER_SESSION_EDGES = 64).
    // `next_state.to_snapshot()` must reject BEFORE `put_cas`, leaving zero orphan CAS objects!
    let extra_sessions: Vec<_> = (60..65)
        .map(|i| rsi_agent_session_protocol::SessionId::new(format!("child-session-{i}")).unwrap())
        .collect();
    let err = handle
        .append_plugin_records(AppendPluginRecordsRequest {
            request_id: DomainRequestId::new("req-preflight-overflow").unwrap(),
            producer,
            expected_revision: None,
            records: vec![PluginRecord {
                fact_anchor: answer_seq,
                kind: "overflow/probe".into(),
                payload: json!({"should_not_enter_cas": true}),
            }],
            sessions: extra_sessions,
            checkpoint: None,
        })
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("session") || err.to_string().contains("exceeds"),
        "expected session-edge limit rejection, got: {err}"
    );
    assert!(
        stack.client.preview_cas_gc(16).await.unwrap().is_empty(),
        "rejected append_plugin_records must write zero orphan CAS blobs"
    );

    drop(handle);
    stack.close().await;
}
