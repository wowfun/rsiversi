use async_trait::async_trait;

#[path = "../../../../fixtures/rsi/execution/metadata.rs"]
mod execution_fixture;
#[path = "contracts/projection.rs"]
mod projection;
#[path = "contracts/resource.rs"]
mod resource;
#[path = "contracts/tool_around.rs"]
mod tool_around;
use rsi_agent_composition_protocol::{
    AgentComposition, AgentCompositionError, AgentCompositionPin, AgentGenerationSeed,
    AgentSessionDraft,
};
use rsi_agent_session_protocol::{AgentPresetId, FrozenAgentSettings, SessionHeader, SessionId};
use rsi_ai_protocol::ModelRef;
use rsi_sandbox::SandboxMode;
use rsi_tools_protocol::{
    PreparedToolCall, RetainedToolResult, ToolCall, ToolDefinition, ToolResultIdentity, ToolRuntime,
};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Default)]
struct EmptyTools {
    definitions: Vec<ToolDefinition>,
    visits: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl ToolRuntime for EmptyTools {
    fn registration_owner(&self, name: &str) -> Option<&str> {
        self.definitions
            .iter()
            .find(|tool| tool.name() == name)
            .map(ToolDefinition::name)
    }

    fn visit_definitions(&self, visitor: &mut dyn FnMut(&rsi_tools_protocol::ToolDefinition)) {
        for definition in &self.definitions {
            visitor(definition);
        }
        self.visits
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    fn scheduling(&self, name: &str) -> Option<rsi_tools_protocol::ToolScheduling> {
        self.definition(name)
            .map(|definition| definition.scheduling())
    }
    fn program_role(&self, name: &str) -> Option<rsi_tools_protocol::ToolProgramRole> {
        self.definitions
            .iter()
            .find(|tool| tool.name() == name)
            .map(ToolDefinition::program_role)
    }
    fn definition(&self, _name: &str) -> Option<rsi_tools_protocol::ToolDefinition> {
        None
    }

    fn prepare(
        &self,
        invocation: rsi_tools_protocol::ToolInvocation,
    ) -> rsi_tools_protocol::Result<Box<dyn PreparedToolCall>> {
        Err(rsi_tools_protocol::ToolError::Unknown(
            invocation.into_call().name,
        ))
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
        Err(rsi_tools_protocol::ToolError::InvalidInput("absent".into()))
    }
}

#[derive(Debug)]
struct GenerationOwner;

#[derive(Debug)]
struct FakeComposition {
    failures: Mutex<BTreeSet<AgentPresetId>>,
    domains: rsi_agent_composition_protocol::DomainCatalog,
}

#[async_trait]
impl AgentComposition for FakeComposition {
    async fn default_preset_id(&self) -> rsi_agent_composition_protocol::Result<AgentPresetId> {
        Ok(AgentPresetId::new("alpha").unwrap())
    }

    async fn pin(
        &self,
        preset_id: &AgentPresetId,
        _seed: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> rsi_agent_composition_protocol::Result<AgentCompositionPin> {
        if self.failures.lock().unwrap().contains(preset_id) {
            return Err(AgentCompositionError::Unavailable {
                preset_id: preset_id.clone(),
                reason: "broken candidate".into(),
            });
        }
        AgentCompositionPin::new(
            preset_id.clone(),
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            Arc::new(EmptyTools {
                definitions: Vec::new(),
                visits: std::sync::atomic::AtomicUsize::new(0),
            }),
            Arc::new(rsi_agent_context::DefaultContextBuilder::default()),
            self.domains.clone(),
            rsi_agent_composition_protocol::ContributionCatalog::default(),
            Arc::new(GenerationOwner),
        )
    }
}

fn header(preset_id: &str) -> SessionHeader {
    SessionHeader::new_local(
        SessionId::new("session-1").unwrap(),
        1,
        "/workspace",
        AgentPresetId::new(preset_id).unwrap(),
        FrozenAgentSettings::new(
            "profile",
            "system",
            ModelRef::new("provider", "model").unwrap(),
            SandboxMode::ReadOnly,
            true,
        )
        .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn request_guidance_is_bounded_replaced_and_removed_without_changing_the_preset() {
    let source = FakeComposition {
        failures: Mutex::new(BTreeSet::new()),
        domains: rsi_agent_composition_protocol::DomainCatalog::default(),
    };
    let header = header("alpha");
    let base = source.pin(header.agent_preset_id(), None).await.unwrap();
    let captured = |text: String| rsi_agent_composition_protocol::RequestToolCatalog {
        middleware: None,
        generation: "application".into(),

        registrations: std::collections::BTreeMap::new(),
        runtime: Arc::new(EmptyTools::default()),
        instructions: text,
        callbacks: None,
    };
    let first = base
        .clone()
        .with_request_catalog(captured("first".into()), &header)
        .unwrap();
    assert!(base.request_instruction().is_none());
    let empty_native = base
        .clone()
        .with_request_catalog(
            rsi_agent_composition_protocol::RequestToolCatalog::empty("native"),
            &header,
        )
        .unwrap();
    assert!(Arc::ptr_eq(&base.tools(), &empty_native.tools()));
    assert_eq!(
        empty_native.request_tool_view(),
        Some(&rsi_agent_session_protocol::ApplicationToolView::Ready {
            generation: "native".into(),
            tools: Arc::default(),
        })
    );
    assert_eq!(first.request_instruction().unwrap().text, "first");
    assert_eq!(
        first.request_instruction().unwrap().producer.as_str(),
        "rsi.application.system-prompt"
    );
    let second = base
        .clone()
        .with_request_catalog(captured("second".into()), &header)
        .unwrap();
    assert_eq!(second.request_instruction().unwrap().text, "second");
    assert_eq!(first.request_instruction().unwrap().text, "first");
    assert!(
        base.clone()
            .with_request_catalog(captured(String::new()), &header)
            .unwrap()
            .request_instruction()
            .is_none()
    );
    assert!(
        first
            .with_unavailable_request_tools("replaced worker")
            .request_instruction()
            .is_none()
    );
    for text in [
        " ".into(),
        "invalid\0text".into(),
        "x".repeat(rsi_agent_session_protocol::MAXIMUM_STEP_INSTRUCTION_BYTES + 1),
    ] {
        assert!(
            base.clone()
                .with_request_catalog(captured(text), &header)
                .is_err()
        );
    }
}

#[derive(Debug)]
struct SessionSelection {
    base: FakeComposition,
    selected: Mutex<Vec<SessionHeader>>,
}
#[async_trait]
impl AgentComposition for SessionSelection {
    async fn default_preset_id(&self) -> rsi_agent_composition_protocol::Result<AgentPresetId> {
        self.base.default_preset_id().await
    }
    async fn pin(
        &self,
        _: &AgentPresetId,
        _: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> rsi_agent_composition_protocol::Result<AgentCompositionPin> {
        panic!("Session draft must not bypass its Header-bound selector")
    }
    async fn pin_session(
        &self,
        header: &SessionHeader,
        seed: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> rsi_agent_composition_protocol::Result<AgentCompositionPin> {
        self.selected.lock().unwrap().push(header.clone());
        self.base.pin(header.agent_preset_id(), seed).await
    }
}

#[tokio::test]
async fn draft_creation_and_switch_both_use_exact_header_bound_selection() {
    let source = Arc::new(SessionSelection {
        base: FakeComposition {
            failures: Mutex::new(BTreeSet::new()),
            domains: rsi_agent_composition_protocol::DomainCatalog::default(),
        },
        selected: Mutex::new(Vec::new()),
    });
    let mut draft = AgentSessionDraft::new(header("alpha"), source.clone())
        .await
        .unwrap();
    draft
        .select_preset(AgentPresetId::new("beta").unwrap())
        .await
        .unwrap();
    assert_eq!(
        *source.selected.lock().unwrap(),
        [header("alpha"), header("beta")]
    );
}

#[tokio::test]
async fn retaining_a_fork_source_preserves_the_prepared_domain_values() {
    use rsi_agent_composition_protocol::{
        DomainBaseline, DomainCatalog, DomainDefinition, DomainError, DomainValidation,
        PreparedFreshSession,
    };
    use rsi_agent_session_protocol::DomainIdentity;

    let domain = DomainDefinition::new(
        DomainIdentity::new("plan", 1).unwrap(),
        &false,
        DomainValidation::NoReferences(|_| Ok(())),
    )
    .unwrap();
    let composition = Arc::new(FakeComposition {
        failures: Mutex::default(),
        domains: DomainCatalog::new([domain.registration()]).unwrap(),
    });
    let mut prepared = AgentSessionDraft::new(header("alpha"), composition)
        .await
        .unwrap()
        .into_fresh();
    let values = prepared.baseline().commit().unwrap().updates().as_ptr();
    let owner = Arc::new(());
    let retained = Arc::downgrade(&owner);
    prepared.retain_source(owner);
    let (captured, pin, baseline) = prepared.into_parts();
    let other = DomainBaseline::new(DomainCatalog::new([domain.registration()]).unwrap()).unwrap();
    assert!(matches!(
        PreparedFreshSession::from_baseline(header("alpha"), pin.clone(), other),
        Err(AgentCompositionError::Domain(DomainError::WrongGeneration))
    ));
    assert!(matches!(
        PreparedFreshSession::from_baseline(header("beta"), pin.clone(), baseline.clone()),
        Err(AgentCompositionError::InvalidInput(_))
    ));
    let prepared =
        PreparedFreshSession::from_baseline(Arc::unwrap_or_clone(captured), pin, baseline).unwrap();
    let (_, _, baseline) = prepared.into_parts();
    assert_eq!(baseline.commit().unwrap().updates().as_ptr(), values);
    assert!(retained.upgrade().is_some());
    drop(baseline);
    assert!(retained.upgrade().is_none());
}

#[tokio::test]
async fn failed_switch_preserves_the_exact_prior_draft_and_success_moves_one_pin() {
    let composition = Arc::new(FakeComposition {
        failures: Mutex::new(BTreeSet::from([AgentPresetId::new("broken").unwrap()])),
        domains: rsi_agent_composition_protocol::DomainCatalog::default(),
    });
    assert_eq!(
        composition.default_preset_id().await.unwrap().as_str(),
        "alpha"
    );
    let mut draft = AgentSessionDraft::new(header("alpha"), composition)
        .await
        .unwrap();

    assert!(
        draft
            .select_preset(AgentPresetId::new("broken").unwrap())
            .await
            .is_err()
    );
    assert_eq!(draft.agent_preset_id().as_str(), "alpha");
    assert_eq!(draft.composition().preset_id().as_str(), "alpha");

    draft
        .select_preset(AgentPresetId::new("beta").unwrap())
        .await
        .unwrap();
    let fresh = draft.into_fresh();
    assert_eq!(fresh.header().agent_preset_id().as_str(), "beta");
    assert_eq!(fresh.composition().preset_id().as_str(), "beta");
    let (header, pin, baseline) = fresh.into_parts();
    assert_eq!(header.agent_preset_id(), pin.preset_id());
    assert!(baseline.commit().is_none());
}

#[tokio::test]
async fn freezing_and_failed_switch_preserve_mutated_initial_state_but_success_resets_defaults() {
    use rsi_agent_composition_protocol::{DomainCatalog, DomainDefinition};
    use rsi_agent_session_protocol::{DomainIdentity, DomainRevision};
    let definition = DomainDefinition::new(
        DomainIdentity::new("plan", 1).unwrap(),
        &false,
        rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| Ok(())),
    )
    .unwrap();
    let domains = DomainCatalog::new([definition.registration()]).unwrap();
    let handle = domains.bind(&definition).unwrap();
    let composition = Arc::new(FakeComposition {
        failures: Mutex::new(BTreeSet::from([AgentPresetId::new("broken").unwrap()])),
        domains,
    });
    let mut draft = AgentSessionDraft::new(header("alpha"), composition)
        .await
        .unwrap();
    let default_digest = draft.baseline().digest().to_owned();
    draft
        .apply_domain_initial_batch(&[handle.propose(DomainRevision::new(0), &true).unwrap()])
        .unwrap();
    let frozen = draft.freeze();
    assert!(std::ptr::eq(frozen.header(), draft.header().as_ref()));
    assert_ne!(frozen.baseline().digest(), default_digest);
    assert_eq!(frozen.baseline().digest(), draft.baseline().digest());
    assert!(
        draft
            .select_preset(AgentPresetId::new("broken").unwrap())
            .await
            .is_err()
    );
    assert_eq!(
        frozen.baseline().digest(),
        draft.freeze().baseline().digest()
    );
    draft
        .select_preset(AgentPresetId::new("beta").unwrap())
        .await
        .unwrap();
    assert_eq!(draft.baseline().digest(), default_digest);
    assert_ne!(frozen.baseline().digest(), default_digest);
    assert_eq!(frozen.header().agent_preset_id().as_str(), "alpha");
    assert_eq!(draft.freeze().header().agent_preset_id().as_str(), "beta");
}

#[test]
fn pin_rejects_non_sha256_source_identity() {
    assert!(matches!(
        AgentCompositionPin::new(
            AgentPresetId::new("alpha").unwrap(),
            "not-a-digest",
            Arc::new(EmptyTools {
                definitions: Vec::new(),
                visits: std::sync::atomic::AtomicUsize::new(0)
            }),
            Arc::new(rsi_agent_context::DefaultContextBuilder::default()),
            rsi_agent_composition_protocol::DomainCatalog::default(),
            rsi_agent_composition_protocol::ContributionCatalog::default(),
            Arc::new(GenerationOwner),
        ),
        Err(AgentCompositionError::InvalidInput(_))
    ));
}

#[tokio::test]
async fn clones_share_the_generation_and_keep_each_session_binding_independent() {
    let source = FakeComposition {
        failures: Mutex::default(),
        domains: rsi_agent_composition_protocol::DomainCatalog::default(),
    };
    let preset = AgentPresetId::new("standard").unwrap();
    let pin = source.pin(&preset, None).await.unwrap();
    assert_eq!(pin.selection().sha256(), pin.source_digest());
    let selected = pin.clone().with_selection(
        rsi_agent_session_protocol::GenerationSelection::new("b".repeat(64)).unwrap(),
    );
    let original = AgentPresetId::new("first").unwrap();
    let bound = selected.clone().for_session_preset(&original);
    let rebound = bound.clone().for_session_preset(&original);
    let reset = rebound.clone().for_session_preset(&preset);

    for current in [&selected, &bound, &rebound, &reset] {
        assert!(current.same_generation(&pin));
        assert_eq!(current.preset_id(), &preset);
        assert_eq!(
            current.source_digest().as_ptr(),
            pin.source_digest().as_ptr()
        );
        assert_eq!(current.selection().sha256(), "b".repeat(64));
    }
    assert_eq!(pin.selection().sha256(), pin.source_digest());
    assert!(selected.selection().preset().is_none());
    assert_eq!(bound.selection().preset(), Some(&preset));
    assert_eq!(
        bound.selection().sha256().as_ptr(),
        rebound.selection().sha256().as_ptr()
    );
    assert!(reset.selection().preset().is_none());
    let other = source.pin(&preset, None).await.unwrap();
    assert!(!pin.same_generation(&other));
}

#[tokio::test]
async fn default_session_resolution_uses_current_preset_with_saved_state() {
    let composition = FakeComposition {
        failures: Mutex::default(),
        domains: rsi_agent_composition_protocol::DomainCatalog::default(),
    };
    let header = header("alpha");
    let pin = composition
        .pin_session(&header, Some(&AgentGenerationSeed::default()))
        .await
        .unwrap();
    assert_eq!(pin.preset_id(), header.agent_preset_id());
}

#[tokio::test]
async fn owned_preset_preparation_cannot_overwrite_a_later_selection_or_another_draft() {
    let composition = Arc::new(FakeComposition {
        failures: Mutex::new(BTreeSet::new()),
        domains: rsi_agent_composition_protocol::DomainCatalog::default(),
    });
    let mut draft = AgentSessionDraft::new(header("alpha"), composition.clone())
        .await
        .unwrap();
    let pending = draft.prepare_preset_selection(AgentPresetId::new("beta").unwrap());
    draft
        .select_preset(AgentPresetId::new("gamma").unwrap())
        .await
        .unwrap();
    assert!(matches!(
        draft.apply_preset_selection(pending.await.unwrap()),
        Err(rsi_agent_composition_protocol::DraftCommandError::Revision { .. })
    ));
    assert_eq!(draft.header().agent_preset_id().as_str(), "gamma");
    let mut other = AgentSessionDraft::new(header("alpha"), composition)
        .await
        .unwrap();
    let prepared = draft
        .prepare_preset_selection(AgentPresetId::new("beta").unwrap())
        .await
        .unwrap();
    assert!(matches!(
        other.apply_preset_selection(prepared),
        Err(rsi_agent_composition_protocol::DraftCommandError::WrongDraft)
    ));
    assert_eq!(other.header().agent_preset_id().as_str(), "alpha");
}

#[tokio::test]
async fn exact_name_lookup_observes_reporting_and_delegation_authority() {
    use rsi_agent_session_protocol::{
        DelegationPolicy, DelegationRole, OutputContract, REPORT_RESULT_TOOL,
    };
    let composition = FakeComposition {
        failures: Mutex::default(),
        domains: rsi_agent_composition_protocol::DomainCatalog::default(),
    };
    let base = composition
        .pin(&AgentPresetId::new("alpha").unwrap(), None)
        .await
        .unwrap();
    base.validate_tool_catalog().unwrap();
    let contract = OutputContract::new(serde_json::json!({"type":"object"})).unwrap();
    let reporting = base
        .clone()
        .with_output_contract("owner", contract.clone())
        .unwrap();
    let assigned = [REPORT_RESULT_TOOL.to_owned()].into();
    assert!(
        reporting
            .clone()
            .without_preset_tools(Some(Arc::new(assigned)))
            .tools()
            .definition(REPORT_RESULT_TOOL)
            .is_some()
    );
    reporting.validate_tool_catalog().unwrap();
    assert!(base.tools().definition(REPORT_RESULT_TOOL).is_none());
    assert_eq!(base.tools().program_role(REPORT_RESULT_TOOL), None);
    assert_eq!(base.tools().scheduling(REPORT_RESULT_TOOL), None);
    assert_eq!(
        reporting.tools().scheduling(REPORT_RESULT_TOOL),
        Some(rsi_tools_protocol::ToolScheduling::Exclusive)
    );
    assert_eq!(
        reporting.tools().program_role(REPORT_RESULT_TOOL),
        Some(rsi_tools_protocol::ToolProgramRole::Unavailable)
    );
    assert_eq!(
        reporting.tools().definition(REPORT_RESULT_TOOL),
        reporting.tools().definitions().into_iter().next()
    );
    assert!(reporting.tools().definition("missing").is_none());
    assert!(
        reporting
            .clone()
            .with_output_contract("duplicate", contract)
            .is_err()
    );
    let policy = DelegationPolicy::freeze(
        Some(&DelegationRole {
            name: "restricted".into(),
            persona: None,
            allow: Some(BTreeSet::new()),
            deny: BTreeSet::new(),
        }),
        [REPORT_RESULT_TOOL.into()].into_iter().collect(),
        None,
    )
    .unwrap();
    let restricted = reporting.clone().for_delegation(Some(&policy));
    restricted.validate_tool_catalog().unwrap();
    assert!(restricted.tool_names().is_empty());
    assert!(restricted.known_tool_role(REPORT_RESULT_TOOL).is_some());
    assert!(restricted.known_tool_role("absent").is_none());
    assert_eq!(
        reporting.tool_names(),
        [REPORT_RESULT_TOOL.to_owned()].into()
    );
    assert!(reporting.known_tool_role(REPORT_RESULT_TOOL).is_some());
    assert!(restricted.tools().definition(REPORT_RESULT_TOOL).is_none());
    assert_eq!(restricted.tools().program_role(REPORT_RESULT_TOOL), None);
    assert_eq!(restricted.tools().scheduling(REPORT_RESULT_TOOL), None);
    assert!(reporting.tools().definition(REPORT_RESULT_TOOL).is_some());
}

fn catalog_pin(definitions: Vec<ToolDefinition>) -> (AgentCompositionPin, Arc<EmptyTools>) {
    let tools = Arc::new(EmptyTools {
        definitions,
        visits: std::sync::atomic::AtomicUsize::new(0),
    });
    let pin = AgentCompositionPin::new(
        AgentPresetId::new("cached-tools").unwrap(),
        "a".repeat(64),
        tools.clone(),
        Arc::new(rsi_agent_context::DefaultContextBuilder::default()),
        rsi_agent_composition_protocol::DomainCatalog::default(),
        rsi_agent_composition_protocol::ContributionCatalog::default(),
        Arc::new(GenerationOwner),
    )
    .unwrap();
    (pin, tools)
}

#[test]
fn request_catalog_binds_each_definition_once_and_shares_the_selected_view() {
    use rsi_agent_composition_protocol::{RequestToolCatalog, RequestToolRoute};
    let (pin, _) = catalog_pin(Vec::new());
    let capture = |definitions: &[&str], registrations: &[(&str, &str)]| {
        let mut catalog = RequestToolCatalog::empty("app");
        catalog.registrations = registrations
            .iter()
            .map(|&(name, id)| (name.into(), id.into()))
            .collect();
        catalog.runtime = Arc::new(EmptyTools {
            definitions: definitions
                .iter()
                .map(|&name| ToolDefinition::new(name, "", true.into()).unwrap())
                .collect(),
            ..Default::default()
        });
        pin.clone()
            .with_request_catalog(catalog, &header("cached-tools"))
    };
    let pairs = [("alpha", "one"), ("beta", "two"), ("gamma", "three")];
    assert!(capture(&["alpha"], &pairs).is_err());
    assert!(capture(&["delta"], &pairs[..1]).is_err());
    assert!(capture(&["alpha", "alpha"], &pairs[..2]).is_err());
    assert!(capture(&["alpha", "beta"], &[("alpha", "one"), ("beta", "one")]).is_err());

    let requested = capture(&["gamma", "alpha", "beta"], &pairs).unwrap();
    let tools = requested.tools();
    for (name, _) in pairs {
        assert!(matches!(
            requested.request_tool_route(name),
            RequestToolRoute::Application(_)
        ));
        assert_eq!(tools.registration_owner(name), Some(name));
    }
    assert!(matches!(
        requested.request_tool_route("other"),
        RequestToolRoute::Native(_)
    ));
    let view = requested.request_tool_view().unwrap();
    let all = view.selected(&["alpha", "beta", "gamma", "other"].map(step_name));
    assert!(std::ptr::eq(view.bindings(), all.bindings()));
    let some = view.selected(&["alpha", "gamma"].map(step_name));
    let rows = some.bindings();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].registration, "one");
    assert_eq!(rows[1].registration, "three");
    assert!(view.selected(&[]).bindings().is_empty());
    assert_eq!(view.bindings().len(), 3);
}

fn step_name(name: &str) -> rsi_agent_session_protocol::StepToolName {
    rsi_agent_session_protocol::StepToolName::new(name).unwrap()
}

#[test]
fn program_declaration_tracks_the_exact_callable_set() {
    use rsi_tools_protocol::ToolProgramRole::{Callable, Coordinator, Unavailable};
    let tool = |name, role| {
        ToolDefinition::new(name, "test", serde_json::json!({"type":"object"}))
            .unwrap()
            .with_program_role(role)
    };
    let (pin, _) = catalog_pin(vec![
        tool("run_code", Coordinator),
        tool("echo", Callable),
        tool("read", Callable),
        tool("other", Unavailable),
    ]);
    let program = |pin: &AgentCompositionPin, names: &[&str]| {
        let names = names.iter().copied().map(step_name).collect();
        let (tools, selection) = pin.model_tools(Some(names)).unwrap();
        assert!(selection.sdk_only && selection.admits("run_code"));
        tools.into_iter().find(|d| d.name() == "run_code").unwrap()
    };
    let all = ["echo", "other", "read", "run_code"];
    let complete = program(&pin, &all);
    let bindings = pin.program_bindings(None);
    assert!(Arc::ptr_eq(
        &bindings,
        &pin.program_bindings(Some(&["echo", "read", "run_code"].map(step_name)))
    ));
    assert_eq!(
        pin.program_bindings(Some(&["echo", "run_code"].map(step_name)))
            .len(),
        1
    );
    let fewer_direct = program(&pin.clone(), &["echo", "read", "run_code"]);
    assert!(std::ptr::eq(
        complete.input_schema(),
        fewer_direct.input_schema()
    ));
    let filtered = program(&pin, &["echo", "run_code"]);
    assert_eq!(
        filtered.input_schema()["$defs"].as_object().unwrap().len(),
        1
    );
    assert_eq!(filtered.input_schema()["$defs"]["echo"]["type"], "object");
    let reserved = pin
        .clone()
        .without_preset_tools(Some(Arc::new(["read".to_owned()].into())));
    assert_eq!(program(&reserved, &["echo", "other", "run_code"]), filtered);
    let again = program(&pin, &all);
    assert!(std::ptr::eq(complete.input_schema(), again.input_schema()));
    let (direct, selection) = pin.model_tools(Some([step_name("read")].into())).unwrap();
    assert!(!selection.sdk_only);
    assert!(selection.admits("read") && !selection.admits("echo"));
    assert_eq!(direct.len(), 1);
    assert_eq!(direct[0].name(), "read");
}

#[test]
fn reserving_the_coordinator_for_an_application_does_not_promote_sdk_bindings() {
    use rsi_tools_protocol::ToolProgramRole;
    let (pin, _) = catalog_pin(vec![
        ToolDefinition::new("run_code", "", serde_json::json!(true))
            .unwrap()
            .with_program_role(ToolProgramRole::Coordinator),
        ToolDefinition::new("echo", "", serde_json::json!(true))
            .unwrap()
            .with_program_role(ToolProgramRole::Callable),
    ]);
    let (projected, _) = pin.model_tools(None).unwrap();
    assert_eq!(projected[0].input_schema()["allOf"][0], true);
    assert_eq!(projected[0].input_schema()["$defs"]["echo"], true);
    let restricted = pin.without_preset_tools(Some(Arc::new(["run_code".to_owned()].into())));
    assert!(restricted.uses_sdk_bindings(Some(&[step_name("echo")])));
    assert!(restricted.model_tools(None).unwrap().0.is_empty());
    assert_eq!(restricted.tools().program_role("run_code"), None);
    assert_eq!(
        restricted.tools().program_role("echo"),
        Some(ToolProgramRole::Callable)
    );
}

#[test]
fn retaining_a_pin_shares_one_binding_until_the_request_changes_it() {
    let (pin, tools) = catalog_pin(Vec::new());
    let owners = Arc::strong_count(&tools);
    let copy = pin.clone().for_session_preset(pin.preset_id());
    assert_eq!(Arc::strong_count(&tools), owners);
    let initial = AgentPresetId::new("original").unwrap();
    let requested = copy.for_session_preset(&initial);
    assert!(requested.same_generation(&pin));
    assert_eq!(requested.header_preset_id(), &initial);
    assert_eq!(pin.header_preset_id(), pin.preset_id());
    requested.validate_tool_catalog().unwrap();
    pin.validate_tool_catalog().unwrap();
    assert_eq!(tools.visits.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[test]
fn cloned_pins_admit_the_borrowed_catalog_only_once() {
    let (pin, tools) = catalog_pin(Vec::new());
    assert!(pin.known_tool_role("absent").is_none());
    pin.validate_tool_catalog().unwrap();
    pin.clone().validate_tool_catalog().unwrap();
    assert_eq!(tools.visits.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[test]
fn filtering_an_admitted_catalog_does_not_recount_the_remaining_schema() {
    let (pin, tools) = catalog_pin(vec![
        ToolDefinition::new("first", "", serde_json::json!(true)).unwrap(),
        ToolDefinition::new("second", "", serde_json::json!(true)).unwrap(),
    ]);
    pin.validate_tool_catalog().unwrap();
    let restricted = pin.without_preset_tools(Some(Arc::new(["first".to_owned()].into())));
    restricted.validate_tool_catalog().unwrap();
    assert_eq!(tools.visits.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert_eq!(restricted.tool_names(), ["second".to_owned()].into());
}

#[test]
fn catalog_rechecks_schema_limit_when_membership_changes() {
    let schema = serde_json::json!({"type":"object", "description":"x".repeat(rsi_ai_protocol::MAX_TOOL_SCHEMA_BYTES / 2)});
    let (pin, tools) = catalog_pin(
        ["first", "second"]
            .into_iter()
            .map(|name| ToolDefinition::new(name, "test", schema.clone()).unwrap())
            .collect(),
    );
    pin.clone()
        .without_preset_tools(Some(Arc::new(["first".to_owned()].into())))
        .validate_tool_catalog()
        .unwrap();
    assert!(matches!(
        pin.validate_tool_catalog(),
        Err(AgentCompositionError::InvalidInput(_))
    ));
    assert!(pin.clone().validate_tool_catalog().is_err());
    assert_eq!(tools.visits.load(std::sync::atomic::Ordering::Relaxed), 2);
    pin.clone()
        .without_preset_tools(Some(Arc::new(["first".to_owned()].into())))
        .validate_tool_catalog()
        .unwrap();
    assert!(pin.validate_tool_catalog().is_err());
}

#[test]
fn full_catalog_with_maximum_escaping_fits_the_request_envelope() {
    use rsi_ai_protocol::{MAX_REQUEST_BYTES, MAX_TOOL_SCHEMA_BYTES, MAX_TOOLS};
    use rsi_tools_protocol::{MAXIMUM_TOOL_DESCRIPTION_BYTES, MAXIMUM_TOOL_IDENTIFIER_BYTES};
    let description = "\n".repeat(MAXIMUM_TOOL_DESCRIPTION_BYTES);
    let schema = serde_json::json!({"x":"y".repeat(MAX_TOOL_SCHEMA_BYTES / MAX_TOOLS - 8)});
    let mut definitions: Vec<_> = (0..MAX_TOOLS)
        .map(|n| {
            let name = format!("{n:0MAXIMUM_TOOL_IDENTIFIER_BYTES$}");
            ToolDefinition::new(name, &description, schema.clone()).unwrap()
        })
        .collect();
    assert_eq!(
        definitions[0].encoded_schema_bytes() * MAX_TOOLS,
        MAX_TOOL_SCHEMA_BYTES
    );
    assert!(serde_json::to_vec(&definitions).unwrap().len() < MAX_REQUEST_BYTES);
    let (pin, _) = catalog_pin(definitions.clone());
    pin.validate_tool_catalog().unwrap();
    definitions.push(ToolDefinition::new("extra", "", serde_json::json!(true)).unwrap());
    definitions[0] = ToolDefinition::new("small", "", serde_json::json!(true)).unwrap();
    let (pin, _) = catalog_pin(definitions);
    assert!(pin.validate_tool_catalog().is_err());
}
