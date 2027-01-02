use async_trait::async_trait;
use rsi_agent_composition::{
    AgentCompositionFactory, AgentContributionCatalog, AgentGenerationRootFactory,
};
use rsi_agent_composition_protocol::{
    AgentComposition, AgentCompositionContract, ContributionBatch, ContributionKind,
    PreparedFreshSession,
};
use rsi_agent_kernel::AgentKernel;
use rsi_agent_presets::{
    AgentPresetCatalog, AgentPresetCatalogConfig, AgentPresetProfileCompiler, AgentPresetRoot,
    AgentPresetTrust, COMPOSITION_FILE,
};
use rsi_agent_session_protocol::{
    AgentMessage, AgentMessageContent, AgentMessageSource, AgentPresetId, DomainRequestId,
    FrozenAgentSettings, InputMessageSource, MessageId, MessageOptions, SessionFactBody,
    SessionHeader, SessionId, TurnId, TurnOutcome,
};
use rsi_agent_store_protocol::SessionStore;
use rsi_agent_store_sqlite::SqliteStore;
use rsi_agent_turn_protocol::{
    DomainMutation, SubmitSession, SubmitTurn, TurnClaim, TurnExecution, TurnService,
};
use rsi_agent_workspace_context::{
    WorkspaceContext, WorkspaceContextContract, WorkspaceContextError, WorkspaceContextSnapshot,
    WorkspaceContributorFactory, WorkspaceSkillInvocation, WorkspaceSkillRequests,
};
use rsi_ai_protocol::ModelRef;
use rsi_meta::{
    ActivationPlan, ConfigValue, PluginFactory, PreparedActivation, ResolvedFactory, Runtime,
    UpdateMode,
};
use rsi_meta_profile::{ProfileCompiler, ProfileEnvironment, ProfileLimits};
use rsi_meta_scope::ScopeRoot;
use rsi_sandbox::SandboxMode;
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct Source {
    snapshot: Mutex<WorkspaceContextSnapshot>,
    requests: Mutex<Vec<Vec<String>>>,
}
#[async_trait]
impl WorkspaceContext for Source {
    async fn agents(
        &self,
        _: &rsi_agent_session_protocol::ExecutionCoordinates,
        _: Option<&rsi_execution::ExecutionLease>,
        _: Option<&str>,
        _: &std::collections::BTreeSet<String>,
        _: CancellationToken,
    ) -> Result<Vec<rsi_agent_workspace_context::WorkspaceAgentDefinition>, WorkspaceContextError>
    {
        Ok(Vec::new())
    }
    async fn skills(
        &self,
        _: &rsi_agent_session_protocol::ExecutionCoordinates,
        _: Option<&rsi_execution::ExecutionLease>,
        _: Option<&str>,
        _: rsi_agent_workspace_context::SkillAudience,
        _: CancellationToken,
    ) -> Result<rsi_agent_session_protocol::SessionResourceValue, WorkspaceContextError> {
        Ok(rsi_agent_session_protocol::SessionResourceValue::List {
            entries: Vec::new(),
        })
    }
    async fn snapshot(
        &self,
        _: &rsi_agent_session_protocol::ExecutionCoordinates,
        _: Option<&rsi_execution::ExecutionLease>,
        requests: &WorkspaceSkillRequests,
    ) -> Result<WorkspaceContextSnapshot, WorkspaceContextError> {
        self.requests
            .lock()
            .unwrap()
            .push(requests.names().to_vec());
        let mut snapshot = self.snapshot.lock().unwrap().clone();
        snapshot.invocations = requests
            .names()
            .iter()
            .map(|name| WorkspaceSkillInvocation {
                name: name.clone(),
                source: "fixture/SKILL.md".into(),
                text: format!("Instructions for {name}"),
            })
            .collect();
        Ok(snapshot)
    }
}
#[derive(Debug)]
struct SourceFactory(Arc<Source>);
#[async_trait]
impl PluginFactory for SourceFactory {
    fn prepare(&self, _: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(ConfigValue::Null))
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        plan.provide_local::<WorkspaceContextContract>(self.0.clone())
    }
}

struct Fixture {
    temp: tempfile::TempDir,
    profile: PathBuf,
    runtime: Runtime,
    service: Arc<dyn AgentComposition>,
    source: Arc<Source>,
}

async fn verify_closed(root: impl AsRef<std::path::Path>) {
    // Settlement cancellation can leave an already-dispatched SQLite reader
    // holding the writer lease. Offline verification requires its actual close.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match SqliteStore::verify(root.as_ref()) {
                Ok(()) => break,
                Err(rsi_agent_store_protocol::StoreError::WriterLocked) => {
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                }
                Err(error) => panic!("offline verification failed: {error}"),
            }
        }
    })
    .await
    .expect("the final SQLite operation released its writer lease");
}
fn snapshot(instructions: bool) -> WorkspaceContextSnapshot {
    WorkspaceContextSnapshot {
        complete: true,
        diagnostic: None,
        instructions_sha256: if instructions { "a" } else { "b" }.repeat(64),
        instructions: instructions.then(|| "Workspace instructions".into()),
        skill_catalog_sha256: "c".repeat(64),
        skill_catalog: None,
        invocations: vec![],
    }
}
fn source_program(context_id: &str) -> String {
    format!(
        "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"{context_id}\"\nplugin = \"fixture.context\"\n[[steps]]\nkind = \"plugin\"\nid = \"workspace\"\nplugin = \"fixture.workspace\"\n"
    )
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
    async fn new(initial: WorkspaceContextSnapshot) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let preset_root = temp.path().join("presets");
        let directory = preset_root.join("test-agent");
        fs::create_dir_all(&directory).unwrap();
        let profile = directory.join(COMPOSITION_FILE);
        fs::write(&profile, source_program("context")).unwrap();
        for name in ["config", "state", "cache"] {
            fs::create_dir_all(temp.path().join(name)).unwrap();
        }
        let environment = ProfileEnvironment::new(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("state"),
            temp.path().join("cache"),
            temp.path().join("tmp"),
            "test",
            BTreeMap::new(),
        )
        .unwrap();
        let compiler = AgentPresetProfileCompiler::new(
            ProfileCompiler::new(environment, ProfileLimits::default()),
            ["fixture.context", "fixture.workspace"],
        );
        let presets = AgentPresetCatalog::new(
            AgentPresetCatalogConfig::new(AgentPresetId::new("test-agent").unwrap())
                .with_configured_root(
                    AgentPresetRoot::new(preset_root, AgentPresetTrust::User).unwrap(),
                ),
            compiler,
        )
        .unwrap();
        let contributions = AgentContributionCatalog::new([
            linked(
                "fixture.context",
                rsi_agent_context::DefaultContextBuilderFactory,
            ),
            linked("fixture.workspace", WorkspaceContributorFactory),
        ])
        .unwrap();
        let runtime = Runtime::default();
        let source = Arc::new(Source {
            snapshot: Mutex::new(initial),
            requests: Mutex::new(vec![]),
        });
        for factory in [
            linked("fixture.source", SourceFactory(source.clone())),
            linked("fixture.tools", rsi_tools::ToolsFactory),
            linked("fixture.root", AgentGenerationRootFactory),
            linked(
                "fixture.composition",
                AgentCompositionFactory::new(presets, contributions, ScopeRoot::new(32).unwrap()),
            ),
        ] {
            runtime
                .root()
                .apply(factory, ConfigValue::Null)
                .await
                .unwrap();
        }
        let service = runtime
            .root()
            .lookup_local::<AgentCompositionContract>()
            .unwrap();
        Self {
            temp,
            profile,
            runtime,
            service,
            source,
        }
    }
    fn header(&self, id: &str) -> SessionHeader {
        SessionHeader::new_local(
            SessionId::new(id).unwrap(),
            1,
            self.temp.path().to_str().unwrap(),
            AgentPresetId::new("test-agent").unwrap(),
            FrozenAgentSettings::new(
                "default",
                "system",
                ModelRef::new("deployment", "model").unwrap(),
                SandboxMode::WorkspaceWrite,
                false,
            )
            .unwrap(),
        )
        .unwrap()
    }
    async fn submit(
        &self,
        kernel: &AgentKernel,
        id: &str,
        turn: &str,
        text: &str,
        existing: bool,
    ) -> TurnClaim {
        let session = if existing {
            SubmitSession::Resume(
                kernel
                    .prepare_resume(&SessionId::new(id).unwrap())
                    .await
                    .unwrap(),
            )
        } else {
            SubmitSession::Fresh(
                PreparedFreshSession::new(
                    self.header(id),
                    self.service
                        .pin(&AgentPresetId::new("test-agent").unwrap(), None)
                        .await
                        .unwrap(),
                )
                .unwrap(),
            )
        };
        kernel
            .submit(SubmitTurn {
                reasoning_effort: None,
                session,
                turn_id: TurnId::new(turn).unwrap(),
                text: text.into(),
                model: None,
                sandbox: None,
            })
            .await
            .unwrap();
        kernel
            .claim("fixture", CancellationToken::new())
            .await
            .unwrap()
            .unwrap()
    }
    async fn close(self) {
        drop(self.service);
        assert!(self.runtime.shutdown().await.is_clean());
    }
}

async fn enter(kernel: &AgentKernel, claim: &TurnClaim, request: &str) -> usize {
    let pin = kernel.composition(claim).unwrap();
    let token = CancellationToken::new();
    let context = kernel
        .contribution_context(claim, Vec::new(), token.clone())
        .await
        .unwrap();
    // Supply the same unprepared claims the Executor borrows from Context.
    let mut pending = Vec::new();
    let mut after = context.accepted_fact_seq - 1;
    while after < context.horizon.fact_seq {
        let page = context.facts.read(after, 64).await.unwrap();
        assert!(page.through_seq > after);
        after = page.through_seq;
        for fact in page.facts {
            if fact.body().turn_id() != Some(claim.turn_id()) {
                continue;
            }
            if matches!(fact.body(), SessionFactBody::StepInputsPrepared { .. }) {
                pending.clear();
            } else if fact.claimed_input_count() > 0 {
                pending.push(Arc::unwrap_or_clone(fact));
            }
        }
    }
    let mut batch = ContributionBatch::default();
    for entry in pin.contributions().entries() {
        let ContributionKind::Context(callback) = entry.kind() else {
            continue;
        };
        let output = callback
            .contribute(&context, &pending, token.clone())
            .await
            .unwrap();
        batch
            .append(entry.id(), claim.turn_id(), &context.step_id, output)
            .unwrap();
    }
    token.cancel();
    let (facts, proposals) = batch.into_parts();
    let count = facts.len();
    if proposals.is_empty() {
        assert!(facts.is_empty());
    } else {
        kernel
            .commit_domains(
                claim,
                DomainMutation {
                    guards: vec![],
                    require_uncancelled_turn: false,
                    request_id: DomainRequestId::new(request).unwrap(),
                    proposals,
                    facts,
                },
            )
            .await
            .unwrap();
    }
    count
}

#[tokio::test]
async fn queued_direct_turns_each_invoke_only_their_own_skill_once() {
    let fixture = Fixture::new(snapshot(false)).await;
    let store = Arc::new(SqliteStore::open(fixture.temp.path().join("store")).unwrap());
    let kernel = AgentKernel::recover(store.clone(), fixture.service.clone())
        .await
        .unwrap();
    let workers = kernel.start_workers();
    let lease = kernel.register("fixture".into()).unwrap();
    let first = fixture
        .submit(&kernel, "queued", "first", "/first", false)
        .await;
    let second = kernel
        .submit(SubmitTurn {
            reasoning_effort: None,
            session: SubmitSession::Resume(
                kernel.prepare_resume(first.session_id()).await.unwrap(),
            ),
            turn_id: TurnId::new("second").unwrap(),
            text: "/second".into(),
            model: None,
            sandbox: None,
        })
        .await
        .unwrap();
    assert_eq!(enter(&kernel, &first, "first-input").await, 1);
    assert_eq!(enter(&kernel, &first, "first-repeat").await, 0);
    assert_eq!(
        *fixture.source.requests.lock().unwrap(),
        [vec!["first".to_owned()], vec![]]
    );
    kernel
        .finish_turn(&first, &TurnOutcome::Completed)
        .await
        .unwrap();
    let claim = kernel
        .claim("fixture", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claim.turn_id(), &second.turn_id);
    assert_eq!(enter(&kernel, &claim, "second-input").await, 1);
    assert_eq!(enter(&kernel, &claim, "second-repeat").await, 0);
    assert_eq!(
        *fixture.source.requests.lock().unwrap(),
        [
            vec!["first".to_owned()],
            vec![],
            vec!["second".to_owned()],
            vec![]
        ]
    );
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    drop(lease);
    kernel.shutdown(workers).await.unwrap();
    drop(kernel);
    drop(store);
    verify_closed(fixture.temp.path().join("store")).await;
    fixture.close().await;
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one sequence proves atomic domain behavior across last-good and tombstone recovery"
)]
async fn workspace_last_good_tombstone_and_dedup_are_atomic_domain_behavior() {
    let fixture = Fixture::new(snapshot(true)).await;
    let store = Arc::new(SqliteStore::open(fixture.temp.path().join("store")).unwrap());
    let kernel = AgentKernel::recover(store.clone(), fixture.service.clone())
        .await
        .unwrap();
    let workers = kernel.start_workers();
    let lease = kernel.register("fixture".into()).unwrap();
    let claim = fixture
        .submit(&kernel, "workspace", "turn", "/manual", false)
        .await;
    assert_eq!(enter(&kernel, &claim, "initial").await, 2);
    let before = kernel.domain_states(claim.session_id()).await.unwrap();
    let mut incomplete = snapshot(false);
    incomplete.complete = false;
    let source_failure = "resolve skill directory: permission denied at \"skills/denied\"";
    incomplete.diagnostic = Some(source_failure.into());
    *fixture.source.snapshot.lock().unwrap() = incomplete;
    assert_eq!(enter(&kernel, &claim, "incomplete").await, 1);
    let after = kernel.domain_states(claim.session_id()).await.unwrap();
    assert_eq!(before.len(), after.len());
    let mut matched = false;
    for (old, new) in before.iter().zip(&after) {
        assert_eq!(old.snapshot.identity(), new.snapshot.identity());
        if old.snapshot.identity().id() == "rsi.workspace-context" {
            matched = true;
            let mut expected = old.snapshot.state().value().clone();
            expected["incomplete_reported"] = serde_json::json!(true);
            assert_eq!(&expected, new.snapshot.state().value());
        } else {
            assert_eq!(
                old, new,
                "workspace updates must preserve other owners' domains"
            );
        }
    }
    assert!(matched);
    assert_eq!(enter(&kernel, &claim, "still-incomplete").await, 0);
    assert_eq!(
        kernel.domain_states(claim.session_id()).await.unwrap(),
        after
    );
    *fixture.source.snapshot.lock().unwrap() = snapshot(false);
    assert_eq!(enter(&kernel, &claim, "tombstone").await, 1);
    assert_eq!(enter(&kernel, &claim, "unchanged").await, 0);
    let facts = store
        .read_facts(
            claim.session_id(),
            0,
            64,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap()
        .facts;
    assert_eq!(
        facts
            .iter()
            .filter(|fact| matches!(
                fact.body(),
                SessionFactBody::InputMessageClaimed { content, .. }
                    if content.iter().any(|block| matches!(
                        block,
                        AgentMessageContent::Text { text } if text.contains(source_failure)
                    ))
            ))
            .count(),
        1,
        "source detail is persisted once per incomplete episode"
    );
    assert_eq!(
        facts
            .iter()
            .filter(|fact| matches!(
                fact.body(),
                SessionFactBody::InputMessageClaimed {
                    source: InputMessageSource::AgentInstructions {
                        tombstone: true,
                        ..
                    },
                    ..
                }
            ))
            .count(),
        1
    );
    assert_eq!(
        facts
            .iter()
            .filter(|fact| matches!(
                fact.body(),
                SessionFactBody::InputMessageClaimed {
                    source: InputMessageSource::UserSkillInvocation { .. },
                    ..
                }
            ))
            .count(),
        1
    );
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    drop(lease);
    kernel.shutdown(workers).await.unwrap();
    drop(kernel);
    drop(store);
    verify_closed(fixture.temp.path().join("store")).await;
    fixture.close().await;
}

#[tokio::test]
async fn cold_sqlite_resume_uses_new_codec_generation_without_replaying_workspace_inputs() {
    let fixture = Fixture::new(snapshot(true)).await;
    let root = fixture.temp.path().join("store");
    let session_id = SessionId::new("cold-workspace").unwrap();
    for resumed in [false, true] {
        let store = Arc::new(SqliteStore::open(&root).unwrap());
        let kernel = AgentKernel::recover(store.clone(), fixture.service.clone())
            .await
            .unwrap();
        let workers = kernel.start_workers();
        let lease = kernel.register("fixture".into()).unwrap();
        let claim = fixture
            .submit(
                &kernel,
                session_id.as_str(),
                if resumed { "second" } else { "first" },
                if resumed { "continue" } else { "/manual" },
                resumed,
            )
            .await;
        assert_eq!(
            enter(
                &kernel,
                &claim,
                if resumed {
                    "second-input"
                } else {
                    "first-input"
                }
            )
            .await,
            if resumed { 0 } else { 2 }
        );
        kernel
            .finish_turn(&claim, &TurnOutcome::Completed)
            .await
            .unwrap();
        drop(lease);
        kernel.shutdown(workers).await.unwrap();
        drop(kernel);
        let facts = store
            .read_facts(
                &session_id,
                0,
                64,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
            )
            .await
            .unwrap()
            .facts;
        assert_eq!(
            facts
                .iter()
                .filter(|fact| matches!(fact.body(), SessionFactBody::InputMessageClaimed { .. }))
                .count(),
            2
        );
        drop(store);
        verify_closed(&root).await;
        if !resumed {
            fs::write(&fixture.profile, source_program("new-generation")).unwrap();
        }
    }
    assert_eq!(
        *fixture.source.requests.lock().unwrap(),
        [vec!["manual".to_owned()], vec![]]
    );
    fixture.close().await;
}

#[tokio::test]
async fn incomplete_workspace_retries_a_skill_after_the_input_was_prepared() {
    let mut offline = snapshot(false);
    offline.complete = false;
    let fixture = Fixture::new(offline).await;
    let store = Arc::new(SqliteStore::open(fixture.temp.path().join("store")).unwrap());
    let kernel = AgentKernel::recover(store, fixture.service.clone())
        .await
        .unwrap();
    let workers = kernel.start_workers();
    let lease = kernel.register("fixture".into()).unwrap();
    let claim = fixture
        .submit(&kernel, "retry", "turn", "/later", false)
        .await;
    assert_eq!(enter(&kernel, &claim, "offline").await, 1);
    let (step_id, _) = kernel
        .request_step(&claim, None, vec![], CancellationToken::new())
        .await
        .unwrap();
    let decision = rsi_agent_session_protocol::StepInputDecision::enter(vec![
        rsi_agent_session_protocol::PreparedInput::Claimed {
            claim: rsi_agent_session_protocol::InputClaimRef::new(claim.accepted_seq(), 0).unwrap(),
        },
    ])
    .unwrap();
    let prepared = kernel
        .publish(
            &claim,
            vec![SessionFactBody::StepInputsPrepared {
                turn_id: claim.turn_id().clone(),
                step_id,
                decision,
            }],
        )
        .await
        .unwrap();
    assert!(matches!(
        prepared,
        rsi_agent_turn_protocol::PublishAttempt::Published(_)
    ));
    let context = kernel
        .contribution_context(&claim, vec![], CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(context.prepared_human_seq, claim.accepted_seq());
    *fixture.source.snapshot.lock().unwrap() = snapshot(false);
    assert_eq!(enter(&kernel, &claim, "online").await, 1);
    assert_eq!(enter(&kernel, &claim, "again").await, 0);
    assert_eq!(
        *fixture.source.requests.lock().unwrap(),
        [vec!["later".to_owned()], vec!["later".to_owned()], vec![]]
    );
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    drop(lease);
    kernel.shutdown(workers).await.unwrap();
    fixture.close().await;
}

#[tokio::test]
async fn initial_empty_workspace_does_not_emit_replacement_or_tombstone() {
    let fixture = Fixture::new(snapshot(false)).await;
    let store = Arc::new(SqliteStore::open(fixture.temp.path().join("store")).unwrap());
    let kernel = AgentKernel::recover(store.clone(), fixture.service.clone())
        .await
        .unwrap();
    let workers = kernel.start_workers();
    let lease = kernel.register("fixture".into()).unwrap();
    let claim = fixture
        .submit(&kernel, "empty", "first", "work", false)
        .await;
    assert_eq!(enter(&kernel, &claim, "initial").await, 0);
    let before = kernel.domain_states(claim.session_id()).await.unwrap();
    assert_eq!(enter(&kernel, &claim, "unchanged").await, 0);
    assert_eq!(
        kernel.domain_states(claim.session_id()).await.unwrap(),
        before
    );
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    let claim = fixture
        .submit(&kernel, "empty", "second", "more work", true)
        .await;
    assert_eq!(enter(&kernel, &claim, "next-turn").await, 0);
    assert_eq!(
        kernel.domain_states(claim.session_id()).await.unwrap(),
        before,
        "ordinary input in another Turn must not create a workspace revision"
    );
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    let facts = store
        .read_facts(
            claim.session_id(),
            0,
            64,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap()
        .facts;
    assert!(
        !facts
            .iter()
            .any(|fact| matches!(fact.body(), SessionFactBody::InputMessageClaimed { .. }))
    );
    drop(lease);
    kernel.shutdown(workers).await.unwrap();
    drop(kernel);
    drop(store);
    verify_closed(fixture.temp.path().join("store")).await;
    fixture.close().await;
}

async fn check_independent_fork(kernel: &AgentKernel, parent: &TurnClaim) {
    use rsi_agent_session_protocol::{ForkPoint, ForkTurnSelection};
    let source = parent.header();
    let prepared = kernel
        .prepare_fork(rsi_agent_turn_protocol::PrepareFork {
            source: source.clone(),
            session_id: SessionId::new("independent").unwrap(),
            created_at_ms: 43,
            agent_preset_id: source.agent_preset_id().clone(),
            point: ForkPoint::through(parent.turn_id()),
            turns: ForkTurnSelection::All,
            cancellation: CancellationToken::new(),
        })
        .await
        .unwrap();
    kernel
        .submit(SubmitTurn {
            session: SubmitSession::Fresh(prepared),
            turn_id: TurnId::new("independent-input").unwrap(),
            text: "/new".into(),
            model: None,
            reasoning_effort: None,
            sandbox: None,
        })
        .await
        .unwrap();
    let claim = kernel
        .claim("fixture", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(enter(kernel, &claim, "independent-first").await, 1);
    assert_eq!(enter(kernel, &claim, "independent-repeat").await, 0);
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Compare both cuts of the same parent through an actual model Tool invocation.
async fn fork_boundaries_preserve_only_the_selected_baseline_and_new_user_skills() {
    use rsi_agent_session_protocol::{
        ContributionId, ForkTurnSelection, InputClaimRef, MessageDelivery, PreparedInput,
        StepInputDecision,
    };
    use rsi_agent_turn_protocol::{SpawnAgentRequest, SubmitMessage};
    let fixture = Fixture::new(snapshot(true)).await;
    let store = Arc::new(SqliteStore::open(fixture.temp.path().join("store")).unwrap());
    let kernel = AgentKernel::recover(store.clone(), fixture.service.clone())
        .await
        .unwrap();
    let workers = kernel.start_workers();
    let lease = kernel.register("fixture".into()).unwrap();
    let parent_header = fixture.header("parent");
    kernel
        .submit_message(SubmitMessage {
            session: SubmitSession::Fresh(
                PreparedFreshSession::new(
                    parent_header,
                    fixture
                        .service
                        .pin(&AgentPresetId::new("test-agent").unwrap(), None)
                        .await
                        .unwrap(),
                )
                .unwrap(),
            ),
            message: AgentMessage {
                message_id: MessageId::new("parent-task").unwrap(),
                source: AgentMessageSource::Human { attribution: None },
                content: vec![AgentMessageContent::Text {
                    text: "/parent".into(),
                }],
                options: MessageOptions::default(),
            },
            delivery: MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let parent = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        kernel.claim("fixture", CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    enter(&kernel, &parent, "parent-initial").await;
    let token = CancellationToken::new();
    let context = kernel
        .contribution_context(&parent, Vec::new(), token.clone())
        .await
        .unwrap();
    let bodies = (0..20)
        .map(|index| SessionFactBody::InputMessageClaimed {
            turn_id: parent.turn_id().clone(),
            step_id: context.step_id.clone(),
            source: InputMessageSource::PluginContext {
                tool: None,
                contribution_id: ContributionId::new("fixture.history").unwrap(),
            },
            content: vec![AgentMessageContent::Text {
                text: format!("parent context {index}"),
            }],
        })
        .collect();
    kernel.publish(&parent, bodies).await.unwrap();
    token.cancel();
    drop(context);
    enter(&kernel, &parent, "parent-advanced").await;
    let parent_state = kernel.domain_states(parent.session_id()).await.unwrap();
    kernel
        .finish_turn(&parent, &TurnOutcome::Completed)
        .await
        .unwrap();
    check_independent_fork(&kernel, &parent).await;
    assert_eq!(
        &fixture.source.requests.lock().unwrap()[2..],
        &[vec!["new".to_owned()], vec![]]
    );
    kernel
        .submit_message(SubmitMessage {
            session: SubmitSession::Resume(
                kernel.prepare_resume(parent.session_id()).await.unwrap(),
            ),
            message: AgentMessage {
                message_id: MessageId::new("parent-invoking").unwrap(),
                source: AgentMessageSource::Human { attribution: None },
                content: vec![AgentMessageContent::Text {
                    text: "spawn child".into(),
                }],
                options: MessageOptions::default(),
            },
            delivery: MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let parent = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        kernel.claim("fixture", CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    // The child must be created by an actual model-produced, started Tool.
    let (step_id, _) = kernel
        .request_step(&parent, None, Vec::new(), CancellationToken::new())
        .await
        .unwrap();
    let initial = kernel
        .read_facts(&parent, parent.accepted_seq(), 16)
        .await
        .unwrap();
    let input = initial
        .facts
        .iter()
        .find(|fact| {
            matches!(fact.body(),
                SessionFactBody::InputMessageClaimed {
                    source: InputMessageSource::Human { message_id, .. }, ..
                } if message_id.as_str() == "parent-invoking"
            )
        })
        .unwrap();
    let model_effect = rsi_agent_session_protocol::EffectId::new("spawn-model").unwrap();
    let tool_effect = rsi_agent_session_protocol::EffectId::new("spawn-tool").unwrap();
    let identity = rsi_tools_protocol::ToolResultIdentity::new(
        "fixture",
        "spawn-tool",
        "spawn-call",
        "a".repeat(64),
    )
    .unwrap();
    let model = parent.header().settings().default_model();
    let profile = rsi_ai_protocol::LanguageProfile::new(
        100_000,
        1_000,
        10_000,
        rsi_ai_protocol::ToolDialect::Responses,
        true,
        rsi_ai_protocol::ImageToolResultCapability::No,
        vec![],
    )
    .unwrap();
    let prepared = rsi_ai_protocol::PreparedCallSnapshot {
        call_id: "spawn-request".into(),
        deployment_id: model.deployment().into(),
        model: model.model().into(),
        provider_family: "fixture".into(),
        capability: rsi_ai_protocol::AiCapability::Language,
        protocol: "fixture".into(),
        transport: "memory".into(),
        endpoint_fingerprint: "fixture".into(),
        config_generation: 1,
        credential_source: None,
        retry_policy: rsi_ai_protocol::RetryPolicy::default(),
        language_settings: Some(
            rsi_ai_protocol::PreparedLanguageSettings::new(profile, None).unwrap(),
        ),
    };
    let mut batches = vec![
        vec![SessionFactBody::StepInputsPrepared {
            turn_id: parent.turn_id().clone(),
            step_id,
            decision: StepInputDecision::enter(vec![PreparedInput::Claimed {
                claim: InputClaimRef::new(input.seq(), 0).unwrap(),
            }])
            .unwrap(),
        }],
        vec![SessionFactBody::ModelIntent {
            evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
            },
            price_quote: None,
            turn_id: parent.turn_id().clone(),
            effect_id: model_effect.clone(),
            purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
            snapshot: prepared,
        }],
        vec![SessionFactBody::ModelStarted {
            turn_id: parent.turn_id().clone(),
            effect_id: model_effect.clone(),
        }],
    ];
    batches.push(vec![SessionFactBody::ModelAttemptSettled {
        turn_id: parent.turn_id().clone(),
        effect_id: model_effect.clone(),
        purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
        attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
            [
                rsi_ai_protocol::LanguageEvent::ContentStarted {
                    index: 0,
                    content: rsi_ai_protocol::ContentStart::ToolCall {
                        id: "spawn-call".into(),
                        name: "fixture_spawn".into(),
                        kind: rsi_ai_protocol::ToolCallKind::Function,
                    },
                },
                rsi_ai_protocol::LanguageEvent::ContentDelta {
                    index: 0,
                    delta: rsi_ai_protocol::ContentDelta::ToolArguments("{}".into()),
                },
                rsi_ai_protocol::LanguageEvent::ContentFinished { index: 0 },
                rsi_ai_protocol::LanguageEvent::Finished {
                    reason: rsi_ai_protocol::FinishReason::ToolCalls,
                    replay: None,
                },
            ]
            .into_iter()
            .map(|event| (0, event)),
            true,
        )
        .unwrap(),
    }]);
    batches.push(vec![SessionFactBody::ToolIntent {
        turn_id: parent.turn_id().clone(),
        effect_id: tool_effect.clone(),
        origin: rsi_agent_session_protocol::ToolOrigin::Model {
            effect_id: model_effect,
        },
        program_role: rsi_tools_protocol::ToolProgramRole::Unavailable,
        identity: identity.clone(),
        name: "fixture_spawn".into(),
        arguments: serde_json::json!({}).try_into().unwrap(),
        approval: None,
        parallel_safe: false,
    }]);
    batches.push(vec![SessionFactBody::ToolStarted {
        turn_id: parent.turn_id().clone(),
        effect_id: tool_effect.clone(),
        identity,
    }]);
    let mut intent_seq = None;
    for batch in batches {
        let rsi_agent_turn_protocol::PublishAttempt::Published(facts) =
            kernel.publish(&parent, batch).await.unwrap()
        else {
            panic!("bounded fixture publication");
        };
        if matches!(facts.facts()[0].body(), SessionFactBody::ToolIntent { .. }) {
            intent_seq = Some(facts.facts()[0].seq());
        }
        kernel
            .flush(&parent, facts.facts().last().unwrap().seq())
            .await
            .unwrap();
    }
    let child = kernel
        .spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: kernel
                .tool_caller(&parent, (&tool_effect, intent_seq.unwrap()))
                .unwrap(),
            child_session_id: SessionId::new("child").unwrap(),
            task_name: "child".into(),
            message_id: MessageId::new("child-task").unwrap(),
            message: "/agent-only".into(),
            fork_turns: ForkTurnSelection::All,
        })
        .await
        .unwrap();
    let claim = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        kernel.claim("fixture", CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    assert_eq!(claim.session_id(), &child.session_id);
    kernel
        .submit_message(SubmitMessage {
            session: SubmitSession::Resume(kernel.prepare_resume(&child.session_id).await.unwrap()),
            message: AgentMessage {
                message_id: MessageId::new("human-child").unwrap(),
                source: AgentMessageSource::Human { attribution: None },
                content: vec![AgentMessageContent::Text {
                    text: "/manual".into(),
                }],
                options: MessageOptions::default(),
            },
            delivery: MessageDelivery::NextStep,
        })
        .await
        .unwrap();
    assert_eq!(kernel.claim_pending_step_messages(&claim).await.unwrap(), 1);
    assert_eq!(enter(&kernel, &claim, "child-input").await, 2);
    assert_eq!(
        kernel.domain_states(parent.session_id()).await.unwrap(),
        parent_state
    );
    assert_eq!(
        fixture.source.requests.lock().unwrap().last().unwrap(),
        &vec!["manual".to_owned()]
    );
    let child_facts = store
        .read_facts(
            &child.session_id,
            0,
            64,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap()
        .facts;
    let contributions: Vec<_> = child_facts
        .iter()
        .filter_map(|fact| match fact.body() {
            SessionFactBody::InputMessageClaimed {
                source: InputMessageSource::AgentInstructions { source, .. },
                ..
            } => Some(source.as_str()),
            SessionFactBody::InputMessageClaimed {
                source: InputMessageSource::UserSkillInvocation { name, .. },
                ..
            } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(contributions, ["workspace-baseline", "manual"]);
    assert_eq!(enter(&kernel, &claim, "child-repeat").await, 0);
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    kernel
        .finish_turn(&parent, &TurnOutcome::Completed)
        .await
        .unwrap();
    drop(lease);
    kernel.shutdown(workers).await.unwrap();
    drop(kernel);
    drop(store);
    verify_closed(fixture.temp.path().join("store")).await;
    fixture.close().await;
}
