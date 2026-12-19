use super::*;
use rsi_agent_session_protocol::{
    ContinuationInput, DomainMutationSource, DomainRevision, MessageDelivery, MessageDiscardReason,
};
use rsi_agent_store_protocol::MailboxRead;
use rsi_agent_turn_protocol::{
    ContinuationAction, ContinuationBinding, ContinuationLease, SessionContinuations,
};

pub(super) fn input() -> ContinuationInput {
    ContinuationInput {
        owner: DomainRequestId::new("goal-one").unwrap(),
        round: 1,
        message_id: MessageId::new("automatic-one").unwrap(),
        text: "Continue the explicitly bounded task".into(),
    }
}

#[tokio::test]
async fn automatic_goal_and_schedule_workflows_require_the_exact_owner_codec() {
    use crate::tool_origin::program::{ProgramTools, workflow::start_workflow_tool};
    use rsi_agent_turn_protocol::PrepareProgram;
    for (name, version) in [
        (
            rsi_agent_goal::GOAL_DOMAIN,
            rsi_agent_goal::GOAL_CODEC_VERSION,
        ),
        (
            rsi_agent_schedule::SCHEDULE_DOMAIN,
            rsi_agent_schedule::SCHEDULE_CODEC_VERSION,
        ),
    ] {
        let domain = DomainIdentity::new(name, version).unwrap();
        let fixture = Fixture::start_with_domain(
            Arc::new(MemoryStore::new()),
            false,
            domain.clone(),
            Arc::new(ProgramTools),
        )
        .await;
        let continuation = arm(&fixture).await;
        reserve(&fixture, &continuation).await;
        let executor = fixture
            .kernel
            .register("automatic-workflow".into())
            .unwrap();
        let claim = fixture
            .kernel
            .claim("automatic-workflow", CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        let input = rsi_agent_turn_protocol::initial_turn_input(&fixture.kernel, &claim)
            .await
            .unwrap();
        assert!(!input.human);
        assert_eq!(input.continuation_domains, std::slice::from_ref(&domain));
        let caller = start_workflow_tool(&fixture.kernel, &claim).await;
        let prepare = |domains| PrepareProgram {
            caller: caller.clone(),
            cancellation: CancellationToken::new(),
            script: "return 42".into(),
            fork_turns: ForkTurnSelection::All,
            guard: None,
            continuation_domains: domains,
        };
        let wrong_version = if version == 1 { 2 } else { version - 1 };
        for refused in [
            vec![],
            vec![DomainIdentity::new(name, wrong_version).unwrap()],
        ] {
            assert!(matches!(
                fixture.kernel.prepare_program(prepare(refused)).await,
                Err(TurnError::Invalid(_))
            ));
        }
        let run = fixture
            .kernel
            .prepare_program(prepare(vec![domain]))
            .await
            .unwrap();
        run.accept(&caller).await.unwrap();
        run.start().await.unwrap();
        run.finish(rsi_agent_session_protocol::ProgramOutcome::Completed, None)
            .await
            .unwrap();
        drop((run, executor, continuation));
        fixture.stop().await;
    }
}

#[tokio::test]
async fn shutdown_fences_an_arm_blocked_in_its_domain_binding_read() {
    let store = Arc::new(FactReadRaceStore::new(Arc::new(MemoryStore::new())));
    let fixture = Fixture::start(store.clone(), false).await;
    let initial = arm(&fixture).await;
    let binding = initial.binding().clone();
    drop(initial);
    let prepared = fixture
        .kernel
        .prepare_resume(&fixture.session_id)
        .await
        .unwrap();
    store.pause_domain_read.store(true, Ordering::Release);
    let arming = tokio::spawn({
        let kernel = fixture.kernel.clone();
        async move { SessionContinuations::arm(&kernel, SubmitSession::Resume(prepared), binding).await }
    });
    store.domain_read_entered.notified().await;
    let shutdown = fixture.kernel.shutdown(fixture.workers);
    tokio::pin!(shutdown);
    let first = futures_util::poll!(shutdown.as_mut());
    store.release_domain_read.notify_one();
    assert_eq!(arming.await.unwrap().unwrap_err(), TurnError::ShuttingDown);
    match first {
        std::task::Poll::Ready(result) => result.unwrap(),
        std::task::Poll::Pending => shutdown.await.unwrap(),
    }
    assert!(fixture.runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn durable_continuation_retains_its_generation_after_resident_eviction() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let lease = arm(&fixture).await;
    assert_ne!(lease.binding().revision.get(), 0);
    let pins = fixture.composition.calls.load(Ordering::SeqCst);
    fixture.composition.reject.store(true, Ordering::SeqCst);
    reserve(&fixture, &lease).await;
    claim(&fixture).await.unwrap();
    finish_initial_turn(&fixture.kernel).await;
    let request = invocation(&fixture, "settle", "settlement-after-eviction", false).await;
    SessionContinuations::execute(
        &fixture.kernel,
        &lease,
        fixture
            .kernel
            .prepare_resume(&fixture.session_id)
            .await
            .unwrap(),
        request,
        ContinuationAction::Settle,
    )
    .await
    .unwrap();
    assert_eq!(fixture.composition.calls.load(Ordering::SeqCst), pins);
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 2);
    drop(lease);
    assert!(
        fixture
            .kernel
            .prepare_resume(&fixture.session_id)
            .await
            .is_err()
    );
    fixture.stop().await;
}

#[tokio::test]
async fn a_new_generation_cannot_use_the_old_generations_continuation_lease() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let lease = arm(&fixture).await;
    let request = invocation(&fixture, "reserve", "replacement-generation", true).await;
    let old = fixture.composition.pin.read().unwrap().clone();
    let replacement = AgentCompositionPin::new(
        old.preset_id().clone(),
        "d".repeat(64),
        old.tools().clone(),
        old.context_builder().clone(),
        old.domains().clone(),
        old.contributions().clone(),
        Arc::new(()),
    )
    .unwrap();
    assert!(!old.same_generation(&replacement));
    assert_ne!(old.selection(), replacement.selection());
    *fixture.composition.pin.write().unwrap() = replacement.clone();
    let page = fixture
        .store
        .read_domain_states(&fixture.session_id, None, None)
        .await
        .unwrap();
    // A source edit alone does not replace an owned generation. Commit a new
    // canonical selection to exercise rejection of the retained old owner.
    fixture
        .store
        .commit_agent(rsi_agent_store_protocol::AtomicAgentCommit {
            sessions: vec![rsi_agent_store_protocol::AtomicSessionAppend {
                session_id: fixture.session_id.clone(),
                expected_fact_seq: page.durable_fact_seq,
                expected_control_seq: page.durable_control_seq,
                header: None,
                facts: vec![],
                controls: vec![
                    rsi_agent_session_protocol::AgentControlRecord::new(
                        page.durable_control_seq + 1,
                        42,
                        AgentControlRecordBody::DomainStateCommitted {
                            commit: rsi_agent_session_protocol::DomainStateCommit::new(
                                None,
                                DomainMutationSource::Recovery {
                                    selection: replacement.selection().clone(),
                                },
                                vec![],
                            )
                            .unwrap(),
                        },
                    )
                    .unwrap(),
                ],
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
    let prepared = fixture
        .kernel
        .prepare_resume(&fixture.session_id)
        .await
        .unwrap();
    assert_eq!(
        SessionContinuations::execute(
            &fixture.kernel,
            &lease,
            prepared,
            request,
            ContinuationAction::Reserve(input())
        )
        .await
        .unwrap_err(),
        TurnError::ContinuationDisarmed
    );
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 0);
    drop(lease);
    fixture.stop().await;
}

#[tokio::test]
async fn settlement_retention_never_arms_and_foreign_issuer_cannot_authorize_commands() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let initial = arm(&fixture).await;
    let binding = initial.binding().clone();
    initial.revoke();
    drop(initial);
    let retained = SessionContinuations::retain_for_settlement(
        &fixture.kernel,
        SubmitSession::Resume(
            fixture
                .kernel
                .prepare_resume(&fixture.session_id)
                .await
                .unwrap(),
        ),
        binding.clone(),
    )
    .await
    .unwrap();
    assert!(!retained.is_armed());
    let request = invocation(&fixture, "reserve", "not-authorized", true).await;
    assert!(
        SessionContinuations::execute(
            &fixture.kernel,
            &retained,
            fixture
                .kernel
                .prepare_resume(&fixture.session_id)
                .await
                .unwrap(),
            request.clone(),
            ContinuationAction::Reserve(input())
        )
        .await
        .is_err()
    );
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 0);
    let foreign = rsi_agent_turn_protocol::ContinuationIssuer::default().issue(
        fixture.store.header(&fixture.session_id).await.unwrap(),
        fixture.composition.pin.read().unwrap().clone(),
        binding,
        None,
    );
    assert!(
        SessionContinuations::execute(
            &fixture.kernel,
            &foreign,
            fixture
                .kernel
                .prepare_resume(&fixture.session_id)
                .await
                .unwrap(),
            request,
            ContinuationAction::Reserve(input())
        )
        .await
        .is_err()
    );
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 0);
    drop((retained, foreign));
    fixture.stop().await;
}

#[tokio::test]
async fn live_lease_bound_releases_capacity_when_the_host_drops_its_last_owner() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let pin = fixture.composition.pin.read().unwrap().clone();
    let mut leases = Vec::new();
    for index in 0..=64 {
        let prepared =
            PreparedFreshSession::new(header(&format!("lease-{index}")), pin.clone()).unwrap();
        let snapshot = prepared.baseline().initial_states().next().unwrap().clone();
        let result = SessionContinuations::arm(
            &fixture.kernel,
            SubmitSession::Fresh(prepared),
            ContinuationBinding {
                domain: snapshot.identity().clone(),
                owner: input().owner,
                revision: DomainRevision::new(0),
                snapshot_sha256: snapshot.sha256().unwrap(),
            },
        )
        .await;
        if index == 64 {
            assert_eq!(result.unwrap_err(), TurnError::Capacity);
        } else {
            leases.push(result.unwrap());
        }
    }
    drop(leases);
    let replacement = arm(&fixture).await;
    assert!(replacement.is_armed());
    drop(replacement);
    fixture.stop().await;
}

pub(super) async fn arm(fixture: &Fixture) -> ContinuationLease {
    arm_at(fixture, &fixture.session_id).await
}
async fn arm_at(fixture: &Fixture, session: &SessionId) -> ContinuationLease {
    let page = fixture
        .store
        .read_domain_states(session, None, None)
        .await
        .unwrap();
    let state = &page.states[0];
    SessionContinuations::arm(
        &fixture.kernel,
        SubmitSession::Resume(fixture.kernel.prepare_resume(session).await.unwrap()),
        ContinuationBinding {
            domain: state.snapshot.identity().clone(),
            owner: input().owner,
            revision: state.head.revision,
            snapshot_sha256: state.snapshot.sha256().unwrap(),
        },
    )
    .await
    .unwrap()
}

async fn invocation(
    fixture: &Fixture,
    name: &str,
    id: &str,
    value: bool,
) -> SessionCommandInvocation {
    let mut invocation = fixture.invocation(id, value).await;
    invocation.command = ContributionId::new(format!("fixture.{name}")).unwrap();
    invocation
}

async fn reserve(fixture: &Fixture, lease: &ContinuationLease) -> SessionCommandInvocation {
    reserve_with(fixture, lease, "fixture.reserve").await
}
async fn reserve_with(
    fixture: &Fixture,
    lease: &ContinuationLease,
    command: &str,
) -> SessionCommandInvocation {
    let view = fixture
        .kernel
        .list(
            fixture
                .kernel
                .prepare_resume(lease.session_id())
                .await
                .unwrap(),
        )
        .await
        .unwrap();
    let invocation = SessionCommandInvocation {
        command: ContributionId::new(command).unwrap(),
        request_id: DomainRequestId::new("reservation-one").unwrap(),
        expected_revision: view.revision(),
        arguments: CommandArguments::new(true.into()).unwrap(),
    };
    SessionContinuations::execute(
        &fixture.kernel,
        lease,
        fixture
            .kernel
            .prepare_resume(lease.session_id())
            .await
            .unwrap(),
        invocation.clone(),
        ContinuationAction::Reserve(input()),
    )
    .await
    .unwrap();
    invocation
}

async fn claim(
    fixture: &Fixture,
) -> rsi_agent_turn_protocol::Result<rsi_agent_turn_protocol::SubmittedTurn> {
    fixture
        .kernel
        .claim_message(ClaimMessage {
            session: fixture
                .kernel
                .prepare_resume(&fixture.session_id)
                .await
                .unwrap(),
            message_id: input().message_id,
            activation_id: ActivationId::new("automatic-activation").unwrap(),
            path: AgentPath::root(),
            turn_id: TurnId::new("automatic-turn").unwrap(),
            step_id: StepId::new("automatic-step").unwrap(),
        })
        .await
}

#[tokio::test]
async fn later_domain_edit_claims_only_a_retained_recoverable_input() {
    for retained in [false, true] {
        let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
        let lease = arm(&fixture).await;
        reserve_with(&fixture, &lease, "fixture.recoverable-reserve").await;
        let invocation = fixture.invocation("edit-before-claim", retained).await;
        SessionCommands::execute(
            &fixture.kernel,
            fixture
                .kernel
                .prepare_resume(&fixture.session_id)
                .await
                .unwrap(),
            invocation,
        )
        .await
        .unwrap();
        drop(lease);
        let recovered = arm(&fixture).await;
        if retained {
            claim(&fixture).await.unwrap();
        } else {
            assert_eq!(
                claim(&fixture).await.unwrap_err(),
                TurnError::ContinuationDisarmed
            );
        }
        drop(recovered);
        fixture.stop().await;
    }
}

#[tokio::test]
async fn cold_pending_reservation_waits_for_an_armed_owner_then_claims_its_original_message() {
    let mut fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let lease = arm(&fixture).await;
    let _reservation = reserve_with(&fixture, &lease, "fixture.recoverable-reserve").await;
    let accepted = fixture
        .kernel
        .message_status(&fixture.session_id, &input().message_id)
        .await
        .unwrap();
    assert_eq!(accepted.state, MessageState::Pending);
    drop(lease);
    fixture.kernel.shutdown(fixture.workers).await.unwrap();
    fixture.kernel = AgentKernel::recover(fixture.store.clone(), fixture.composition.clone())
        .await
        .unwrap();
    fixture.workers = fixture.kernel.start_workers();
    assert_eq!(
        claim(&fixture).await.unwrap_err(),
        TurnError::ContinuationDisarmed
    );
    assert_eq!(
        fixture
            .kernel
            .message_status(&fixture.session_id, &input().message_id)
            .await
            .unwrap()
            .state,
        MessageState::Pending
    );
    let restored = arm(&fixture).await;
    claim(&fixture).await.unwrap();
    let claimed = fixture
        .kernel
        .message_status(&fixture.session_id, &input().message_id)
        .await
        .unwrap();
    assert_eq!(claimed.accepted_control_seq, accepted.accepted_control_seq);
    assert!(matches!(claimed.state, MessageState::Claimed { .. }));
    drop(restored);
    fixture.stop().await;
}

#[tokio::test]
async fn internal_dispatch_authority_is_separate_and_reservation_acceptance_is_atomic() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let lease = arm(&fixture).await;
    let request = invocation(&fixture, "reserve", "reservation-one", true).await;
    assert!(
        SessionCommands::execute(
            &fixture.kernel,
            fixture
                .kernel
                .prepare_resume(&fixture.session_id)
                .await
                .unwrap(),
            request.clone()
        )
        .await
        .is_err()
    );
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 0);
    let receipt = SessionContinuations::execute(
        &fixture.kernel,
        &lease,
        fixture
            .kernel
            .prepare_resume(&fixture.session_id)
            .await
            .unwrap(),
        request.clone(),
        ContinuationAction::Reserve(input()),
    )
    .await
    .unwrap();
    assert!(
        matches!(receipt.commit().source(), DomainMutationSource::Continuation { reservation: Some(reserved), .. } if reserved == &input())
    );
    let accepted = fixture
        .store
        .read_agent_message(&fixture.session_id, &input().message_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(accepted.accepted_control_seq, receipt.control_seq() + 1);
    let retried = SessionContinuations::execute(
        &fixture.kernel,
        &lease,
        fixture
            .kernel
            .prepare_resume(&fixture.session_id)
            .await
            .unwrap(),
        request.clone(),
        ContinuationAction::Reserve(input()),
    )
    .await
    .unwrap();
    assert_eq!(receipt, retried);
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 1);
    assert!(
        SessionCommands::query(&fixture.kernel, &fixture.session_id, &request.request_id)
            .await
            .is_err()
    );
    assert_eq!(
        SessionContinuations::query(&fixture.kernel, &lease, &request.request_id)
            .await
            .unwrap(),
        Some(receipt)
    );
    assert!(lease.is_armed());
    let accepted = fixture
        .kernel
        .message_status(&fixture.session_id, &input().message_id)
        .await
        .unwrap();
    assert_eq!(accepted.state, MessageState::Pending);
    assert_eq!(
        fixture
            .kernel
            .message_status(&fixture.session_id, &input().message_id)
            .await
            .unwrap(),
        accepted
    );
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), 1);
    drop(lease);
    fixture.stop().await;
}

#[tokio::test]
async fn ordinary_input_atomically_supersedes_pending_automatic_input_in_both_stores() {
    for sqlite in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let store: Arc<dyn SessionStore> = if sqlite {
            Arc::new(rsi_agent_store_sqlite::SqliteStore::open(temp.path()).unwrap())
        } else {
            Arc::new(MemoryStore::new())
        };
        let fixture = Fixture::start(store, false).await;
        let lease = arm(&fixture).await;
        let _request = reserve(&fixture, &lease).await;
        let auto = fixture
            .kernel
            .message_status(&fixture.session_id, &input().message_id)
            .await
            .unwrap();
        let human = fixture
            .kernel
            .submit_message(SubmitMessage {
                session: SubmitSession::Resume(
                    fixture
                        .kernel
                        .prepare_resume(&fixture.session_id)
                        .await
                        .unwrap(),
                ),
                delivery: MessageDelivery::NextTurn,
                message: AgentMessage {
                    message_id: MessageId::new("human-priority").unwrap(),
                    source: AgentMessageSource::Human { attribution: None },
                    content: vec![AgentMessageContent::Text {
                        text: "Work on this first".into(),
                    }],
                    options: MessageOptions::default(),
                },
            })
            .await
            .unwrap();
        let old = fixture
            .kernel
            .message_status(&fixture.session_id, &input().message_id)
            .await
            .unwrap();
        assert!(
            matches!(old.state, MessageState::Discarded { reason: MessageDiscardReason::Superseded, control_seq } if control_seq == human.accepted_control_seq - 1)
        );
        assert_eq!(human.accepted_control_seq, auto.accepted_control_seq + 3);
        assert!(claim(&fixture).await.is_err());
        let controls = fixture
            .store
            .read_controls(
                &fixture.session_id,
                auto.accepted_control_seq,
                8,
                rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
            )
            .await
            .unwrap();
        assert_eq!(controls.records.len(), 3);
        assert!(matches!(
            controls.records[0].body(),
            AgentControlRecordBody::InboxResumed
        ));
        assert!(matches!(
            controls.records[1].body(),
            AgentControlRecordBody::MessageDiscarded { .. }
        ));
        assert!(matches!(
            controls.records[2].body(),
            AgentControlRecordBody::MessageAccepted { .. }
        ));
        drop(lease);
        fixture.stop().await;
    }
}

#[tokio::test]
async fn pause_discards_only_pending_and_preserves_an_already_claimed_turn() {
    for claimed in [false, true] {
        let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
        let lease = arm(&fixture).await;
        let _request = reserve(&fixture, &lease).await;
        fixture
            .kernel
            .message_status(&fixture.session_id, &input().message_id)
            .await
            .unwrap();
        if claimed {
            claim(&fixture).await.unwrap();
        }
        lease.revoke();
        let receipt =
            SessionContinuations::discard_if_pending(&fixture.kernel, &lease, &input().message_id)
                .await
                .unwrap();
        if claimed {
            assert!(matches!(receipt.state, MessageState::Claimed { .. }));
            let facts = fixture
                .store
                .read_turn_facts(
                    &fixture.session_id,
                    &TurnId::new("automatic-turn").unwrap(),
                    0,
                    64,
                    rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
                )
                .await
                .unwrap();
            assert!(
                !facts
                    .facts
                    .iter()
                    .any(|fact| matches!(fact.body(), SessionFactBody::CancelRequested { .. }))
            );
            finish_initial_turn(&fixture.kernel).await;
        } else {
            assert!(matches!(
                receipt.state,
                MessageState::Discarded {
                    reason: MessageDiscardReason::ContinuationDisarmed,
                    ..
                }
            ));
        }
        let settlement = invocation(&fixture, "settle", "settlement-one", false).await;
        SessionContinuations::execute(
            &fixture.kernel,
            &lease,
            fixture
                .kernel
                .prepare_resume(&fixture.session_id)
                .await
                .unwrap(),
            settlement,
            ContinuationAction::Settle,
        )
        .await
        .unwrap();
        assert!(!lease.is_armed());
        let allocation = invocation(&fixture, "reserve", "reservation-two", true).await;
        assert!(
            SessionContinuations::execute(
                &fixture.kernel,
                &lease,
                fixture
                    .kernel
                    .prepare_resume(&fixture.session_id)
                    .await
                    .unwrap(),
                allocation,
                ContinuationAction::Reserve(input())
            )
            .await
            .is_err()
        );
        drop(lease);
        fixture.stop().await;
    }
}

#[tokio::test]
async fn lease_revocation_or_domain_change_is_rechecked_at_claim() {
    for revoke in [false, true] {
        let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
        let lease = arm(&fixture).await;
        let _request = reserve(&fixture, &lease).await;
        fixture
            .kernel
            .message_status(&fixture.session_id, &input().message_id)
            .await
            .unwrap();
        if revoke {
            lease.revoke();
        } else {
            SessionCommands::execute(
                &fixture.kernel,
                fixture
                    .kernel
                    .prepare_resume(&fixture.session_id)
                    .await
                    .unwrap(),
                fixture.invocation("manual-change", false).await,
            )
            .await
            .unwrap();
        }
        assert_eq!(
            claim(&fixture).await.unwrap_err(),
            TurnError::ContinuationDisarmed
        );
        assert!(matches!(
            fixture
                .kernel
                .message_status(&fixture.session_id, &input().message_id)
                .await
                .unwrap()
                .state,
            MessageState::Discarded { .. }
        ));
        drop(lease);
        fixture.stop().await;
    }
}

#[tokio::test]
async fn frozen_receipt_rejects_changed_input_and_ordinary_route_rejects_forged_source() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let lease = arm(&fixture).await;
    let request = reserve(&fixture, &lease).await;
    let mut changed = input();
    changed.text.push_str(" changed");
    assert!(
        SessionContinuations::execute(
            &fixture.kernel,
            &lease,
            fixture
                .kernel
                .prepare_resume(&fixture.session_id)
                .await
                .unwrap(),
            request.clone(),
            ContinuationAction::Reserve(changed),
        )
        .await
        .is_err()
    );
    fixture
        .kernel
        .message_status(&fixture.session_id, &input().message_id)
        .await
        .unwrap();
    let message = fixture
        .store
        .read_agent_message(&fixture.session_id, &input().message_id)
        .await
        .unwrap()
        .unwrap()
        .message;
    assert!(
        fixture
            .kernel
            .submit_message(SubmitMessage {
                session: SubmitSession::Resume(
                    fixture
                        .kernel
                        .prepare_resume(&fixture.session_id)
                        .await
                        .unwrap()
                ),
                message,
                delivery: MessageDelivery::NextTurn
            })
            .await
            .is_err()
    );
    drop(lease);
    fixture.stop().await;
}

#[tokio::test]
async fn first_draft_input_publishes_header_baseline_and_acceptance_together() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let pin = fixture.composition.pin.read().unwrap().clone();
    let header = header("goal-draft");
    let fresh = || PreparedFreshSession::new(header.clone(), pin.clone()).unwrap();
    let baseline = fresh().baseline().initial_states().next().unwrap().clone();
    let hash = baseline.sha256().unwrap();
    let lease = SessionContinuations::arm(
        &fixture.kernel,
        SubmitSession::Fresh(fresh()),
        ContinuationBinding {
            domain: baseline.identity().clone(),
            owner: input().owner,
            revision: DomainRevision::new(0),
            snapshot_sha256: hash.clone(),
        },
    )
    .await
    .unwrap();
    assert!(fixture.store.header(header.session_id()).await.is_err());
    let receipt = SessionContinuations::reserve_initial(
        &fixture.kernel,
        &lease,
        fresh(),
        SessionCommandInvocation {
            command: ContributionId::new("fixture.reserve").unwrap(),
            request_id: DomainRequestId::new("initial-reservation").unwrap(),
            expected_revision: rsi_agent_session_protocol::CommandRevision::Draft { revision: 0 },
            arguments: CommandArguments::new(true.into()).unwrap(),
        },
        input(),
    )
    .await
    .unwrap();
    assert_eq!(receipt.accepted_control_seq, 2);
    let controls = fixture
        .store
        .read_controls(
            header.session_id(),
            0,
            8,
            rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(controls.records.len(), 2);
    assert!(
        matches!(controls.records[0].body(), AgentControlRecordBody::DomainStateCommitted { commit } if matches!(commit.source(), DomainMutationSource::Generation { turn_id: None, .. }))
    );
    assert!(
        matches!(controls.records[1].body(), AgentControlRecordBody::MessageAccepted { message, .. } if matches!(message.source, AgentMessageSource::Continuation { .. }))
    );
    let states = fixture
        .store
        .read_domain_states(header.session_id(), None, None)
        .await
        .unwrap();
    assert_eq!(states.states[0].snapshot.state().value(), &true);
    assert_eq!(
        fresh()
            .baseline()
            .initial_states()
            .next()
            .unwrap()
            .state()
            .value(),
        &false
    );
    drop(lease);
    fixture.stop().await;
}

#[tokio::test]
async fn restart_ready_scan_discards_auto_before_any_new_turn_is_claimed() {
    let temp = tempfile::tempdir().unwrap();
    let store = Arc::new(rsi_agent_store_sqlite::SqliteStore::open(temp.path()).unwrap());
    let fixture = Fixture::start(store, false).await;
    let lease = arm(&fixture).await;
    let _request = reserve(&fixture, &lease).await;
    let receipt = fixture
        .kernel
        .message_status(&fixture.session_id, &input().message_id)
        .await
        .unwrap();
    let composition = fixture.composition.clone();
    let session = fixture.session_id.clone();
    drop(lease);
    fixture.stop().await;
    let store = Arc::new(rsi_agent_store_sqlite::SqliteStore::open(temp.path()).unwrap());
    let kernel = AgentKernel::recover(store.clone(), composition)
        .await
        .unwrap();
    let workers = kernel.start_workers();
    let executor = kernel.register("after-restart".into()).unwrap();
    let cancellation = CancellationToken::new();
    let mut observation = kernel
        .observe_session(
            &session,
            ObservationCursor {
                control_seq: receipt.accepted_control_seq,
                fact_seq: receipt.observed_fact_seq,
            },
        )
        .await
        .unwrap();
    let claim = kernel.claim("after-restart", cancellation.clone());
    tokio::pin!(claim);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            tokio::select! {
                result = &mut claim => panic!("restart must not claim automatic input: {result:?}"),
                update = observation.next() => {
                    if let Some(Ok(SessionObservation::Control { record, .. })) = update
                        && matches!(record.body(), AgentControlRecordBody::MessageDiscarded { reason: MessageDiscardReason::ContinuationDisarmed, .. }) { break; }
                }
            }
        }
    }).await.unwrap();
    cancellation.cancel();
    assert!(matches!(claim.await, Ok(None) | Err(TurnError::Cancelled)));
    assert_eq!(
        store
            .read_watermarks(&session)
            .await
            .unwrap()
            .durable_fact_seq,
        receipt.observed_fact_seq,
        "discarded continuation must not admit a new Turn"
    );
    drop(observation);
    drop(executor);
    kernel.shutdown(workers).await.unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Legal same-tree admission, stale cleanup and claim order share one fixture.
async fn busy_ordinary_backlog_skips_mailbox_while_same_tree_disarmed_input_is_cleaned() {
    for backlog in [1, 16, 64] {
        let store = Arc::new(FactReadRaceStore::new(Arc::new(MemoryStore::new())));
        let fixture = Fixture::start(store.clone(), false).await;
        let kernel = &fixture.kernel;
        kernel
            .submit_message(SubmitMessage {
                session: super::super::resume(kernel, fixture.session_id.clone()).await,
                message: mailbox_message("root-active"),
                delivery: MessageDelivery::NextTurn,
            })
            .await
            .unwrap();
        let _root = kernel.register("root".into()).unwrap();
        let root = kernel
            .claim("root", CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        let busy_id = SessionId::new("busy-child").unwrap();
        let caller = control_tool_caller(kernel, &root).await;
        let spawn = |id: SessionId, name: &str| SpawnAgentRequest {
            output_contract: None,
            role: None,
            model: None,
            reasoning_effort: None,
            cancellation: CancellationToken::new(),
            caller: caller.clone(),
            child_session_id: id,
            task_name: name.into(),
            message_id: MessageId::new(format!("start-{name}")).unwrap(),
            message: name.into(),
            fork_turns: ForkTurnSelection::None,
        };
        // Admit the automatic input on an idle child. A busy root may no longer
        // allocate a continuation; the ready-index regression still exercises
        // stale cleanup beside an active sibling's full ordinary backlog.
        let auto_id = SessionId::new("automatic-child").unwrap();
        kernel
            .spawn_agent(spawn(auto_id.clone(), "automatic"))
            .await
            .unwrap();
        let auto_executor = kernel.register("automatic".into()).unwrap();
        let automatic = kernel
            .claim("automatic", CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(automatic.session_id(), &auto_id);
        kernel
            .finish_turn(&automatic, &TurnOutcome::Completed)
            .await
            .unwrap();
        drop(auto_executor);
        kernel
            .spawn_agent(spawn(busy_id.clone(), "busy"))
            .await
            .unwrap();
        let _busy = kernel.register("busy".into()).unwrap();
        let busy = kernel
            .claim("busy", CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(busy.session_id(), &busy_id);
        for index in 0..backlog {
            kernel
                .submit_message(SubmitMessage {
                    session: super::super::resume(kernel, busy_id.clone()).await,
                    message: mailbox_message(&format!("backlog-{index}")),
                    delivery: MessageDelivery::NextTurn,
                })
                .await
                .unwrap();
        }
        let lease = arm_at(&fixture, &auto_id).await;
        let _reservation = reserve(&fixture, &lease).await;
        fixture
            .kernel
            .message_status(lease.session_id(), &input().message_id)
            .await
            .unwrap();
        lease.revoke();
        let idle_id = SessionId::new("idle-child").unwrap();
        kernel
            .spawn_agent(spawn(idle_id.clone(), "idle"))
            .await
            .unwrap();
        let ready = store
            .list_ready_messages(&fixture.session_id, None, 256)
            .await
            .unwrap();
        assert_eq!(ready.messages.len(), backlog + 2);
        assert!(ready.messages.windows(2).all(|pair| {
            let a = &pair[0];
            let b = &pair[1];
            (a.timestamp_ms, &a.session_id, a.control_seq)
                < (b.timestamp_ms, &b.session_id, b.control_seq)
        }));
        store.mailbox.reads.lock().unwrap().clear();
        store.mailbox.selections.lock().unwrap().clear();
        let _idle = kernel.register("idle".into()).unwrap();
        let idle = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            kernel.claim("idle", CancellationToken::new()),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        assert_eq!(idle.session_id(), &idle_id);
        assert!(store.mailbox.reads.lock().unwrap().is_empty());
        assert_eq!(
            store
                .mailbox
                .selections
                .lock()
                .unwrap()
                .get(&busy_id)
                .copied()
                .unwrap_or(0),
            0
        );
        assert!(
            store
                .mailbox
                .selections
                .lock()
                .unwrap()
                .get(&auto_id)
                .copied()
                .unwrap_or(0)
                > 0
        );
        assert!(matches!(
            store
                .read_agent_message(&auto_id, &input().message_id)
                .await
                .unwrap()
                .unwrap()
                .state,
            rsi_agent_store_protocol::StoreAgentMessageState::Discarded {
                reason: MessageDiscardReason::ContinuationDisarmed,
                ..
            }
        ));
        kernel
            .finish_turn(&idle, &TurnOutcome::Completed)
            .await
            .unwrap();
        kernel
            .finish_turn(&busy, &TurnOutcome::Completed)
            .await
            .unwrap();
        kernel
            .finish_turn(&root, &TurnOutcome::Completed)
            .await
            .unwrap();
        drop(lease);
        fixture.stop().await;
    }
}

#[tokio::test]
async fn independent_domains_share_a_session_but_not_a_second_owner_or_generation() {
    static DECODED: AtomicUsize = AtomicUsize::new(0);
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let old = fixture.composition.pin.read().unwrap().clone();
    let domains = DomainCatalog::new([
        DomainDefinition::new(
            DomainIdentity::new("fixture.goal", 1).unwrap(),
            &false,
            rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| {
                DECODED.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }),
        )
        .unwrap()
        .registration(),
        DomainDefinition::new(
            DomainIdentity::new("fixture.schedule", 1).unwrap(),
            &false,
            rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| Ok(())),
        )
        .unwrap()
        .registration(),
    ])
    .unwrap();
    let pin = AgentCompositionPin::new(
        old.preset_id().clone(),
        "d".repeat(64),
        old.tools().clone(),
        old.context_builder().clone(),
        domains,
        ContributionCatalog::freeze(vec![]).unwrap(),
        Arc::new(()),
    )
    .unwrap();
    let make = |index: usize, pin: AgentCompositionPin| {
        let prepared = PreparedFreshSession::new(header("shared-continuations"), pin).unwrap();
        let snapshot = prepared.baseline().initial_states().nth(index).unwrap();
        let binding = ContinuationBinding {
            domain: snapshot.identity().clone(),
            owner: input().owner,
            revision: DomainRevision::new(0),
            snapshot_sha256: snapshot.sha256().unwrap(),
        };
        (SubmitSession::Fresh(prepared), binding)
    };
    let before = DECODED.load(Ordering::Relaxed);
    let (session, mut binding) = make(0, pin.clone());
    binding.domain = DomainIdentity::new("fixture.goal", 2).unwrap();
    assert_eq!(
        SessionContinuations::arm(&fixture.kernel, session, binding)
            .await
            .unwrap_err(),
        TurnError::ContinuationDisarmed,
    );
    let (session, mut binding) = make(0, pin.clone());
    binding.snapshot_sha256 = "0".repeat(64);
    assert_eq!(
        SessionContinuations::arm(&fixture.kernel, session, binding)
            .await
            .unwrap_err(),
        TurnError::ContinuationDisarmed,
    );
    let (session, binding) = make(0, pin.clone());
    let goal = SessionContinuations::arm(&fixture.kernel, session, binding)
        .await
        .unwrap();
    assert_eq!(
        DECODED.load(Ordering::Relaxed),
        before,
        "the draft is already validated"
    );
    let (session, binding) = make(0, pin.clone());
    assert!(
        SessionContinuations::arm(&fixture.kernel, session, binding)
            .await
            .is_err()
    );
    let (session, binding) = make(1, pin.clone());
    let schedule = SessionContinuations::arm(&fixture.kernel, session, binding)
        .await
        .unwrap();
    assert!(goal.is_armed() && schedule.is_armed());
    goal.revoke();
    assert!(schedule.is_armed());
    drop(goal);
    let other = AgentCompositionPin::new(
        pin.preset_id().clone(),
        "e".repeat(64),
        pin.tools().clone(),
        pin.context_builder().clone(),
        pin.domains().clone(),
        pin.contributions().clone(),
        Arc::new(()),
    )
    .unwrap();
    let (session, binding) = make(0, other);
    assert_eq!(
        SessionContinuations::arm(&fixture.kernel, session, binding)
            .await
            .unwrap_err(),
        TurnError::ContinuationDisarmed
    );
    drop(schedule);
    fixture.stop().await;
}

#[tokio::test]
async fn held_command_context_enters_an_automatic_turn_without_waking_or_authorizing_it() {
    use rsi_agent_composition_protocol::CommandInput;
    for sqlite in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let store: Arc<dyn SessionStore> = if sqlite {
            Arc::new(rsi_agent_store_sqlite::SqliteStore::open(directory.path()).unwrap())
        } else {
            Arc::new(MemoryStore::new())
        };
        let fixture = Fixture::start(store, false).await;
        *fixture.callback.inputs.lock().unwrap() = vec![CommandInput {
            delivery: MessageDelivery::NextStep,
            content: vec![AgentMessageContent::Text {
                text: "Held task change".into(),
            }],
            attribution: None,
        }];
        let session = &fixture.session_id;
        let receipt = SessionCommands::execute(
            &fixture.kernel,
            fixture.kernel.prepare_resume(session).await.unwrap(),
            fixture.invocation("held-task-change", true).await,
        )
        .await
        .unwrap();
        let held = &receipt.commit().command_inputs()[0].message.message_id;
        assert!(
            fixture
                .store
                .list_ready_roots(None, 1)
                .await
                .unwrap()
                .roots
                .is_empty()
        );
        let lease = arm(&fixture).await;
        reserve(&fixture, &lease).await;
        let executor = fixture.kernel.register("timer".into()).unwrap();
        let claim = fixture
            .kernel
            .claim("timer", CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        let origin = rsi_agent_turn_protocol::initial_turn_input(&fixture.kernel, &claim)
            .await
            .unwrap();
        assert!(!origin.human);
        assert_eq!(
            origin.continuation_domains,
            [lease.binding().domain.clone()]
        );
        let entry = fixture
            .store
            .read_agent_message(session, held)
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(&entry.state, rsi_agent_store_protocol::StoreAgentMessageState::Claimed { turn_id, .. } if turn_id == claim.turn_id())
        );
        fixture
            .kernel
            .finish_turn(&claim, &TurnOutcome::Completed)
            .await
            .unwrap();
        drop((executor, lease));
        fixture.stop().await;
    }
}

#[tokio::test]
async fn waking_input_supersedes_a_continuation_beyond_the_first_payload_page() {
    use rsi_agent_composition_protocol::CommandInput;
    for sqlite in [false, true] {
        for command_delivery in [
            None,
            Some(MessageDelivery::Steer),
            Some(MessageDelivery::NextTurn),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let inner: Arc<dyn SessionStore> = if sqlite {
                Arc::new(rsi_agent_store_sqlite::SqliteStore::open(directory.path()).unwrap())
            } else {
                Arc::new(MemoryStore::new())
            };
            let store = Arc::new(FactReadRaceStore::new(inner));
            let fixture = Fixture::start(store.clone(), false).await;
            let session = &fixture.session_id;
            let command = async |delivery, name: &str| {
                *fixture.callback.inputs.lock().unwrap() = vec![CommandInput {
                    delivery,
                    content: vec![AgentMessageContent::Text { text: name.into() }],
                    attribution: None,
                }];
                SessionCommands::execute(
                    &fixture.kernel,
                    fixture.kernel.prepare_resume(session).await.unwrap(),
                    fixture.invocation(name, true).await,
                )
                .await
                .unwrap()
            };
            let held = command(MessageDelivery::NextStep, "held").await;
            let lease = arm(&fixture).await;
            reserve(&fixture, &lease).await;
            store.mailbox.prefix_limit.store(1, Ordering::Relaxed);
            store.mailbox.reads.lock().unwrap().clear();
            if let Some(delivery) = command_delivery {
                command(delivery, "wake").await;
            } else {
                fixture
                    .kernel
                    .submit_message(SubmitMessage {
                        session: super::super::resume(&fixture.kernel, session.clone()).await,
                        message: mailbox_message("wake"),
                        delivery: MessageDelivery::NextTurn,
                    })
                    .await
                    .unwrap();
            }
            let automatic = fixture
                .kernel
                .message_status(session, &input().message_id)
                .await
                .unwrap();
            assert!(matches!(
                automatic.state,
                MessageState::Discarded {
                    reason: MessageDiscardReason::Superseded,
                    ..
                }
            ));
            let retained = fixture
                .kernel
                .message_status(
                    session,
                    &held.commit().command_inputs()[0].message.message_id,
                )
                .await
                .unwrap();
            assert_eq!(retained.state, MessageState::Pending);
            assert!(store.mailbox.reads.lock().unwrap().is_empty());
            drop(lease);
            fixture.stop().await;
        }
    }
}

#[tokio::test]
async fn busy_reservation_preserves_authority_and_budget_then_accepts_once_when_idle() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let lease = arm(&fixture).await;
    fixture
        .kernel
        .submit_message(SubmitMessage {
            session: super::super::resume(&fixture.kernel, fixture.session_id.clone()).await,
            message: mailbox_message("human-priority"),
            delivery: MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let before = fixture
        .store
        .read_domain_states(&fixture.session_id, None, None)
        .await
        .unwrap();
    let request = invocation(&fixture, "reserve", "busy-reservation", true).await;
    let revision = lease.revision();
    assert_eq!(
        SessionContinuations::execute(
            &fixture.kernel,
            &lease,
            fixture
                .kernel
                .prepare_resume(&fixture.session_id)
                .await
                .unwrap(),
            request.clone(),
            ContinuationAction::Reserve(input())
        )
        .await
        .unwrap_err(),
        TurnError::SessionBusy
    );
    assert!(lease.is_armed());
    assert_eq!(lease.revision(), revision);
    let after = fixture
        .store
        .read_domain_states(&fixture.session_id, None, None)
        .await
        .unwrap();
    assert_eq!(after.durable_control_seq, before.durable_control_seq);
    assert_eq!(after.states, before.states);
    assert!(
        fixture
            .kernel
            .domain_request(&fixture.session_id, &request.request_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        fixture
            .store
            .read_agent_message(&fixture.session_id, &input().message_id)
            .await
            .unwrap()
            .is_none()
    );
    let executor = fixture.kernel.register("human".into()).unwrap();
    {
        let idle =
            SessionContinuations::wait_idle(&fixture.kernel, &lease, CancellationToken::new());
        tokio::pin!(idle);
        assert!(futures_util::poll!(idle.as_mut()).is_pending());
        let human = fixture
            .kernel
            .claim("human", CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        fixture
            .kernel
            .finish_turn(&human, &TurnOutcome::Completed)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), idle)
            .await
            .unwrap()
            .unwrap();
    }
    let reservation = reserve(&fixture, &lease).await;
    let receipt = SessionContinuations::query(&fixture.kernel, &lease, &reservation.request_id)
        .await
        .unwrap()
        .unwrap();
    let accepted = fixture
        .store
        .read_agent_message(&fixture.session_id, &input().message_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(accepted.accepted_control_seq, receipt.control_seq() + 1);
    drop(executor);
    drop(lease);
    fixture.stop().await;
}

#[derive(Debug)]
struct AutomaticToggle {
    domain: String,
    state: DomainHandle<bool>,
}
#[async_trait]
impl SessionCommand for AutomaticToggle {
    async fn execute(
        &self,
        context: &SessionCommandContext,
        _: &CommandArguments,
        _: CancellationToken,
    ) -> ContributionResult<rsi_agent_composition_protocol::SessionCommandOutput> {
        let view = context
            .domains
            .iter()
            .find(|view| view.snapshot.identity().id() == self.domain)
            .unwrap();
        Ok(vec![self.state.propose(view.revision, &true).unwrap()].into())
    }
}

async fn reserve_domain(
    fixture: &Fixture,
    lease: &ContinuationLease,
    round: u64,
) -> rsi_agent_turn_protocol::Result<rsi_agent_turn_protocol::DomainMutationReceipt> {
    let domain = lease.binding().domain.id();
    let revision = fixture
        .kernel
        .list(
            fixture
                .kernel
                .prepare_resume(lease.session_id())
                .await
                .unwrap(),
        )
        .await
        .unwrap()
        .revision();
    SessionContinuations::execute(
        &fixture.kernel,
        lease,
        fixture
            .kernel
            .prepare_resume(lease.session_id())
            .await
            .unwrap(),
        SessionCommandInvocation {
            command: ContributionId::new(format!("{domain}.reserve")).unwrap(),
            request_id: DomainRequestId::new(format!("{domain}-{round}")).unwrap(),
            expected_revision: revision,
            arguments: CommandArguments::new(true.into()).unwrap(),
        },
        ContinuationAction::Reserve(ContinuationInput {
            owner: lease.binding().owner.clone(),
            round,
            message_id: MessageId::new(format!("{domain}-{round}")).unwrap(),
            text: format!("{domain} {round}"),
        }),
    )
    .await
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "Both domains share one atomic admission history and loser-budget assertions."
)]
async fn queued_automatic_domains_alternate_without_charging_the_loser() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let (_owner, context) = rsi_agent_testkit::activate_contribution_owner(&fixture.runtime.root())
        .await
        .unwrap();
    let (position, _registration) = context
        .registration_context()
        .unwrap()
        .register("two automatic domains", || Ok(()), Ok)
        .unwrap();
    let definitions = ["fixture.goal", "fixture.schedule"].map(|id| {
        DomainDefinition::new(
            DomainIdentity::new(id, 1).unwrap(),
            &false,
            rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| Ok(())),
        )
        .unwrap()
    });
    let domains =
        DomainCatalog::new(definitions.iter().map(DomainDefinition::registration)).unwrap();
    let registrations = definitions
        .iter()
        .zip(["fixture.goal", "fixture.schedule"])
        .map(|(definition, domain)| {
            let id = ContributionId::new(format!("{domain}.reserve")).unwrap();
            let descriptor = SessionCommandDescriptor::new(
                id.clone(),
                domain.replace('.', "-"),
                "Reserve automatic round",
                false,
                None,
            )
            .unwrap();
            (
                ContributionRegistration::new(
                    id,
                    0,
                    ContributionKind::Command(
                        SessionCommandRegistration::new(
                            descriptor,
                            Arc::new(AutomaticToggle {
                                domain: domain.into(),
                                state: domains.bind(definition).unwrap(),
                            }),
                        )
                        .continuation_only(
                            rsi_agent_composition_protocol::ContinuationCommand::Reserve,
                        ),
                    ),
                ),
                position.clone(),
            )
        })
        .collect();
    let old = fixture.composition.pin.read().unwrap().clone();
    let pin = AgentCompositionPin::new(
        old.preset_id().clone(),
        "f".repeat(64),
        old.tools().clone(),
        old.context_builder().clone(),
        domains,
        ContributionCatalog::freeze(registrations).unwrap(),
        Arc::new(()),
    )
    .unwrap();
    *fixture.composition.pin.write().unwrap() = pin.clone();
    let session = header("automatic-fairness");
    let session_id = session.session_id().clone();
    fixture
        .kernel
        .submit_message(SubmitMessage {
            session: SubmitSession::Fresh(PreparedFreshSession::new(session, pin).unwrap()),
            message: mailbox_message("human-first"),
            delivery: MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let executor = fixture.kernel.register("fairness".into()).unwrap();
    let human = fixture
        .kernel
        .claim("fairness", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    let states = fixture
        .store
        .read_domain_states(&session_id, None, None)
        .await
        .unwrap();
    let mut leases = Vec::new();
    for state in &states.states {
        leases.push(
            SessionContinuations::arm(
                &fixture.kernel,
                super::super::resume(&fixture.kernel, session_id.clone()).await,
                ContinuationBinding {
                    domain: state.snapshot.identity().clone(),
                    owner: DomainRequestId::new(state.snapshot.identity().id()).unwrap(),
                    revision: state.head.revision,
                    snapshot_sha256: state.snapshot.sha256().unwrap(),
                },
            )
            .await
            .unwrap(),
        );
    }
    let [goal, schedule] = leases.as_slice() else {
        panic!("two domains");
    };
    assert_eq!(
        reserve_domain(&fixture, goal, 1).await.unwrap_err(),
        TurnError::SessionBusy
    );
    assert_eq!(
        reserve_domain(&fixture, schedule, 1).await.unwrap_err(),
        TurnError::SessionBusy
    );
    fixture
        .kernel
        .finish_turn(&human, &TurnOutcome::Completed)
        .await
        .unwrap();
    reserve_domain(&fixture, goal, 1).await.unwrap();
    let first = fixture
        .kernel
        .claim("fairness", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        reserve_domain(&fixture, goal, 2).await.unwrap_err(),
        TurnError::SessionBusy
    );
    fixture
        .kernel
        .finish_turn(&first, &TurnOutcome::Completed)
        .await
        .unwrap();
    let before = fixture
        .store
        .read_domain_states(&session_id, None, None)
        .await
        .unwrap();
    assert_eq!(
        reserve_domain(&fixture, goal, 2).await.unwrap_err(),
        TurnError::SessionBusy
    );
    assert_eq!(
        fixture
            .store
            .read_domain_states(&session_id, None, None)
            .await
            .unwrap()
            .states,
        before.states
    );
    reserve_domain(&fixture, schedule, 1).await.unwrap();
    let second = fixture
        .kernel
        .claim("fairness", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        reserve_domain(&fixture, schedule, 2).await.unwrap_err(),
        TurnError::SessionBusy
    );
    fixture
        .kernel
        .finish_turn(&second, &TurnOutcome::Completed)
        .await
        .unwrap();
    reserve_domain(&fixture, goal, 2).await.unwrap();
    assert!(goal.is_armed() && schedule.is_armed());
    let third = fixture
        .kernel
        .claim("fairness", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        reserve_domain(&fixture, goal, 3).await.unwrap_err(),
        TurnError::SessionBusy
    );
    fixture
        .kernel
        .finish_turn(&third, &TurnOutcome::Completed)
        .await
        .unwrap();
    let mut leases = leases.into_iter();
    let goal = leases.next().unwrap();
    let schedule = leases.next().unwrap();
    {
        let idle =
            SessionContinuations::wait_idle(&fixture.kernel, &goal, CancellationToken::new());
        tokio::pin!(idle);
        assert!(futures_util::poll!(idle.as_mut()).is_pending());
        drop(schedule);
        tokio::time::timeout(std::time::Duration::from_secs(1), idle)
            .await
            .unwrap()
            .unwrap();
    }
    drop(goal);
    drop(executor);
    fixture.stop().await;
}

#[tokio::test]
async fn settlement_revision_race_retains_lease_and_retries_without_second_allocation() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let lease = arm(&fixture).await;
    let _reservation = reserve(&fixture, &lease).await;
    let mut stale = invocation(&fixture, "settle", "raced-settlement", false).await;
    // A mailbox control commits between listing command state and settlement.
    fixture
        .kernel
        .message_status(&fixture.session_id, &input().message_id)
        .await
        .unwrap();
    SessionContinuations::discard_if_pending(&fixture.kernel, &lease, &input().message_id)
        .await
        .unwrap();
    let calls = fixture.callback.calls.load(Ordering::SeqCst);
    let result = SessionContinuations::execute(
        &fixture.kernel,
        &lease,
        fixture
            .kernel
            .prepare_resume(&fixture.session_id)
            .await
            .unwrap(),
        stale.clone(),
        ContinuationAction::Settle,
    )
    .await;
    assert!(
        matches!(result, Err(TurnError::CommandRevisionConflict { .. })),
        "{result:?}"
    );
    assert!(
        lease.is_armed(),
        "precommit revision contention must not revoke the lease"
    );
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), calls);
    stale.expected_revision = invocation(&fixture, "settle", "raced-settlement", false)
        .await
        .expected_revision;
    SessionContinuations::execute(
        &fixture.kernel,
        &lease,
        fixture
            .kernel
            .prepare_resume(&fixture.session_id)
            .await
            .unwrap(),
        stale,
        ContinuationAction::Settle,
    )
    .await
    .unwrap();
    assert_eq!(fixture.callback.calls.load(Ordering::SeqCst), calls + 1);
    drop(lease);
    fixture.stop().await;
}

#[tokio::test]
async fn revocation_during_committed_reservation_returns_its_receipt_without_rearming() {
    let store = Arc::new(FactReadRaceStore::new(Arc::new(MemoryStore::new())));
    let fixture = Fixture::start(store.clone(), false).await;
    let lease = arm(&fixture).await;
    let request = invocation(&fixture, "reserve", "overlapping-revoke", true).await;
    let prepared = fixture
        .kernel
        .prepare_resume(&fixture.session_id)
        .await
        .unwrap();
    store.pause_next_agent_commit_after_apply();
    let pending = tokio::spawn({
        let kernel = fixture.kernel.clone();
        let lease = lease.clone();
        async move {
            SessionContinuations::execute(
                &kernel,
                &lease,
                prepared,
                request,
                ContinuationAction::Reserve(input()),
            )
            .await
        }
    });
    store.wait_until_agent_commit_is_applied().await;
    lease.revoke();
    store.release_applied_agent_commit();
    let receipt = pending.await.unwrap().unwrap();
    assert!(!lease.is_armed());
    assert_eq!(lease.revision(), receipt.commit().updates()[0].revision());
    assert_eq!(
        fixture
            .kernel
            .domain_request(&fixture.session_id, receipt.commit().request_id().unwrap())
            .await
            .unwrap(),
        Some(receipt)
    );
    drop(lease);
    fixture.stop().await;
}

#[tokio::test]
async fn total_lease_bound_spans_domains_and_releases_one_slot() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let old = fixture.composition.pin.read().unwrap().clone();
    let definitions = ["one", "two", "three"].map(|id| {
        DomainDefinition::new(
            DomainIdentity::new(id, 1).unwrap(),
            &false,
            rsi_agent_composition_protocol::DomainValidation::NoReferences(|_| Ok(())),
        )
        .unwrap()
    });
    let pin = AgentCompositionPin::new(
        old.preset_id().clone(),
        "e".repeat(64),
        old.tools().clone(),
        old.context_builder().clone(),
        DomainCatalog::new(definitions.iter().map(DomainDefinition::registration)).unwrap(),
        ContributionCatalog::default(),
        Arc::new(()),
    )
    .unwrap();
    let mut leases = Vec::new();
    for index in 0..=128 {
        let fresh =
            PreparedFreshSession::new(header(&format!("total-{index}")), pin.clone()).unwrap();
        let snapshot = fresh
            .baseline()
            .initial_states()
            .nth(index % 3)
            .unwrap()
            .clone();
        let arm = || {
            SessionContinuations::arm(
                &fixture.kernel,
                SubmitSession::Fresh(
                    PreparedFreshSession::new(fresh.header().clone(), pin.clone()).unwrap(),
                ),
                ContinuationBinding {
                    domain: snapshot.identity().clone(),
                    owner: input().owner,
                    revision: DomainRevision::new(0),
                    snapshot_sha256: snapshot.sha256().unwrap(),
                },
            )
        };
        if index == 128 {
            assert_eq!(arm().await.unwrap_err(), TurnError::Capacity);
            leases.pop();
            leases.push(arm().await.unwrap());
        } else {
            leases.push(arm().await.unwrap());
        }
    }
    assert_eq!(leases.len(), 128);
    drop(leases);
    fixture.stop().await;
}

#[tokio::test]
async fn fresh_reservation_busy_leaves_baseline_and_authority_uncharged() {
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let pin = fixture.composition.pin.read().unwrap().clone();
    let header = header("fresh-busy");
    let fresh = || PreparedFreshSession::new(header.clone(), pin.clone()).unwrap();
    let snapshot = fresh().baseline().initial_states().next().unwrap().clone();
    let lease = SessionContinuations::arm(
        &fixture.kernel,
        SubmitSession::Fresh(fresh()),
        ContinuationBinding {
            domain: snapshot.identity().clone(),
            owner: input().owner,
            revision: DomainRevision::new(0),
            snapshot_sha256: snapshot.sha256().unwrap(),
        },
    )
    .await
    .unwrap();
    fixture
        .kernel
        .submit_message(SubmitMessage {
            session: SubmitSession::Fresh(fresh()),
            message: mailbox_message("human-wins-draft"),
            delivery: MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let before = fixture
        .store
        .read_domain_states(header.session_id(), None, None)
        .await
        .unwrap();
    let result = SessionContinuations::reserve_initial(
        &fixture.kernel,
        &lease,
        fresh(),
        SessionCommandInvocation {
            command: ContributionId::new("fixture.reserve").unwrap(),
            request_id: DomainRequestId::new("fresh-busy").unwrap(),
            expected_revision: rsi_agent_session_protocol::CommandRevision::Draft { revision: 0 },
            arguments: CommandArguments::new(true.into()).unwrap(),
        },
        input(),
    )
    .await;
    assert_eq!(result.unwrap_err(), TurnError::SessionBusy);
    assert!(lease.is_armed());
    assert_eq!(lease.revision(), DomainRevision::new(0));
    let after = fixture
        .store
        .read_domain_states(header.session_id(), None, None)
        .await
        .unwrap();
    assert_eq!(before.states, after.states);
    assert_eq!(before.durable_control_seq, after.durable_control_seq);
    assert!(
        fixture
            .store
            .read_agent_mailbox(
                header.session_id(),
                MailboxRead::WithMessage(input().message_id)
            )
            .await
            .unwrap()
            .selected
            .is_none()
    );
    drop(lease);
    fixture.stop().await;
}

#[tokio::test]
async fn commit_time_quiescence_rejection_is_retryable_busy_without_charging() {
    for (command, action) in [
        ("reserve", ContinuationAction::Reserve(input())),
        ("dispatch", ContinuationAction::Dispatch),
    ] {
        let store = Arc::new(FactReadRaceStore::new(Arc::new(MemoryStore::new())));
        let fixture = Fixture::start(store.clone(), false).await;
        let lease = arm(&fixture).await;
        let request = invocation(&fixture, command, "commit-busy", true).await;
        let before = store.read_watermarks(&fixture.session_id).await.unwrap();
        let revision = lease.revision();
        store.reject_quiescent_commit.store(true, Ordering::Release);
        let result = SessionContinuations::execute(
            &fixture.kernel,
            &lease,
            fixture
                .kernel
                .prepare_resume(&fixture.session_id)
                .await
                .unwrap(),
            request.clone(),
            action.clone(),
        )
        .await;
        assert_eq!(result.unwrap_err(), TurnError::SessionBusy);
        assert!(
            !store.reject_quiescent_commit.load(Ordering::Acquire),
            "test must reach the Store commit guard"
        );
        assert_eq!(
            store.read_watermarks(&fixture.session_id).await.unwrap(),
            before
        );
        assert!(lease.is_armed());
        assert_eq!(lease.revision(), revision);
        assert!(
            fixture
                .kernel
                .domain_request(&fixture.session_id, &request.request_id)
                .await
                .unwrap()
                .is_none()
        );
        SessionContinuations::execute(
            &fixture.kernel,
            &lease,
            fixture
                .kernel
                .prepare_resume(&fixture.session_id)
                .await
                .unwrap(),
            request,
            action,
        )
        .await
        .unwrap();
        let local = store
            .read_agent_message(&fixture.session_id, &input().message_id)
            .await
            .unwrap();
        assert_eq!(local.is_some(), command == "reserve");
        assert_ne!(lease.revision(), revision);
        drop(lease);
        fixture.stop().await;
    }
}

#[tokio::test]
async fn queue_replace_does_not_resupersede_and_withdraw_wakes_existing_automatic_waiter() {
    use rsi_agent_session_protocol::{
        QueueMutation, QueueMutationOutcome, QueueMutationRequest, QueueOperationId, QueueSlotId,
    };
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let lease = arm(&fixture).await;
    let _reservation = reserve(&fixture, &lease).await;
    fixture
        .kernel
        .submit_message(SubmitMessage {
            session: SubmitSession::Resume(
                fixture
                    .kernel
                    .prepare_resume(&fixture.session_id)
                    .await
                    .unwrap(),
            ),
            message: mailbox_message("human-blocker"),
            delivery: MessageDelivery::NextTurn,
        })
        .await
        .unwrap();
    let automatic_before = fixture
        .store
        .read_agent_message(&fixture.session_id, &input().message_id)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        automatic_before.state,
        rsi_agent_store_protocol::StoreAgentMessageState::Discarded { .. }
    ));
    {
        let idle =
            SessionContinuations::wait_idle(&fixture.kernel, &lease, CancellationToken::new());
        tokio::pin!(idle);
        assert!(futures_util::poll!(idle.as_mut()).is_pending());
        let request = QueueMutationRequest {
            operation_id: QueueOperationId::new("replace-human").unwrap(),
            slot_id: QueueSlotId::new("human-blocker").unwrap(),
            expected_message_id: MessageId::new("human-blocker").unwrap(),
            mutation: QueueMutation::Replace {
                new_message_id: MessageId::new("edited-human").unwrap(),
                content: vec![AgentMessageContent::Text {
                    text: "edited blocking input".into(),
                }],
            },
        };
        fixture
            .kernel
            .mutate_queue(&fixture.session_id, request, None)
            .await
            .unwrap();
        assert!(futures_util::poll!(idle.as_mut()).is_pending());
        assert_eq!(
            fixture
                .store
                .read_agent_message(&fixture.session_id, &input().message_id)
                .await
                .unwrap()
                .unwrap(),
            automatic_before
        );
        let receipt = fixture
            .kernel
            .mutate_queue(
                &fixture.session_id,
                QueueMutationRequest {
                    operation_id: QueueOperationId::new("withdraw-human").unwrap(),
                    slot_id: QueueSlotId::new("human-blocker").unwrap(),
                    expected_message_id: MessageId::new("edited-human").unwrap(),
                    mutation: QueueMutation::Withdraw,
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(receipt.outcome, QueueMutationOutcome::Withdrawn);
        tokio::time::timeout(std::time::Duration::from_secs(2), idle)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            fixture
                .store
                .read_agent_message(&fixture.session_id, &input().message_id)
                .await
                .unwrap()
                .unwrap(),
            automatic_before,
            "withdraw does not resurrect the superseded automatic input"
        );
    }
    drop(lease);
    fixture.stop().await;
}

#[tokio::test]
async fn continuation_retains_arming_execution_through_reservation_and_claim() {
    use crate::execution_authority::tuple;
    let fixture = Fixture::start(Arc::new(MemoryStore::new()), false).await;
    let first = arm(&fixture).await;
    let binding = first.binding().clone();
    drop(first);
    let gate = Arc::new(tuple::Gate::default());
    let execution = tuple::lease(rsi_execution::ExecutionLocation::Local, gate.clone(), 0);
    let session = SubmitSession::Resume(
        fixture
            .kernel
            .prepare_resume(&fixture.session_id)
            .await
            .unwrap(),
    )
    .with_execution(execution.clone())
    .unwrap();
    let lease = SessionContinuations::arm(&fixture.kernel, session, binding.clone())
        .await
        .unwrap();
    assert_eq!(lease.execution(), Some(&execution));
    reserve(&fixture, &lease).await;
    let executor = fixture
        .kernel
        .register("continuation-execution".into())
        .unwrap();
    let claim = fixture
        .kernel
        .claim("continuation-execution", CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claim.execution(), Some(&execution));
    fixture.kernel.release(&claim).unwrap();
    drop(executor);
    drop(lease);
    gate.revoked.store(true, Ordering::SeqCst);
    // The same frozen authority cannot arm a later controller after revocation.
    let session = SubmitSession::Resume(
        fixture
            .kernel
            .prepare_resume(&fixture.session_id)
            .await
            .unwrap(),
    )
    .with_execution(execution)
    .unwrap();
    assert!(matches!(
        SessionContinuations::arm(&fixture.kernel, session, binding).await,
        Err(TurnError::ExecutionUnavailable)
    ));
    fixture.stop().await;
}
