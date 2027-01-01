use rsi_agent_composition::{
    AgentCompositionFactory, AgentContributionCatalog, AgentGenerationRootFactory,
};
use rsi_agent_composition_protocol::{
    AgentComposition, AgentCompositionContract, AgentSessionDraft, ContributionKind,
    DraftCommandPreparation, SessionProjectionAdapter, SessionProjectionContext,
    ToolPolicyDecision, ToolPolicyRequest,
};
use rsi_agent_kernel::AgentKernel;
use rsi_agent_plan_policy::PlanPolicyFactory;
use rsi_agent_presets::{
    AgentPresetCatalog, AgentPresetCatalogConfig, AgentPresetProfileCompiler, AgentPresetRoot,
    AgentPresetTrust,
};
use rsi_agent_session_protocol::{
    AgentPresetId, CommandArguments, DomainRequestId, FrozenAgentSettings, ProjectionCursor,
    SessionCommandInvocation, SessionHeader, SessionId, TurnId,
};
use rsi_agent_store_protocol::SessionStore;
use rsi_agent_testkit::MemoryStore;
use rsi_agent_turn_protocol::{
    SessionCommands, SessionProjections, SubmitSession, SubmitTurn, TurnExecution, TurnService,
};
use rsi_meta::{ConfigValue, PluginFactory, ResolvedFactory, Runtime, UpdateMode};
use rsi_meta_profile::{ProfileCompiler, ProfileEnvironment, ProfileLimits};
use rsi_meta_scope::ScopeRoot;
use rsi_sandbox::SandboxMode;
use std::{collections::BTreeMap, sync::Arc};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct NoQuestions;
#[async_trait::async_trait]
impl rsi_user_questions_protocol::UserQuestions for NoQuestions {
    async fn ask(
        &self,
        _: rsi_user_questions_protocol::QuestionRequest,
        _: CancellationToken,
    ) -> rsi_user_questions_protocol::Result<rsi_user_questions_protocol::QuestionAnswer> {
        Err(rsi_user_questions_protocol::QuestionError::Cancelled)
    }
    async fn hold(&self, _: &str, _: &str) -> rsi_user_questions_protocol::Result<bool> {
        Ok(false)
    }
    async fn pending(
        &self,
        _: &str,
    ) -> rsi_user_questions_protocol::Result<Vec<rsi_user_questions_protocol::PendingQuestion>>
    {
        Ok(vec![])
    }
    async fn pending_identities(
        &self,
        _: &[&str],
    ) -> rsi_user_questions_protocol::Result<Vec<rsi_user_questions_protocol::PendingIdentity>>
    {
        Ok(vec![])
    }
    fn watch_pending(
        &self,
        _: &[String],
    ) -> rsi_user_questions_protocol::Result<rsi_user_questions_protocol::PendingChanges> {
        Err(rsi_user_questions_protocol::QuestionError::Cancelled)
    }
    async fn answer(
        &self,
        _: &str,
        _: &str,
        _: rsi_user_questions_protocol::QuestionAnswer,
    ) -> rsi_user_questions_protocol::Result<bool> {
        Ok(false)
    }
}
#[derive(Debug)]
struct QuestionsFactory;
#[async_trait::async_trait]
impl PluginFactory for QuestionsFactory {
    fn prepare(&self, _: &ConfigValue) -> rsi_meta::Result<rsi_meta::PreparedActivation> {
        Ok(rsi_meta::PreparedActivation::with_state(
            ConfigValue::Null,
            (),
            0,
        ))
    }
    async fn activate(&self, plan: rsi_meta::ActivationPlan) -> rsi_meta::Result<()> {
        plan.provide_local::<rsi_user_questions_protocol::UserQuestionsContract>(Arc::new(
            NoQuestions,
        ))
    }
}
struct Fixture {
    temp: tempfile::TempDir,
    runtime: Runtime,
    composition: Arc<dyn AgentComposition>,
}
fn linked(id: &str, factory: impl PluginFactory) -> ResolvedFactory {
    ResolvedFactory::linked(
        id,
        "fixture",
        UpdateMode::RestartRequired,
        Arc::new(factory),
    )
}
impl Fixture {
    async fn new() -> Self {
        Self::with_review_tools(true).await
    }
    async fn with_review_tools(review_tools: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let presets_root = temp.path().join("presets");
        let preset = presets_root.join("fixture");
        std::fs::create_dir_all(&preset).unwrap();
        std::fs::write(preset.join("agent.profile.toml"), "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"context\"\nplugin = \"fixture.context\"\n[[steps]]\nkind = \"plugin\"\nid = \"plan\"\nplugin = \"fixture.plan\"\n").unwrap();
        if !review_tools {
            use std::io::Write;
            std::fs::OpenOptions::new()
                .append(true)
                .open(preset.join("agent.profile.toml"))
                .unwrap()
                .write_all(b"[steps.config]\nreview_tools = false\n")
                .unwrap();
        }
        for name in ["config", "state", "cache"] {
            std::fs::create_dir_all(temp.path().join(name)).unwrap();
        }
        let environment = ProfileEnvironment::new(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("state"),
            temp.path().join("cache"),
            temp.path().join("tmp"),
            "fixture",
            BTreeMap::new(),
        )
        .unwrap();
        let presets = AgentPresetCatalog::new(
            AgentPresetCatalogConfig::new(AgentPresetId::new("fixture").unwrap())
                .with_configured_root(
                    AgentPresetRoot::new(presets_root, AgentPresetTrust::User).unwrap(),
                ),
            AgentPresetProfileCompiler::new(
                ProfileCompiler::new(environment, ProfileLimits::default()),
                ["fixture.context", "fixture.plan"],
            ),
        )
        .unwrap();
        let contributions = AgentContributionCatalog::new([
            linked(
                "fixture.context",
                rsi_agent_context::DefaultContextBuilderFactory,
            ),
            linked("fixture.plan", PlanPolicyFactory),
        ])
        .unwrap();
        let runtime = Runtime::default();
        for factory in [
            linked("fixture.tools", rsi_tools::ToolsFactory),
            linked("fixture.questions", QuestionsFactory),
            linked(
                "fixture.store",
                rsi_agent_testkit::MemoryStoreFactory::new(Arc::new(MemoryStore::new())),
            ),
            linked("fixture.root", AgentGenerationRootFactory),
            linked(
                "fixture.composition",
                AgentCompositionFactory::new(presets, contributions, ScopeRoot::new(16).unwrap()),
            ),
            linked("fixture.kernel", rsi_agent_kernel::KernelFactory),
        ] {
            runtime
                .root()
                .apply(factory, ConfigValue::Null)
                .await
                .unwrap();
        }
        let composition = runtime
            .root()
            .lookup_local::<AgentCompositionContract>()
            .unwrap();
        Self {
            temp,
            runtime,
            composition,
        }
    }
    fn header(&self) -> SessionHeader {
        SessionHeader::new_local(
            SessionId::new("plan-fixture").unwrap(),
            1,
            self.temp.path().to_str().unwrap(),
            AgentPresetId::new("fixture").unwrap(),
            FrozenAgentSettings::new(
                "settings",
                "system",
                rsi_ai_protocol::ModelRef::new("fixture", "model").unwrap(),
                SandboxMode::WorkspaceWrite,
                false,
            )
            .unwrap(),
        )
        .unwrap()
    }
    async fn draft(&self) -> AgentSessionDraft {
        AgentSessionDraft::new(self.header(), self.composition.clone())
            .await
            .unwrap()
    }
    async fn stop(self) {
        assert!(self.runtime.shutdown().await.is_clean());
    }
}

fn invocation(draft: &AgentSessionDraft, id: &str, argument: &str) -> SessionCommandInvocation {
    let descriptors = draft.command_descriptors();
    assert_eq!(descriptors.len(), 1);
    assert_eq!(descriptors[0].name(), "plan");
    assert!(descriptors[0].draft_safe());
    SessionCommandInvocation {
        command: descriptors[0].id().clone(),
        request_id: DomainRequestId::new(id).unwrap(),
        expected_revision: draft.revision(),
        arguments: CommandArguments::new(argument.into()).unwrap(),
    }
}
async fn command(draft: &mut AgentSessionDraft, id: &str, argument: &str) {
    let DraftCommandPreparation::Run(prepared) = draft
        .prepare_command(invocation(draft, id, argument))
        .unwrap()
    else {
        panic!("new command")
    };
    let mutation = prepared.execute(CancellationToken::new()).await.unwrap();
    draft.apply_command(mutation).finish().await.unwrap();
}
async fn view(draft: &AgentSessionDraft) -> serde_json::Value {
    let rsi_agent_session_protocol::CommandRevision::Draft { revision } = draft.revision() else {
        panic!("draft revision")
    };
    let context = SessionProjectionContext::new(
        Arc::clone(draft.header()),
        ProjectionCursor::Draft { revision },
        draft.baseline().draft_views(),
    )
    .unwrap();
    let snapshot = SessionProjectionAdapter::new(draft.composition().clone())
        .snapshot(
            &context,
            &rsi_meta::Execution::native(tokio::runtime::Handle::current()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(snapshot.entries().len(), 1);
    snapshot.entries()[0].view().unwrap().value().clone()
}

#[tokio::test]
async fn ordinary_factory_owns_disabled_defaults_commands_projection_and_preset_reset() {
    let fixture = Fixture::new().await;
    let mut draft = fixture.draft().await;
    assert_eq!(draft.composition().contributions().entries().len(), 5);
    assert_eq!(
        view(&draft).await,
        serde_json::json!({"enabled":false,"allow_tools":["ask_user","directory_list","file_read","glob","grep","output_read","plan_write","read","request_plan_execution","todo_write"],"review":{"plan":null,"last_review":null}})
    );
    for (id, argument, expected) in [
        ("enter", "", true),
        ("enter-again", "  ", true),
        ("off", "off", false),
        ("off-again", " off ", false),
    ] {
        command(&mut draft, id, argument).await;
        assert_eq!(view(&draft).await["enabled"], expected);
    }
    let before = draft.revision();
    let image = serde_json::json!({"type":"image","media":{
        "id":"a".repeat(64),"mime":"image/png","bytes":32,"width":1,"height":1}});
    for (text, attachments, reason) in [
        (
            "off",
            serde_json::json!([image]),
            "Attachments cannot accompany /plan off.",
        ),
        (
            "",
            serde_json::json!([image]),
            "Image reader is unavailable",
        ),
        (
            "describe",
            serde_json::json!([{"type":"text","text":"forged attachment"}]),
            "unknown variant",
        ),
    ] {
        let mut request = invocation(&draft, "invalid-envelope", text);
        request.arguments =
            CommandArguments::new(serde_json::json!({"text":text,"attachments":attachments}))
                .unwrap();
        let DraftCommandPreparation::Run(prepared) = draft.prepare_command(request).unwrap() else {
            panic!("new request")
        };
        let failure = prepared
            .execute(CancellationToken::new())
            .await
            .expect_err("invalid attachments");
        assert!(failure.to_string().contains(reason), "{failure}");
        assert_eq!(draft.revision(), before);
    }
    for task in ["on", "toggle", "sketch the layout"] {
        let original = invocation(&draft, "plan-task", &format!(" {task} "));
        let DraftCommandPreparation::Run(prepared) =
            draft.prepare_command(original.clone()).unwrap()
        else {
            panic!("new task")
        };
        let mut mutation = prepared.execute(CancellationToken::new()).await.unwrap();
        let staged = draft
            .prepare_first_command_task(&mut mutation)
            .unwrap()
            .unwrap();
        let initial = staged.initial_commit().unwrap();
        assert_eq!(
            initial.first_command_source().unwrap().invocation_sha256,
            original.digest().unwrap()
        );
        assert_eq!(
            staged.first_command_task().unwrap().content,
            [rsi_agent_session_protocol::AgentMessageContent::Text { text: task.into() }]
        );
        assert_eq!(draft.revision(), before);
    }
    command(&mut draft, "on-again", "").await;
    let prepared = draft
        .prepare_preset_selection(AgentPresetId::new("fixture").unwrap())
        .await
        .unwrap();
    draft.apply_preset_selection(prepared).unwrap();
    assert_eq!(view(&draft).await["enabled"], false);
    drop(draft);
    fixture.stop().await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One draft-to-Kernel policy flow with all constraint assertions.
async fn actual_draft_state_enters_kernel_and_policy_only_adds_constraints() {
    check_actual_draft(true).await;
    check_actual_draft(false).await;
}
#[allow(clippy::too_many_lines)] // Both configurations cross draft, Kernel context, and command boundaries.
async fn check_actual_draft(review_tools: bool) {
    let fixture = Fixture::with_review_tools(review_tools).await;
    let mut draft = fixture.draft().await;
    command(&mut draft, "enable", "").await;
    let pin = draft.composition().clone();
    let store = Arc::new(MemoryStore::new());
    let kernel = AgentKernel::recover(store.clone(), fixture.composition.clone())
        .await
        .unwrap();
    let workers = kernel.start_workers();
    kernel
        .submit(SubmitTurn {
            reasoning_effort: None,
            session: SubmitSession::Fresh(draft.into_fresh()),
            turn_id: TurnId::new("first").unwrap(),
            text: "plan".into(),
            model: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let executor = kernel.register("fixture".into()).unwrap();
    let claim = kernel
        .claim("fixture", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let context = kernel
        .contribution_context(&claim, Vec::new(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(context.domains[0].snapshot.state().value(), &true);
    assert_enabled_plan(&pin, &context, review_tools).await;
    let snapshot = kernel
        .projection_snapshot(fixture.header().session_id(), None)
        .await
        .unwrap();
    assert_eq!(
        snapshot.entries()[0].view().unwrap().value()["enabled"],
        true
    );
    let prepared = kernel
        .prepare_resume(fixture.header().session_id())
        .await
        .unwrap();
    let commands = kernel
        .list(
            kernel
                .prepare_resume(fixture.header().session_id())
                .await
                .unwrap(),
        )
        .await
        .unwrap();
    kernel
        .execute(
            prepared,
            SessionCommandInvocation {
                command: commands.commands()[0].id().clone(),
                request_id: DomainRequestId::new("disable").unwrap(),
                expected_revision: commands.revision(),
                arguments: CommandArguments::new("off".into()).unwrap(),
            },
        )
        .await
        .unwrap();
    let mut current = kernel
        .contribution_context(&claim, Vec::new(), CancellationToken::new())
        .await
        .unwrap();
    let instructions = prepared_instructions(&pin, &current, &[]).await;
    assert!(instructions.starts_with("Plan mode is disabled."));
    assert!(!instructions.contains("Plan mode is enabled."));
    let identity =
        rsi_tools_protocol::ToolResultIdentity::new("owner", "invocation", "call", "a".repeat(64))
            .unwrap();
    let (_, policy) = pin.contributions().tool_policies("bash").next().unwrap();
    let request = ToolPolicyRequest {
        identity: &identity,
        name: "bash",
        arguments: &serde_json::Value::Null,
        sandbox: SandboxMode::ReadOnly,
        require_approval: true,
    };
    assert_eq!(
        policy
            .decide(&current, &request, CancellationToken::new())
            .await
            .unwrap(),
        ToolPolicyDecision::Abstain
    );
    assert_eq!(
        store
            .read_domain_states(fixture.header().session_id(), None, None)
            .await
            .unwrap()
            .states[0]
            .snapshot
            .state()
            .value(),
        &false
    );
    let baseline = &mut Arc::make_mut(&mut current.domains)[0];
    assert!(baseline.revision.get() > 1);
    baseline.revision = rsi_agent_session_protocol::DomainRevision::new(1);
    assert!(prepared_instructions(&pin, &current, &[]).await.is_empty());
    drop((executor, pin, context, current));
    kernel.shutdown(workers).await.unwrap();
    fixture.stop().await;
}

async fn assert_enabled_plan(
    pin: &rsi_agent_composition_protocol::AgentCompositionPin,
    context: &rsi_agent_composition_protocol::ContributionContext,
    review_tools: bool,
) {
    let identity =
        rsi_tools_protocol::ToolResultIdentity::new("owner", "invocation", "call", "a".repeat(64))
            .unwrap();
    for (name, denied) in [
        ("ask_user", false),
        ("output_read", false),
        ("directory_list", false),
        ("file_read", false),
        ("file_read_more", true),
        ("bash", true),
        ("output_read_more", true),
        ("apply_patch", true),
        ("run_code", true),
        ("plan_write", !review_tools),
        ("request_plan_execution", !review_tools),
    ] {
        let request = ToolPolicyRequest {
            identity: &identity,
            name,
            arguments: &serde_json::Value::Null,
            sandbox: SandboxMode::ReadOnly,
            require_approval: true,
        };
        let mut matching = pin.contributions().tool_policies(name);
        let Some((_, policy)) = matching.next() else {
            assert!(!denied, "{name} must require a Plan decision");
            continue;
        };
        assert!(denied, "Plan always abstains on {name}");
        let result = policy
            .decide(context, &request, CancellationToken::new())
            .await
            .unwrap();
        assert!(matches!(result, ToolPolicyDecision::Deny { .. }));
    }
    let review = ["plan_write", "request_plan_execution"];
    for tools in [&[][..], &review[..1], &review[1..]] {
        let text = prepared_instructions(pin, context, tools).await;
        assert!(text.starts_with("Plan mode is enabled."));
        assert!(!text.contains("plan_write") && !text.contains("request_plan_execution"));
        assert!(
            !text.contains("file_read"),
            "allowlist entries may be absent"
        );
    }
    let text = prepared_instructions(pin, context, &review).await;
    assert!(text.starts_with("Plan mode is enabled."));
    for name in ["plan_write", "request_plan_execution"] {
        assert_eq!(
            text.contains(name),
            review_tools,
            "context must name only registered review Tools"
        );
    }
}

async fn prepared_instructions(
    pin: &rsi_agent_composition_protocol::AgentCompositionPin,
    context: &rsi_agent_composition_protocol::ContributionContext,
    offered: &[&str],
) -> String {
    let tools = offered
        .iter()
        .map(|&name| rsi_agent_session_protocol::StepToolName::new(name).unwrap())
        .collect::<Vec<_>>();
    let entry = pin
        .contributions()
        .entries()
        .iter()
        .find(|entry| entry.id().as_str() == "rsi.plan-policy.context")
        .unwrap();
    let ContributionKind::BeforeStep(unit) = entry.kind() else {
        panic!("Plan guidance must replace the current instruction slot, not append chat inputs");
    };
    let selection = rsi_agent_session_protocol::ModelSelection {
        model: context.header.settings().default_model().clone(),
        reasoning_effort: None,
    };
    let request_id = DomainRequestId::new("prepare-plan").unwrap();
    let captured = rsi_agent_composition_protocol::BeforeStepContext {
        pending: &[],
        previous_input_at_ms: None,
        selection: &selection,
        producer: entry.id(),
        previous: None,
        captured: context,
        request_id: &request_id,
        tools: &tools,
    };
    let output = unit
        .prepare(&captured, CancellationToken::new())
        .await
        .unwrap();
    assert!(output.contribution.inputs.is_empty());
    assert!(output.contribution.domains.is_empty());
    assert!(output.decision.is_none());
    if output.instructions.starts_with("Plan mode is enabled.") {
        let filter = output.tools.as_ref().unwrap();
        assert!(filter.admits("read"));
        assert!(!filter.admits("write"));
        assert!(!filter.admits("run_code"));
    } else {
        assert!(output.tools.is_none());
    }
    assert!(output.publications.is_empty());
    assert_eq!(
        output.instructions,
        unit.prepare(&captured, CancellationToken::new())
            .await
            .unwrap()
            .instructions
    );
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    assert!(matches!(
        unit.prepare(&captured, cancellation).await,
        Err(rsi_agent_composition_protocol::ContributionError::Closed)
    ));
    output.instructions
}

#[test]
fn configuration_rejects_duplicates_unknown_fields_invalid_names_and_overflow() {
    for value in [
        serde_json::json!({"allow_tools":["bash","bash"]}),
        serde_json::json!({"allow_tools":["run_code","read","run_code"]}),
        serde_json::json!({"allow_tools":["has space"]}),
        serde_json::json!({"allow_tools":[],"enabled":true}),
        serde_json::json!({"allow_tools":(0..1025).map(|n| format!("tool{n}")).collect::<Vec<_>>()}),
    ] {
        assert!(PlanPolicyFactory.prepare(&value).is_err());
    }
    assert!(PlanPolicyFactory.prepare(&ConfigValue::Null).is_ok());
    let names: Vec<_> = (0..rsi_tools_protocol::MAXIMUM_REGISTERED_TOOLS)
        .map(|n| format!("tool{n}"))
        .collect();
    PlanPolicyFactory
        .prepare(&serde_json::json!({"allow_tools":names}))
        .unwrap();
    assert!(
        PlanPolicyFactory
            .prepare(&serde_json::json!({"allow_tools":[]}))
            .is_ok()
    );
}
