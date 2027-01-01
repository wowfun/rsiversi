use super::*;
use rsi_agent_composition_protocol::{
    ContributionCatalog, ContributionKind, ContributionRegistration, ContributionResult,
    DomainCatalog, DomainDefinition, DomainHandle, SessionCommand, SessionCommandContext,
    SessionCommandRegistration,
};
use rsi_agent_session_protocol::{
    CommandArguments, ContributionId, DomainIdentity, DomainRequestId, SessionCommandDescriptor,
    SessionCommandInvocation,
};
use rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES as FACT_PAGE_BYTES;
use rsi_agent_turn_protocol::{SessionCommands, SessionProjections};

#[tokio::test]
async fn store_admission_command_refusal_preserves_known_prewrite_capacity() {
    for refusal in [
        StoreError::ValidationBusy,
        StoreError::ReadCapacity,
        StoreError::MailboxFull,
    ] {
        let memory = Arc::new(MemoryStore::new());
        let store = Arc::new(FactReadRaceStore::new(memory.clone()));
        let fixture = Fixture::start(store.clone(), false).await;
        let invocation = fixture.invocation("busy-command", true).await;
        let before = memory.read_watermarks(&fixture.session_id).await.unwrap();
        *store.commit_admission_refusal.lock().unwrap() = Some(refusal);
        assert!(matches!(
            fixture
                .kernel
                .execute(
                    fixture
                        .kernel
                        .prepare_resume(&fixture.session_id)
                        .await
                        .unwrap(),
                    invocation.clone(),
                )
                .await,
            Err(TurnError::Capacity)
        ));
        assert_eq!(
            memory.read_watermarks(&fixture.session_id).await.unwrap(),
            before
        );
        assert!(
            memory
                .read_domain_request(&fixture.session_id, &invocation.request_id)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 1);
        // Receipt lookup is deliberately unavailable: a known refusal must not become OutcomeUnknown.
        *store.commit_admission_refusal.lock().unwrap() = None;
        store.domain_lookup_fails.store(false, Ordering::Release);
        fixture
            .kernel
            .execute(
                fixture
                    .kernel
                    .prepare_resume(&fixture.session_id)
                    .await
                    .unwrap(),
                invocation.clone(),
            )
            .await
            .unwrap();
        assert!(
            memory
                .read_domain_request(&fixture.session_id, &invocation.request_id)
                .await
                .unwrap()
                .is_some()
        );
        fixture.stop().await;
    }
}

#[tokio::test]
async fn command_discovery_and_submission_only_load_state_for_the_callback() {
    let store = Arc::new(FactReadRaceStore::new(Arc::new(MemoryStore::new())));
    let fixture = Fixture::start(store.clone(), false).await;
    let historical = store
        .inner
        .read_domain_states(&fixture.session_id, Some(1), None)
        .await
        .unwrap();
    historical.validate_positions().unwrap();
    assert!(historical.durable_control_seq > historical.selected_control_seq);
    let prepared = fixture
        .kernel
        .prepare_resume(&fixture.session_id)
        .await
        .unwrap();
    let session = fixture
        .kernel
        .prepare_resume(&fixture.session_id)
        .await
        .unwrap();
    let invocation = fixture.invocation("advance-catalog-cursor", true).await;
    let states = store.projection_reads.load(Ordering::SeqCst);
    let heads = store.domain_admission_reads.load(Ordering::SeqCst);
    let committed = fixture.kernel.execute(session, invocation).await.unwrap();
    assert_eq!(store.projection_reads.load(Ordering::SeqCst), states + 1);
    assert_eq!(
        store.domain_admission_reads.load(Ordering::SeqCst),
        heads + 1
    );
    assert!(committed.control_seq() > historical.durable_control_seq);
    store.stale_domain_read.store(true, Ordering::Release);
    assert!(
        fixture
            .kernel
            .domain_states(&fixture.session_id)
            .await
            .is_err()
    );
    let body_reads = store.projection_reads.load(Ordering::SeqCst);
    let view = fixture.kernel.list(prepared).await.unwrap();
    assert_eq!(store.projection_reads.load(Ordering::SeqCst), body_reads);
    assert_eq!(
        view.revision(),
        rsi_agent_session_protocol::CommandRevision::Durable {
            control_seq: committed.control_seq(),
        }
    );
    assert_eq!(view.commands().len(), 1);
    assert_eq!(view.commands()[0].name(), "toggle");
    fixture.stop().await;
}

#[derive(Debug)]
struct Toggle {
    handle: DomainHandle<bool>,
    calls: AtomicUsize,
    entered: tokio::sync::Semaphore,
    release: tokio::sync::Semaphore,
    blocked: bool,
    observer:
        std::sync::Mutex<Option<Arc<dyn rsi_agent_composition_protocol::PublicationObserver>>>,
    inputs: std::sync::Mutex<Vec<rsi_agent_composition_protocol::CommandInput>>,
    contexts: std::sync::Mutex<Vec<SessionCommandContext>>,
}

#[async_trait]
impl SessionCommand for Toggle {
    fn retains_pending_input(
        &self,
        snapshot: &rsi_agent_session_protocol::DomainSnapshot,
        input: &rsi_agent_session_protocol::ContinuationInput,
    ) -> bool {
        snapshot.state().value() == true && input == &continuation::input()
    }

    async fn execute(
        &self,
        context: &SessionCommandContext,
        arguments: &CommandArguments,
        _: CancellationToken,
    ) -> ContributionResult<rsi_agent_composition_protocol::SessionCommandOutput> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.contexts.lock().unwrap().push(context.clone());
        self.entered.add_permits(1);
        if self.blocked {
            self.release.acquire().await.unwrap().forget();
        }
        let value = arguments.value();
        let mut output: rsi_agent_composition_protocol::SessionCommandOutput = value
            .get("input")
            .unwrap_or(value)
            .as_bool()
            .map(|value| {
                vec![
                    self.handle
                        .propose(context.domains[0].revision, &value)
                        .unwrap(),
                ]
            })
            .unwrap_or_default()
            .into();
        if let Some(observer) = self.observer.lock().unwrap().take() {
            output
                .publications
                .push(rsi_agent_composition_protocol::Publication::new(observer));
        }
        output.inputs = std::mem::take(&mut *self.inputs.lock().unwrap());
        Ok(output)
    }
}

#[derive(Debug)]
struct CommandComposition {
    pin: std::sync::RwLock<AgentCompositionPin>,
    calls: AtomicUsize,
    reject: AtomicBool,
    gate: std::sync::Mutex<Option<Arc<projection::PinGate>>>,
}
#[async_trait]
impl AgentComposition for CommandComposition {
    async fn default_preset_id(&self) -> rsi_agent_composition_protocol::Result<AgentPresetId> {
        Ok(self.pin.read().unwrap().preset_id().clone())
    }
    async fn pin(
        &self,
        _: &AgentPresetId,
        _seed: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> rsi_agent_composition_protocol::Result<AgentCompositionPin> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let gate = self.gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.entered.add_permits(1);
            gate.release.acquire().await.unwrap().forget();
            return Err(
                rsi_agent_composition_protocol::AgentCompositionError::InvalidInput(
                    "injected cold failure".into(),
                ),
            );
        }
        if self.reject.load(Ordering::SeqCst) {
            return Err(
                rsi_agent_composition_protocol::AgentCompositionError::InvalidInput(
                    "injected unavailable generation".into(),
                ),
            );
        }
        Ok(self.pin.read().unwrap().clone())
    }
}

struct Fixture {
    runtime: Runtime,
    kernel: AgentKernel,
    workers: rsi_agent_kernel::KernelWorkers,
    callback: Arc<Toggle>,
    projection: Arc<projection::ToggleView>,
    session_id: SessionId,
    store: Arc<dyn SessionStore>,
    composition: Arc<CommandComposition>,
    _lease: rsi_meta::RegistrationLease,
}

impl Fixture {
    async fn start(store: Arc<dyn SessionStore>, blocked: bool) -> Self {
        Self::start_with_domain(
            store,
            blocked,
            DomainIdentity::new("fixture.toggle", 1).unwrap(),
            Arc::new(SourceOnlyTools),
        )
        .await
    }
    #[allow(clippy::too_many_lines)] // One fixture registers commands and issues real continuation authority.
    async fn start_with_domain(
        store: Arc<dyn SessionStore>,
        blocked: bool,
        identity: DomainIdentity,
        tools: Arc<dyn ToolRuntime>,
    ) -> Self {
        let runtime = Runtime::default();
        let (_owner, context) = rsi_agent_testkit::activate_contribution_owner(&runtime.root())
            .await
            .unwrap();
        let (position, lease) = context
            .registration_context()
            .unwrap()
            .register("command fixture", |_| Ok(()), Ok)
            .unwrap();
        let definition = DomainDefinition::new(
            identity,
            &false,
            rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| Ok(())),
        )
        .unwrap();
        let domains = DomainCatalog::new([definition.registration()]).unwrap();
        let callback = Arc::new(Toggle {
            handle: domains.bind(&definition).unwrap(),
            calls: AtomicUsize::new(0),
            entered: tokio::sync::Semaphore::new(0),
            release: tokio::sync::Semaphore::new(0),
            blocked,
            observer: std::sync::Mutex::new(None),
            inputs: std::sync::Mutex::new(vec![]),
            contexts: std::sync::Mutex::new(vec![]),
        });
        let id = ContributionId::new("fixture.command").unwrap();
        let descriptor = SessionCommandDescriptor::new(
            id.clone(),
            "toggle",
            "Toggle the fixture state",
            true,
            Some(rsi_agent_session_protocol::ComposerCommandInput::Text {
                attachments: false,
                hint: "Arguments".into(),
            }),
        )
        .unwrap();
        let projection = Arc::new(projection::ToggleView::new(
            domains.bind(&definition).unwrap(),
        ));
        let mut registrations = vec![
            (
                ContributionRegistration::new(
                    id,
                    0,
                    ContributionKind::Command(SessionCommandRegistration::new(
                        descriptor,
                        callback.clone(),
                    )),
                ),
                position.clone(),
            ),
            (
                ContributionRegistration::new(
                    ContributionId::new("fixture.projection").unwrap(),
                    0,
                    ContributionKind::Projection(projection.clone()),
                ),
                position.clone(),
            ),
        ];
        let agent_id = ContributionId::new("fixture.member").unwrap();
        registrations.push((
            ContributionRegistration::new(
                agent_id.clone(),
                0,
                ContributionKind::Command(
                    SessionCommandRegistration::new(
                        SessionCommandDescriptor::new(
                            agent_id,
                            "member",
                            "Agent update",
                            false,
                            None,
                        )
                        .unwrap(),
                        callback.clone(),
                    )
                    .agent_only(),
                ),
            ),
            position.clone(),
        ));
        for (name, kind) in [
            (
                "reserve",
                rsi_agent_composition_protocol::ContinuationCommand::Reserve,
            ),
            (
                "recoverable-reserve",
                rsi_agent_composition_protocol::ContinuationCommand::RecoverableReserve,
            ),
            (
                "dispatch",
                rsi_agent_composition_protocol::ContinuationCommand::Dispatch,
            ),
            (
                "settle",
                rsi_agent_composition_protocol::ContinuationCommand::Settle,
            ),
        ] {
            let id = ContributionId::new(format!("fixture.{name}")).unwrap();
            let descriptor = SessionCommandDescriptor::new(
                id.clone(),
                name,
                "Internal fixture command",
                false,
                Some(rsi_agent_session_protocol::ComposerCommandInput::Text {
                    attachments: false,
                    hint: "Arguments".into(),
                }),
            )
            .unwrap();
            registrations.push((
                ContributionRegistration::new(
                    id,
                    0,
                    ContributionKind::Command(
                        SessionCommandRegistration::new(descriptor, callback.clone())
                            .continuation_only(kind),
                    ),
                ),
                position.clone(),
            ));
        }
        let commands = ContributionCatalog::freeze(registrations).unwrap();
        let pin = AgentCompositionPin::new(
            AgentPresetId::new("test-agent").unwrap(),
            "c".repeat(64),
            tools,
            Arc::new(rsi_agent_context::DefaultContextBuilder::default()),
            domains,
            commands,
            Arc::new(()),
        )
        .unwrap();
        let composition = Arc::new(CommandComposition {
            pin: std::sync::RwLock::new(pin.clone()),
            calls: AtomicUsize::new(0),
            reject: AtomicBool::new(false),
            gate: std::sync::Mutex::new(None),
        });
        let kernel = AgentKernel::recover(store.clone(), composition.clone())
            .await
            .unwrap();
        let workers = kernel.start_workers();
        let header = header("command-session");
        let session_id = header.session_id().clone();
        kernel
            .submit(SubmitTurn {
                reasoning_effort: None,
                session: SubmitSession::Fresh(PreparedFreshSession::new(header, pin).unwrap()),
                turn_id: TurnId::new("first").unwrap(),
                text: "fixture".into(),
                model: None,
                sandbox: None,
            })
            .await
            .unwrap();
        finish_initial_turn(&kernel).await;
        Self {
            runtime,
            kernel,
            workers,
            callback,
            projection,
            session_id,
            store,
            composition,
            _lease: lease,
        }
    }
    async fn invocation(&self, request: &str, value: bool) -> SessionCommandInvocation {
        let view = self
            .kernel
            .list(self.kernel.prepare_resume(&self.session_id).await.unwrap())
            .await
            .unwrap();
        assert_eq!(view.commands().len(), 1);
        SessionCommandInvocation {
            command: view.commands()[0].id().clone(),
            request_id: DomainRequestId::new(request).unwrap(),
            expected_revision: view.revision(),
            arguments: CommandArguments::new(value.into()).unwrap(),
        }
    }
    async fn queue_message(&self, id: &str) -> u64 {
        self.kernel
            .submit_message(SubmitMessage {
                session: SubmitSession::Resume(
                    self.kernel.prepare_resume(&self.session_id).await.unwrap(),
                ),
                message: mailbox_message(id),
                delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
            })
            .await
            .unwrap()
            .accepted_control_seq
    }
    async fn stop(self) {
        self.kernel.shutdown(self.workers).await.unwrap();
        assert!(self.runtime.shutdown().await.is_clean());
    }
}

async fn finish_initial_turn(kernel: &AgentKernel) {
    // Complete the original Turn so subsequent commands are genuinely idle controls.
    let executor = kernel.register("fixture".into()).unwrap();
    let claim = kernel
        .claim("fixture", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    kernel
        .finish_turn(&claim, &TurnOutcome::Completed)
        .await
        .unwrap();
    drop(executor);
}

#[path = "commands/projection.rs"]
mod projection;

#[tokio::test]
async fn an_unrelated_inbox_append_during_an_agent_command_becomes_its_predecessor() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), true).await;
    let kernel = &fixture.kernel;
    fixture.queue_message("start").await;
    let worker = kernel.register("root".into()).unwrap();
    let root = kernel
        .claim("root", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let caller = Arc::new(control_tool_caller(kernel, &root).await);
    let (receipt, control_seq) = tokio::join!(
        kernel.agent_command(
            caller,
            ContributionId::new("fixture.member").unwrap(),
            true.into(),
        ),
        async {
            fixture.callback.entered.acquire().await.unwrap().forget();
            let seq = fixture.queue_message("next").await;
            fixture.callback.release.add_permits(1);
            seq
        }
    );
    let receipt = receipt.unwrap();
    let rsi_agent_session_protocol::DomainMutationSource::Command { invocation } =
        receipt.commit().source()
    else {
        panic!("missing Agent operation")
    };
    assert_eq!(
        invocation.expected_revision,
        rsi_agent_session_protocol::CommandRevision::Durable { control_seq }
    );
    assert_eq!(receipt.control_seq(), control_seq + 1);
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 1);
    assert!(
        fixture.callback.contexts.lock().unwrap()[0]
            .history
            .is_none()
    );
    super::tool_origin::finish_control_tool(kernel, &root).await;
    kernel
        .finish_turn(&root, &TurnOutcome::Completed)
        .await
        .unwrap();
    drop(worker);
    fixture.stop().await;
}

#[tokio::test]
async fn only_started_agent_tools_can_update_their_root_and_recover_the_exact_receipt() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let kernel = &fixture.kernel;
    let command = ContributionId::new("fixture.member").unwrap();
    let mut forged = fixture.invocation("spoof", true).await;
    forged.command = command.clone();
    forged.arguments =
        CommandArguments::new(serde_json::json!({"actor": fixture.session_id, "input":true}))
            .unwrap();
    let session = kernel.prepare_resume(&fixture.session_id).await.unwrap();
    assert!(matches!(
        kernel.execute(session, forged).await,
        Err(TurnError::Invalid(_))
    ));
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 0);
    fixture.queue_message("member-root").await;
    let root_worker = kernel.register("root".into()).unwrap();
    let root = kernel
        .claim("root", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let caller = Arc::new(control_tool_caller(kernel, &root).await);
    let child_id = SessionId::new("child-member").unwrap();
    kernel
        .spawn_agent(SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: caller.as_ref().clone(),
            child_session_id: child_id.clone(),
            task_name: "member".into(),
            message_id: MessageId::new("child-work").unwrap(),
            message: "work".into(),
            fork_turns: ForkTurnSelection::None,
        })
        .await
        .unwrap();
    let child_worker = kernel.register("child".into()).unwrap();
    let child = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        kernel.claim("child", CancellationToken::new()),
    )
    .await
    .unwrap_or_else(|_| panic!("child activation stalled: {:?}", kernel.ready_health()))
    .unwrap()
    .unwrap();
    let member = Arc::new(control_tool_caller(kernel, &child).await);
    assert!(
        kernel
            .agent_command(
                member.clone(),
                ContributionId::new("fixture.command").unwrap(),
                true.into()
            )
            .await
            .is_err()
    );
    fixture
        .callback
        .inputs
        .lock()
        .unwrap()
        .push(inputs::text_input(
            rsi_agent_session_protocol::MessageDelivery::NextTurn,
            "must not queue",
        ));
    assert!(
        matches!(kernel.agent_command(member.clone(),command.clone(),true.into()).await, Err(TurnError::Invalid(message)) if message.contains("only replace state"))
    );
    let receipt = kernel
        .agent_command(member.clone(), command.clone(), true.into())
        .await
        .unwrap();
    assert_eq!(receipt.session_id(), &fixture.session_id);
    let rsi_agent_session_protocol::DomainMutationSource::Command { invocation } =
        receipt.commit().source()
    else {
        panic!("missing Agent operation")
    };
    assert_eq!(invocation.arguments.value()["actor"], child_id.as_str());
    // The fixture issues the same local effect ID to both agents.
    let other = kernel
        .agent_command(caller, command.clone(), false.into())
        .await
        .unwrap();
    assert_ne!(receipt.commit().request_id(), other.commit().request_id());
    assert_eq!(
        kernel
            .agent_command(member.clone(), command.clone(), true.into())
            .await
            .unwrap(),
        receipt
    );
    assert!(matches!(
        kernel
            .agent_command(member.clone(), command.clone(), false.into())
            .await,
        Err(TurnError::DomainRequestConflict { .. })
    ));
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 3);
    super::tool_origin::finish_control_tool(kernel, &child).await;
    assert!(
        kernel
            .agent_command(member, command, true.into())
            .await
            .is_err()
    );
    kernel
        .finish_turn(&child, &TurnOutcome::Completed)
        .await
        .unwrap();
    super::tool_origin::finish_control_tool(kernel, &root).await;
    kernel
        .finish_turn(&root, &TurnOutcome::Completed)
        .await
        .unwrap();
    drop((root_worker, child_worker));
    fixture.stop().await;
}

#[tokio::test]
async fn commands_commit_idle_state_once_and_query_after_cold_recovery_without_callbacks() {
    for sqlite in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let store: Arc<dyn SessionStore> = if sqlite {
            Arc::new(rsi_agent_store_sqlite::SqliteStore::open(directory.path()).unwrap())
        } else {
            Arc::new(MemoryStore::new())
        };
        let fixture = Fixture::start(store, false).await;
        let before = fixture
            .store
            .read_facts(&fixture.session_id, 0, 16, FACT_PAGE_BYTES)
            .await
            .unwrap();
        let input = fixture.invocation("toggle-on", true).await;
        let receipt = fixture
            .kernel
            .execute(
                fixture
                    .kernel
                    .prepare_resume(&fixture.session_id)
                    .await
                    .unwrap(),
                input.clone(),
            )
            .await
            .unwrap();
        let retry = fixture
            .kernel
            .execute(
                fixture
                    .kernel
                    .prepare_resume(&fixture.session_id)
                    .await
                    .unwrap(),
                input.clone(),
            )
            .await
            .unwrap();
        assert_eq!(receipt, retry);
        assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            fixture
                .store
                .read_facts(&fixture.session_id, 0, 16, FACT_PAGE_BYTES)
                .await
                .unwrap()
                .facts,
            before.facts
        );
        assert_eq!(
            fixture
                .kernel
                .domain_states(&fixture.session_id)
                .await
                .unwrap()[0]
                .snapshot
                .state()
                .value(),
            &serde_json::json!(true)
        );
        let mut different = input.clone();
        different.arguments = CommandArguments::new(false.into()).unwrap();
        assert!(matches!(
            fixture
                .kernel
                .execute(
                    fixture
                        .kernel
                        .prepare_resume(&fixture.session_id)
                        .await
                        .unwrap(),
                    different
                )
                .await,
            Err(TurnError::DomainRequestConflict { .. })
        ));
        assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 1);
        fixture.kernel.shutdown(fixture.workers).await.unwrap();
        let cold = AgentKernel::recover(fixture.store.clone(), fixture.composition.clone())
            .await
            .unwrap();
        let workers = cold.start_workers();
        assert_eq!(
            cold.query(&fixture.session_id, &input.request_id)
                .await
                .unwrap(),
            Some(receipt)
        );
        assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 1);
        cold.shutdown(workers).await.unwrap();
        assert!(fixture.runtime.shutdown().await.is_clean());
    }
}

#[tokio::test]
async fn command_registration_waits_for_release_of_the_session_key() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let input = fixture.invocation("queued", true).await;
    let session = fixture
        .kernel
        .prepare_resume(&fixture.session_id)
        .await
        .unwrap();
    let reservation = fixture
        .kernel
        .prepare_retirement(std::slice::from_ref(&fixture.session_id))
        .unwrap();
    {
        let command = fixture.kernel.execute(session, input);
        tokio::pin!(command);
        assert!(futures_util::poll!(&mut command).is_pending());
        assert!(fixture.callback.contexts.lock().unwrap().is_empty());
        drop(reservation);
        command.await.unwrap();
    }
    assert_eq!(fixture.callback.contexts.lock().unwrap().len(), 1);
    fixture.stop().await;
}

#[tokio::test]
async fn identical_waiters_share_a_callback_and_disconnect_does_not_abandon_its_commit() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), true).await;
    let input = fixture.invocation("shared", true).await;
    let first = tokio::spawn({
        let kernel = fixture.kernel.clone();
        let session = kernel.prepare_resume(&fixture.session_id).await.unwrap();
        let input = input.clone();
        async move { kernel.execute(session, input).await }
    });
    fixture.callback.entered.acquire().await.unwrap().forget();
    assert!(matches!(
        fixture
            .kernel
            .prepare_retirement(std::slice::from_ref(&fixture.session_id)),
        Err(TurnError::Capacity)
    ));
    let mut conflict = input.clone();
    conflict.arguments = CommandArguments::new(serde_json::json!(false)).unwrap();
    let session = fixture
        .kernel
        .prepare_resume(&fixture.session_id)
        .await
        .unwrap();
    assert!(matches!(
        fixture.kernel.execute(session, conflict).await,
        Err(TurnError::DomainRequestConflict { .. })
    ));
    let second = tokio::spawn({
        let kernel = fixture.kernel.clone();
        let session = kernel.prepare_resume(&fixture.session_id).await.unwrap();
        let input = input.clone();
        async move { kernel.execute(session, input).await }
    });
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    fixture.callback.release.add_permits(1);
    let receipt = second.await.unwrap().unwrap();
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        fixture
            .kernel
            .query(&fixture.session_id, &input.request_id)
            .await
            .unwrap(),
        Some(receipt)
    );
    fixture.stop().await;
}

#[tokio::test]
async fn concurrent_retries_respect_nested_argument_order() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), true).await;
    let mut input = fixture.invocation("ordered", true).await;
    input.arguments = CommandArguments::new(serde_json::json!({"data": [{"a":1,"b":2}]})).unwrap();
    let first = tokio::spawn({
        let kernel = fixture.kernel.clone();
        let session = kernel.prepare_resume(&fixture.session_id).await.unwrap();
        let input = input.clone();
        async move { kernel.execute(session, input).await }
    });
    fixture.callback.entered.acquire().await.unwrap().forget();
    input.arguments = CommandArguments::new(serde_json::json!({"data": [{"b":2,"a":1}]})).unwrap();
    let session = fixture
        .kernel
        .prepare_resume(&fixture.session_id)
        .await
        .unwrap();
    assert!(matches!(
        fixture.kernel.execute(session, input).await,
        Err(TurnError::DomainRequestConflict { .. })
    ));
    fixture.callback.release.add_permits(1);
    let _ = first.await.unwrap();
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 1);
    fixture.stop().await;
}

#[tokio::test(start_paused = true)]
async fn command_deadline_releases_admission_and_publishes_no_replacements() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), true).await;
    let input = fixture.invocation("deadline", true).await;
    let task = tokio::spawn({
        let kernel = fixture.kernel.clone();
        let session = kernel.prepare_resume(&fixture.session_id).await.unwrap();
        let input = input.clone();
        async move { kernel.execute(session, input).await }
    });
    fixture.callback.entered.acquire().await.unwrap().forget();
    tokio::time::advance(std::time::Duration::from_secs(31)).await;
    assert!(
        matches!(task.await.unwrap(), Err(TurnError::Invalid(message)) if message.contains("deadline"))
    );
    assert!(
        fixture
            .kernel
            .query(&fixture.session_id, &input.request_id)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fixture
            .kernel
            .domain_states(&fixture.session_id)
            .await
            .unwrap()[0]
            .snapshot
            .state()
            .value(),
        &serde_json::json!(false)
    );
    fixture.stop().await;
}

#[tokio::test]
async fn concurrent_callbacks_hold_no_submission_lock_and_loser_does_not_retry() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), true).await;
    let mut tasks = Vec::new();
    for id in ["first", "second"] {
        let input = fixture.invocation(id, true).await;
        let kernel = fixture.kernel.clone();
        let session = kernel.prepare_resume(&fixture.session_id).await.unwrap();
        tasks.push(tokio::spawn(
            async move { kernel.execute(session, input).await },
        ));
        fixture.callback.entered.acquire().await.unwrap().forget();
    }
    fixture.callback.release.add_permits(1);
    tasks.remove(0).await.unwrap().unwrap();
    fixture.callback.release.add_permits(1);
    assert!(matches!(
        tasks.remove(0).await.unwrap(),
        Err(TurnError::CommandRevisionConflict { .. })
    ));
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 2);
    assert!(
        fixture
            .kernel
            .query(
                &fixture.session_id,
                &DomainRequestId::new("second").unwrap()
            )
            .await
            .unwrap()
            .is_none()
    );
    fixture.stop().await;
}

#[tokio::test(start_paused = true)]
async fn command_capacity_precedes_callback_and_shutdown_cancels_precommit_work() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), true).await;
    let lease = continuation::arm(&fixture).await;
    let mut tasks = Vec::new();
    for index in 0..64 {
        let input = fixture.invocation(&format!("request-{index}"), true).await;
        let kernel = fixture.kernel.clone();
        let session = kernel.prepare_resume(&fixture.session_id).await.unwrap();
        tasks.push(tokio::spawn(
            async move { kernel.execute(session, input).await },
        ));
        fixture.callback.entered.acquire().await.unwrap().forget();
    }
    let input = fixture.invocation("overflow", true).await;
    assert!(matches!(
        fixture
            .kernel
            .execute(
                fixture
                    .kernel
                    .prepare_resume(&fixture.session_id)
                    .await
                    .unwrap(),
                input
            )
            .await,
        Err(TurnError::Capacity)
    ));
    let mut settlement = fixture.invocation("continuation-overflow", false).await;
    settlement.command = ContributionId::new("fixture.settle").unwrap();
    assert_eq!(
        rsi_agent_turn_protocol::SessionContinuations::execute(
            &fixture.kernel,
            &lease,
            fixture
                .kernel
                .prepare_resume(&fixture.session_id)
                .await
                .unwrap(),
            settlement,
            rsi_agent_turn_protocol::ContinuationAction::Settle,
        )
        .await
        .unwrap_err(),
        TurnError::Capacity
    );
    assert!(
        lease.is_armed(),
        "precommit capacity rejection must retain continuation authority"
    );
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 64);
    fixture.kernel.shutdown(fixture.workers).await.unwrap();
    for task in tasks {
        assert!(matches!(task.await.unwrap(), Err(TurnError::ShuttingDown)));
    }
    assert_eq!(
        fixture
            .store
            .read_domain_states(&fixture.session_id, None, None)
            .await
            .unwrap()
            .states[0]
            .snapshot
            .state()
            .value(),
        &serde_json::json!(false)
    );
    assert!(fixture.runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn command_admission_rejects_another_kernels_resume_authority() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let other = AgentKernel::recover(Arc::new(MemoryStore::new()), fixture.composition.clone())
        .await
        .unwrap();
    let workers = other.start_workers();
    let input = fixture.invocation("foreign", true).await;
    assert!(
        matches!(other.execute(fixture.kernel.prepare_resume(&fixture.session_id).await.unwrap(), input).await, Err(TurnError::Invalid(message)) if message.contains("different Turn service"))
    );
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 0);
    other.shutdown(workers).await.unwrap();
    fixture.stop().await;
}

#[tokio::test]
async fn lost_commit_acknowledgements_reconcile_or_remain_queryable_without_callback_replay() {
    for unavailable in [false, true] {
        let store = Arc::new(FactReadRaceStore::new(Arc::new(MemoryStore::new())));
        let fixture = Fixture::start(store.clone(), false).await;
        let input = fixture.invocation("lost-ack", true).await;
        let mut observed =
            observe_current(&fixture.kernel, store.as_ref(), &fixture.session_id).await;
        store.fail_domain_after_apply.store(true, Ordering::Release);
        store
            .fail_domain_lookup_after_apply
            .store(unavailable, Ordering::Release);
        let before = fixture.kernel.activity_revision().unwrap().number;
        let result = fixture
            .kernel
            .execute(
                fixture
                    .kernel
                    .prepare_resume(&fixture.session_id)
                    .await
                    .unwrap(),
                input.clone(),
            )
            .await;
        if unavailable {
            assert!(matches!(
                result,
                Err(TurnError::DomainOutcomeUnknown { .. })
            ));
            assert!(
                fixture.callback.contexts.lock().unwrap()[0]
                    .outcome
                    .as_ref()
                    .unwrap()
                    .evidence()
                    .is_none(),
                "unknown Store outcome must not become rollback authority when its owner drops"
            );
            store.domain_lookup_fails.store(false, Ordering::Release);
        } else {
            let accepted = result.unwrap();
            assert_eq!(
                fixture.kernel.activity_revision().unwrap().number,
                before + 1
            );
            assert!(matches!(
                tokio::time::timeout(std::time::Duration::from_secs(1), observed.next()).await,
                Ok(Some(Ok(SessionObservation::Control { record, .. })))
                    if record.seq() == accepted.control_seq()
            ));
        }
        let receipt = fixture
            .kernel
            .query(&fixture.session_id, &input.request_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            fixture
                .kernel
                .execute(
                    fixture
                        .kernel
                        .prepare_resume(&fixture.session_id)
                        .await
                        .unwrap(),
                    input
                )
                .await
                .unwrap(),
            receipt
        );
        assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 1);
        fixture.stop().await;
    }
}

#[tokio::test]
async fn draft_commands_bind_the_actual_first_baseline_and_reject_cross_draft_or_stale_results() {
    use rsi_agent_composition_protocol::{DraftCommandError, DraftCommandPreparation};
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let mut draft =
        AgentSessionDraft::new(header("unpublished-command"), fixture.composition.clone())
            .await
            .unwrap();
    let input = SessionCommandInvocation {
        command: draft.command_descriptors()[0].id().clone(),
        request_id: DomainRequestId::new("draft-toggle").unwrap(),
        expected_revision: draft.revision(),
        arguments: CommandArguments::new(true.into()).unwrap(),
    };
    let before = draft.freeze();
    let DraftCommandPreparation::Run(prepared) = draft.prepare_command(input.clone()).unwrap()
    else {
        panic!("new invocation")
    };
    let mutation = prepared.execute(CancellationToken::new()).await.unwrap();
    let receipt = draft.apply_command(mutation).finish().await.unwrap();
    assert_eq!(
        receipt.state_sha256(),
        draft.freeze().initial_commit().unwrap().request_sha256()
    );
    assert_ne!(
        receipt.state_sha256(),
        before.initial_commit().unwrap().request_sha256()
    );
    let DraftCommandPreparation::Completed(retry) = draft.prepare_command(input).unwrap() else {
        panic!("exact retry")
    };
    assert_eq!(retry, receipt);
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 1);
    let frozen = draft.freeze();
    assert!(matches!(
        fixture.store.header(frozen.header().session_id()).await,
        Err(StoreError::NotFound(_))
    ));
    fixture
        .kernel
        .submit(SubmitTurn {
            reasoning_effort: None,
            session: SubmitSession::Fresh(frozen),
            turn_id: TurnId::new("first-draft-turn").unwrap(),
            text: "use actual initial state".into(),
            model: None,
            sandbox: None,
        })
        .await
        .unwrap();
    assert_eq!(
        fixture
            .kernel
            .domain_states(&SessionId::new("unpublished-command").unwrap())
            .await
            .unwrap()[0]
            .snapshot
            .state()
            .value(),
        &serde_json::json!(true)
    );
    let next = SessionCommandInvocation {
        command: receipt.command().clone(),
        request_id: DomainRequestId::new("next").unwrap(),
        expected_revision: draft.revision(),
        arguments: CommandArguments::new(false.into()).unwrap(),
    };
    let mut other = AgentSessionDraft::new(header("other-draft"), fixture.composition.clone())
        .await
        .unwrap();
    let DraftCommandPreparation::Run(prepared) = draft.prepare_command(next.clone()).unwrap()
    else {
        panic!("new invocation")
    };
    assert!(matches!(
        other
            .apply_command(prepared.execute(CancellationToken::new()).await.unwrap())
            .finish()
            .await,
        Err(DraftCommandError::WrongDraft)
    ));
    let DraftCommandPreparation::Run(prepared) = draft.prepare_command(next).unwrap() else {
        panic!("new invocation")
    };
    let mutation = prepared.execute(CancellationToken::new()).await.unwrap();
    draft
        .select_preset(AgentPresetId::new("test-agent").unwrap())
        .await
        .unwrap();
    assert!(matches!(
        draft.apply_command(mutation).finish().await,
        Err(DraftCommandError::Revision { .. })
    ));
    assert_eq!(draft.baseline().digest(), before.baseline().digest());
    assert_eq!(draft.command_receipt(receipt.request_id()), Some(receipt));
    fixture.stop().await;
}

#[path = "commands/continuation.rs"]
mod continuation;

#[path = "commands/publication.rs"]
mod publication;

#[path = "commands/inputs.rs"]
mod inputs;

#[tokio::test]
async fn cold_current_generation_adoption_requires_a_new_review_before_callback() {
    let store = Arc::new(MemoryStore::new());
    let fixture = Fixture::start(store.clone(), false).await;
    let invocation = fixture.invocation("cold-review", true).await;
    let old = fixture.composition.pin.read().unwrap().clone();
    let current = AgentCompositionPin::new(
        old.preset_id().clone(),
        "d".repeat(64),
        old.tools(),
        old.context_builder(),
        old.domains().clone(),
        old.contributions().clone(),
        Arc::new(()),
    )
    .unwrap();
    *fixture.composition.pin.write().unwrap() = current.clone();
    let result = fixture
        .kernel
        .execute(
            fixture
                .kernel
                .prepare_resume(&fixture.session_id)
                .await
                .unwrap(),
            invocation.clone(),
        )
        .await;
    assert!(
        matches!(result, Err(TurnError::CommandRevisionConflict { .. })),
        "adoption changes the reviewed revision: {result:?}"
    );
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 0);
    let page = store
        .read_domain_states(&fixture.session_id, None, None)
        .await
        .unwrap();
    assert_eq!(&page.generation.unwrap().selection, current.selection());
    let reviewed = fixture.invocation("cold-review", true).await;
    fixture
        .kernel
        .execute(
            fixture
                .kernel
                .prepare_resume(&fixture.session_id)
                .await
                .unwrap(),
            reviewed.clone(),
        )
        .await
        .unwrap();
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 1);
    fixture
        .kernel
        .execute(
            fixture
                .kernel
                .prepare_resume(&fixture.session_id)
                .await
                .unwrap(),
            reviewed,
        )
        .await
        .unwrap();
    assert_eq!(
        fixture.callback.calls.load(Ordering::SeqCst),
        1,
        "durable receipt prevents callback replay"
    );
    fixture.stop().await;
}
