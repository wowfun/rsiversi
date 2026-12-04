use crate::wire::{self, Failure, HandleReply, HandleRequest, Operation, Target, domain};
use rsi_agent_session_protocol::{
    DomainRequestId, MessageId, SessionCommandInvocation, SessionHeader,
};
use rsi_api_protocol::{ApiHandler, ApiRegistrar, ApiRegistration, OperationClass, json_handler};
use rsi_session_protocol::{
    CreateSession, SessionHandle, SessionIngress, SessionService, SubmitDirectImage, SubmitInput,
};
use serde::{Serialize, de::DeserializeOwned};
use std::{future::Future, sync::Arc};

#[derive(Clone, Debug)]
struct Scratch {
    control: Arc<tokio::sync::Semaphore>,
    data: Arc<tokio::sync::Semaphore>,
}
impl Scratch {
    async fn reserve(
        &self,
        operation: Operation,
    ) -> rsi_api_protocol::Result<tokio::sync::OwnedSemaphorePermit> {
        let spec = operation.spec();
        let maximum = match operation {
            Operation::Jobs => 8 * 1024 * 1024,
            Operation::Commands
            | Operation::SelectModel
            | Operation::ExecuteCommand
            | Operation::CommandStatus
            | Operation::GoalControl
            | Operation::SelectPreset => wire::LARGE_REPLY,
            _ => spec.maximum_response_bytes,
        };
        let budget = if spec.class == OperationClass::Control {
            &self.control
        } else {
            &self.data
        };
        budget
            .clone()
            .acquire_many_owned(u32::try_from(maximum).expect("bounded API maximum"))
            .await
            .map_err(|_| rsi_api_protocol::ApiError::ShuttingDown)
    }
}
#[derive(Serialize)]
#[serde(transparent)]
struct Admitted<T> {
    value: T,
    #[serde(skip)]
    _reservation: tokio::sync::OwnedSemaphorePermit,
}
fn admitted<T>(
    value: rsi_session_protocol::Result<T>,
    reservation: tokio::sync::OwnedSemaphorePermit,
) -> rsi_api_protocol::Result<Result<Admitted<T>, Failure>> {
    domain(value).map(|value| {
        value.map(|value| Admitted {
            value,
            _reservation: reservation,
        })
    })
}
pub(super) async fn handle(
    service: &dyn SessionService,
    target: &Target,
) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
    target.validate()?;
    let handle = service.attach(&target.session_id).await?;
    let header = handle.header().await?;
    if header.session_id() != &target.session_id
        || header
            .fingerprint()
            .map_err(|error| rsi_session_protocol::SessionError::Backend(error.to_string()))?
            != target.header_key
    {
        return Err(rsi_session_protocol::SessionError::NotFound(
            "Session Header no longer matches".into(),
        ));
    }
    Ok(handle)
}
fn finite<I, O, F, Fut>(
    service: Arc<dyn SessionIngress>,
    scratch: Scratch,
    operation: Operation,
    call: F,
) -> Arc<dyn ApiHandler>
where
    I: DeserializeOwned + Send + 'static,
    O: Serialize + Send + 'static,
    F: Fn(Arc<dyn SessionHandle>, I) -> Fut + Send + Sync + Clone + 'static,
    Fut: Future<Output = rsi_session_protocol::Result<O>> + Send + 'static,
{
    json_handler(move |context, request: HandleRequest<I>| {
        let service = service.scoped(context.origin);
        let scratch = scratch.clone();
        let call = call.clone();
        async move {
            let reservation = scratch.reserve(operation).await?;
            let value = async {
                let owner = handle(service.as_ref(), &request.target).await?;
                let body = call(owner, request.input).await?;
                Ok(HandleReply {
                    target: request.target,
                    body,
                })
            }
            .await;
            admitted(value, reservation)
        }
    })
}
/// Owns Session endpoint registrations without owning domain state.
#[derive(Debug)]
pub struct SessionApi {
    registrations: Vec<ApiRegistration>,
}
impl SessionApi {
    /// Registers operations against the same service and trusted draft ingress generation.
    pub fn register(
        registrar: &dyn ApiRegistrar,
        service: Arc<dyn SessionIngress>,
    ) -> rsi_api_protocol::Result<Self> {
        let scratch = Scratch {
            control: Arc::new(tokio::sync::Semaphore::new(2 * 1024 * 1024)),
            data: Arc::new(tokio::sync::Semaphore::new(
                rsi_api_protocol::MAXIMUM_API_BYTES,
            )),
        };
        let mut registrations = Vec::new();
        for (operation, handler) in handle_operations(&service, &scratch) {
            registrations.push(registrar.register(operation.spec(), handler)?);
        }
        for operation in [
            Operation::Export,
            Operation::ScheduledTasksObserve,
            Operation::Observe,
            Operation::SurfaceObserve,
            Operation::ModelObserve,
            Operation::Interactions,
            Operation::Projections,
            Operation::DraftObserve,
            Operation::GoalObserve,
            Operation::TerminalOutput,
            Operation::ObserveBackgroundOutput,
        ] {
            registrations.push(registrar.register(
                operation.spec(),
                Arc::new(crate::server_stream::Handler {
                    service: service.clone(),
                    operation,
                }),
            )?);
        }
        registrations.extend(root_operations(registrar, service, scratch)?);
        Ok(Self { registrations })
    }
    /// Retires admission and drains server-owned mutations before dependencies retire.
    pub async fn close(self) {
        futures_util::future::join_all(self.registrations.into_iter().map(ApiRegistration::close))
            .await;
    }
}
fn maintenance_operations(
    registrar: &dyn ApiRegistrar,
    service: &Arc<dyn SessionIngress>,
    scratch: &Scratch,
) -> rsi_api_protocol::Result<Vec<ApiRegistration>> {
    let mut maintenance = Vec::new();
    macro_rules! root {
        ($op:ident, $input:ty, $method:ident) => {{
            let owner = service.clone();
            let budget = scratch.clone();
            maintenance.push(registrar.register(
                Operation::$op.spec(),
                json_handler(move |context, request: $input| {
                    let owner = owner.scoped(context.origin);
                    let budget = budget.clone();
                    async move {
                        let reservation = budget.reserve(Operation::$op).await?;
                        admitted(owner.$method(request).await, reservation)
                    }
                }),
            )?);
        }};
    }
    root!(CasGcPreview, usize, preview_cas_gc);
    root!(CasGc, rsi_agent_store_protocol::CasGcRequest, collect_cas);
    root!(
        PurgePreview,
        rsi_agent_store_protocol::PurgeRequest,
        preview_purge
    );
    root!(Purge, rsi_agent_store_protocol::PurgeRequest, purge);
    let owner = service.clone();
    let budget = scratch.clone();
    maintenance.push(registrar.register(
        Operation::PurgeStatus.spec(),
        json_handler(move |context, operation: String| {
            let owner = owner.scoped(context.origin);
            let budget = budget.clone();
            async move {
                let reservation = budget.reserve(Operation::PurgeStatus).await?;
                admitted(owner.purge_status(&operation).await, reservation)
            }
        }),
    )?);
    let owner = service.clone();
    let budget = scratch.clone();
    maintenance.push(registrar.register(
        Operation::CasGcStatus.spec(),
        json_handler(move |context, operation: String| {
            let owner = owner.scoped(context.origin);
            let budget = budget.clone();
            async move {
                let reservation = budget.reserve(Operation::CasGcStatus).await?;
                admitted(owner.cas_gc_status(&operation).await, reservation)
            }
        }),
    )?);
    Ok(maintenance)
}
#[allow(clippy::too_many_lines)]
fn root_operations(
    registrar: &dyn ApiRegistrar,
    service: Arc<dyn SessionIngress>,
    scratch: Scratch,
) -> rsi_api_protocol::Result<Vec<ApiRegistration>> {
    let mut maintenance = maintenance_operations(registrar, &service, &scratch)?;
    let create_scratch = scratch.clone();
    let ingress = service.clone();
    let create = registrar.register(
        Operation::Create.spec(),
        json_handler(move |context, request: CreateSession| {
            let ingress = ingress.clone();
            let scratch = create_scratch.clone();
            async move {
                let reservation = scratch.reserve(Operation::Create).await?;
                let result = async {
                    let draft = ingress
                        .create_from(request.clone(), context.origin)
                        .await?
                        .draft_snapshot()
                        .await?;
                    Ok(wire::Created {
                        creation: request,
                        draft,
                    })
                }
                .await;
                admitted(result, reservation)
            }
        }),
    )?;
    let attach_scratch = scratch.clone();
    let workspace_service = service.clone();
    let workspace_scratch = scratch.clone();
    let workspace_conversation = registrar.register(
        Operation::WorkspaceConversation.spec(),
        json_handler(
            move |context, request: rsi_session_protocol::OpenWorkspaceConversation| {
                let service = workspace_service.scoped(context.origin);
                let scratch = workspace_scratch.clone();
                async move {
                    let reservation = scratch.reserve(Operation::WorkspaceConversation).await?;
                    let result =
                        async { service.open_workspace(request).await?.header().await }.await;
                    admitted(result, reservation)
                }
            },
        ),
    )?;
    let attach_service = service.clone();
    let attach = registrar.register(
        Operation::Attach.spec(),
        json_handler(move |context, request: wire::Attach| {
            let service = attach_service.scoped(context.origin);
            let scratch = attach_scratch.clone();
            async move {
                let reservation = scratch.reserve(Operation::Attach).await?;
                let result: rsi_session_protocol::Result<Arc<SessionHeader>> =
                    async { service.attach(&request.session_id).await?.header().await }.await;
                admitted(result, reservation)
            }
        }),
    )?;
    let summary_service = service.clone();
    let summary_scratch = scratch.clone();
    let read_summary = registrar.register(
        Operation::ReadSummary.spec(),
        json_handler(move |context, request: wire::Attach| {
            let service = summary_service.scoped(context.origin);
            let scratch = summary_scratch.clone();
            async move {
                let reservation = scratch.reserve(Operation::ReadSummary).await?;
                admitted(service.read_summary(&request.session_id).await, reservation)
            }
        }),
    )?;
    let catalog_owner = service.clone();
    let catalog_scratch = scratch.clone();
    let catalog = registrar.register(
        Operation::ScheduledTasks.spec(),
        json_handler(
            move |context, after: Option<rsi_session_protocol::RecentSessionCursor>| {
                let service = catalog_owner.scoped(context.origin);
                let scratch = catalog_scratch.clone();
                async move {
                    let reservation = scratch.reserve(Operation::ScheduledTasks).await?;
                    admitted(service.scheduled_tasks(after.as_ref()).await, reservation)
                }
            },
        ),
    )?;
    for operation in [Operation::RunScheduledTask, Operation::DeleteScheduledTask] {
        let task_owner = service.clone();
        let task_scratch = scratch.clone();
        maintenance.push(registrar.register(
            operation.spec(),
            json_handler(
                move |context, task: rsi_session_protocol::ScheduledTaskId| {
                    let service = task_owner.scoped(context.origin);
                    let scratch = task_scratch.clone();
                    async move {
                        let reservation = scratch.reserve(operation).await?;
                        let result = if operation == Operation::RunScheduledTask {
                            service.run_scheduled_task(task).await
                        } else {
                            service.delete_scheduled_task(task).await
                        };
                        admitted(result, reservation)
                    }
                },
            ),
        )?);
    }
    let recent = registrar.register(
        Operation::Recent.spec(),
        json_handler(move |context, request: wire::Recent| {
            let service = service.scoped(context.origin);
            let scratch = scratch.clone();
            async move {
                let reservation = scratch.reserve(Operation::Recent).await?;
                if rsi_agent_store_protocol::validate_session_read_limit(request.limit).is_err() {
                    return Ok(Err(Failure::Invalid {
                        message: "recent Session limit must be within 1..=256".into(),
                    }));
                }
                admitted(
                    service
                        .list_recent(
                            request.after.as_ref(),
                            request.limit.min(wire::RECENT_READ_LIMIT),
                        )
                        .await,
                    reservation,
                )
            }
        }),
    )?;
    maintenance.extend([
        create,
        workspace_conversation,
        attach,
        read_summary,
        recent,
        catalog,
    ]);
    Ok(maintenance)
}
#[allow(clippy::too_many_lines)] // Keep the closed operation-to-handler mapping reviewable in one place.
fn handle_operations(
    service: &Arc<dyn SessionIngress>,
    scratch: &Scratch,
) -> Vec<(Operation, Arc<dyn ApiHandler>)> {
    macro_rules! add {
        ($operation:ident, $call:expr) => {
            (
                Operation::$operation,
                finite(
                    service.clone(),
                    scratch.clone(),
                    Operation::$operation,
                    $call,
                ),
            )
        };
    }
    vec![
        add!(
            ReleaseReference,
            |owner, snapshot: rsi_agent_session_protocol::ReferenceSnapshotRef| async move {
                owner.release_reference(snapshot).await
            }
        ),
        add!(WorkflowReadiness, |owner, (): ()| async move {
            owner.workflow_readiness().await
        }),
        add!(
            ListWorkflows,
            |owner, request: rsi_session_protocol::WorkflowList| async move {
                owner.list_workflows(request).await
            }
        ),
        add!(
            ReadWorkflow,
            |owner, request: rsi_session_protocol::WorkflowRead| async move {
                owner.read_workflow(request).await
            }
        ),
        add!(
            CancelWorkflow,
            |owner, run: rsi_agent_session_protocol::ProgramRunId| async move {
                owner.cancel_workflow(&run).await
            }
        ),
        add!(
            CaptureReference,
            |owner, request: wire::Attach| async move {
                owner.capture_reference(request.session_id).await
            }
        ),
        add!(
            PreviewReference,
            |owner, request: wire::ReferencePreview| async move {
                owner
                    .preview_reference(request.reference, request.offset, request.maximum)
                    .await
            }
        ),
        add!(
            ReadReference,
            |owner, request: rsi_agent_session_protocol::ReferenceReadRequest| async move {
                owner.read_recorded_reference(request).await
            }
        ),
        add!(
            Resource,
            |owner, request: rsi_agent_session_protocol::SessionResourceRequest| async move {
                owner.read_resource(request).await
            }
        ),
        add!(IsHostOwner, |owner, (): ()| async move {
            owner.is_host_owner().await
        }),
        add!(
            StopBackgroundJob,
            |owner, job: rsi_session_protocol::BackgroundJobId| async move {
                owner.stop_background_job(job).await
            }
        ),
        add!(
            PeekJob,
            |owner, request: rsi_agent_turn_protocol::JobPreviewRequest| async move {
                request.validate().map_err(|error| {
                    rsi_session_protocol::SessionError::Invalid(error.to_string())
                })?;
                owner.peek_job(request).await
            }
        ),
        add!(
            Jobs,
            |owner, request: rsi_agent_turn_protocol::TurnJobsRequest| async move {
                request.validate().map_err(|error| {
                    rsi_session_protocol::SessionError::Invalid(error.to_string())
                })?;
                owner.read_jobs(request).await
            }
        ),
        add!(
            GoalControl,
            |owner, request: rsi_goal::GoalControl| async move { owner.control_goal(request).await }
        ),
        add!(
            Terminal,
            |owner, request: rsi_session_protocol::terminal::Request| async move {
                request.validate()?;
                if request.is_output() || request.is_input() {
                    return Err(rsi_session_protocol::SessionError::Invalid(
                        "terminal input/output requires its data operation".into(),
                    ));
                }
                owner.terminal(request).await
            }
        ),
        add!(
            TerminalInput,
            |owner, request: rsi_session_protocol::terminal::Request| async move {
                request.validate()?;
                if !request.is_input() {
                    return Err(rsi_session_protocol::SessionError::Invalid(
                        "terminal input operation accepts only byte writes".into(),
                    ));
                }
                owner.terminal(request).await
            }
        ),
        add!(GoalStatus, |owner, (): ()| async move {
            owner.goal_status().await
        }),
        add!(DraftSnapshot, |owner, (): ()| async move {
            owner.draft_snapshot().await
        }),
        add!(PresetView, |owner, (): ()| async move {
            owner.preset_view().await
        }),
        add!(
            SelectPublishedPreset,
            |owner, request: rsi_session_protocol::SelectPublishedPreset| async move {
                owner.select_published_preset(request).await
            }
        ),
        add!(
            DiscardDraftInputs,
            |owner, request: rsi_session_protocol::DiscardDraftInputs| async move {
                request.validate()?;
                owner.discard_draft_inputs(request).await
            }
        ),
        add!(
            SelectPreset,
            |owner, request: rsi_session_protocol::SelectDraftPreset| async move {
                owner.select_preset(request).await
            }
        ),
        add!(
            Commands,
            |owner, (): ()| async move { owner.commands().await }
        ),
        add!(
            PrepareApplicationCommands,
            |owner, revision: Option<u64>| async move {
                owner.prepare_application_commands(revision).await
            }
        ),
        add!(
            MessageFeedback,
            |owner, message: std::num::NonZeroU64| async move { owner.message_feedback(message).await }
        ),
        add!(
            ChangeMessageFeedback,
            |owner, change: rsi_agent_session_protocol::MessageFeedbackChange| async move {
                owner.change_message_feedback(change).await
            }
        ),
        add!(PluginRecords, |owner, (): ()| async move {
            owner.plugin_records().await
        }),
        add!(
            PluginRecordSegment,
            |owner, request: rsi_agent_session_protocol::PluginRecordSegmentRequest| async move {
                owner.read_plugin_record_segment(request).await
            }
        ),
        add!(
            AppendPluginRecords,
            |owner, request: rsi_agent_session_protocol::AppendPluginRecordsRequest| async move {
                owner.append_plugin_records(request).await
            }
        ),
        add!(
            CompactStatus,
            |owner, command: DomainRequestId| async move { owner.compact_status(command).await }
        ),
        add!(Compact, |owner, command: DomainRequestId| async move {
            owner.compact(command).await
        }),
        add!(
            SelectModel,
            |owner, request: rsi_session_protocol::SelectSessionModel| async move {
                owner.select_model(request).await
            }
        ),
        add!(
            ExecuteCommand,
            |owner, invocation: SessionCommandInvocation| async move {
                owner.execute_command(invocation).await
            }
        ),
        add!(
            CommandStatus,
            |owner, request_id: DomainRequestId| async move { owner.command_status(&request_id).await }
        ),
        add!(Submit, |owner, request: SubmitInput| async move {
            owner.submit(request).await
        }),
        add!(Image, |owner, request: SubmitDirectImage| async move {
            owner.generate_image(request).await
        }),
        add!(
            MutateQueue,
            |owner, request: rsi_agent_session_protocol::QueueMutationRequest| async move {
                request.validate().map_err(|error| {
                    rsi_session_protocol::SessionError::Invalid(error.to_string())
                })?;
                owner.mutate_queue(request).await
            }
        ),
        add!(
            QueueMutationStatus,
            |owner, operation: rsi_agent_session_protocol::QueueOperationId| async move {
                owner.queue_mutation_status(&operation).await
            }
        ),
        add!(MessageStatus, |owner, message: MessageId| async move {
            owner.message_status(&message).await
        }),
        add!(
            ReadMessage,
            |owner, request: wire::MessageRead| async move {
                let message = owner
                    .read_message(&request.message_id, request.accepted_control_seq)
                    .await?;
                Ok(wire::MessageReadReply {
                    accepted_control_seq: request.accepted_control_seq,
                    message,
                })
            }
        ),
        add!(Cancel, |owner, request: wire::Cancel| async move {
            owner.cancel(request.target, request.reason).await
        }),
        add!(
            WaitIdle,
            |owner, (): ()| async move { owner.wait_idle().await }
        ),
        add!(History, |owner, request: wire::History| async move {
            Ok(bound_history(
                owner.history_before(request.before, request.limit).await?,
            ))
        }),
        add!(
            Metrics,
            |owner, (): ()| async move { owner.metrics().await }
        ),
        add!(TreeMetrics, |owner, refresh: bool| async move {
            owner.tree_metrics(refresh).await
        }),
        add!(
            Evidence,
            |owner, request: rsi_session_protocol::EvidenceRead| async move {
                owner.evidence(request).await
            }
        ),
        add!(
            Inspect,
            |owner, (): ()| async move { owner.inspect().await }
        ),
        add!(Questions, |owner, (): ()| async move {
            owner.pending_questions().await
        }),
        add!(
            AnswerQuestion,
            |owner, request: wire::QuestionAnswer| async move {
                owner.answer_question(&request.id, request.answer).await
            }
        ),
        add!(Approvals, |owner, (): ()| async move {
            owner.pending_approvals().await
        }),
        add!(
            AnswerApproval,
            |owner, request: wire::ApprovalAnswer| async move {
                owner
                    .answer_approval(&request.owner, &request.id, request.decision)
                    .await
            }
        ),
    ]
}

fn bound_history(
    mut page: rsi_session_protocol::SessionHistoryPage,
) -> rsi_session_protocol::SessionHistoryPage {
    let mut bytes = page
        .facts
        .iter()
        .map(rsi_agent_session_protocol::SessionFact::encoded_len)
        .sum::<usize>();
    let mut remove = 0;
    while bytes > wire::LARGE_REPLY - 64 * 1024 {
        bytes -= page.facts[remove].encoded_len();
        remove += 1;
    }
    if remove > 0 {
        page.facts.drain(..remove);
        page.has_more = true;
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_agent_session_protocol::{EffectId, SessionFact, SessionFactBody, SessionId, TurnId};

    fn sized_fact(sequence: u64, bytes: usize) -> SessionFact {
        let make = |text| {
            SessionFact::new(
                sequence,
                1,
                SessionFactBody::ModelIntent {
                    turn_id: TurnId::new("turn").unwrap(),
                    effect_id: EffectId::new("effect").unwrap(),
                    purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
                    price_quote: None,
                    snapshot: rsi_ai_protocol::PreparedCallSnapshot {
                        call_id: "call".into(),
                        deployment_id: "fixture".into(),
                        provider_family: "fixture".into(),
                        capability: rsi_ai_protocol::AiCapability::Language,
                        model: "model".into(),
                        protocol: "fixture".into(),
                        transport: "local".into(),
                        endpoint_fingerprint: "fixture".into(),
                        config_generation: 1,
                        credential_source: None,
                        retry_policy: rsi_ai_protocol::RetryPolicy::default(),
                        request_sha256: "a".repeat(64),
                        language_settings: None,
                    },
                    evidence: rsi_agent_session_protocol::RequestEvidence::Available {
                        configuration: rsi_agent_session_protocol::EvidencePart::inline(
                            "{}".into(),
                        ),
                        system: rsi_agent_session_protocol::EvidencePart::inline(text),
                        tools: rsi_agent_session_protocol::EvidencePart::inline("[]".into()),
                        manifest: vec![],
                    },
                },
            )
            .unwrap()
        };
        let mut payload = bytes - make("x".into()).encoded_len() + 1;
        let fact = loop {
            let text = "\0".repeat(payload / 6) + &"x".repeat(payload % 6);
            // Measure the body first: constructing an oversized boundary Fact is forbidden.
            let baseline = make(String::new());
            let mut body = baseline.body().clone();
            if let SessionFactBody::ModelIntent {
                evidence: rsi_agent_session_protocol::RequestEvidence::Available { system, .. },
                ..
            } = &mut body
            {
                *system = rsi_agent_session_protocol::EvidencePart::inline(text);
            }
            let envelope = serde_json::json!({"seq":sequence,"timestamp_ms":1});
            let mut value = serde_json::to_value(body).unwrap();
            value
                .as_object_mut()
                .unwrap()
                .extend(envelope.as_object().unwrap().clone());
            let size = serde_json::to_vec(&value).unwrap().len();
            if size == bytes {
                break serde_json::from_value::<SessionFact>(value).unwrap();
            }
            payload = if size > bytes {
                payload - (size - bytes)
            } else {
                payload + bytes - size
            };
        };
        assert_eq!(fact.encoded_len(), bytes);
        fact
    }

    #[test]
    fn full_native_history_page_keeps_the_maximum_fact_and_a_valid_backward_cursor() {
        let page = bound_history(rsi_session_protocol::SessionHistoryPage {
            before_seq: 3,
            durable_seq: 2,
            has_more: false,
            facts: vec![
                sized_fact(1, 28 * 1024 * 1024),
                sized_fact(2, 36 * 1024 * 1024),
            ],
        });
        assert_eq!(page.facts.len(), 1);
        assert_eq!(page.facts[0].seq(), 2);
        assert_eq!(
            page.facts[0].encoded_len(),
            rsi_agent_session_protocol::MAXIMUM_SESSION_FACT_BYTES
        );
        assert!(page.has_more);
        let checked = rsi_agent_store_protocol::StoreBackwardFactPage {
            before_seq: page.before_seq,
            durable_seq: page.durable_seq,
            has_more: page.has_more,
            facts: page.facts,
        };
        checked.validate().unwrap();
        let budget = rsi_api_protocol::ByteBudget::default();
        let encoded = budget
            .encode(
                &HandleReply {
                    target: Target {
                        session_id: SessionId::new("session").unwrap(),
                        header_key: "a".repeat(64),
                    },
                    body: rsi_session_protocol::SessionHistoryPage {
                        before_seq: checked.before_seq,
                        durable_seq: checked.durable_seq,
                        has_more: checked.has_more,
                        facts: checked.facts,
                    },
                },
                wire::LARGE_REPLY,
            )
            .unwrap();
        assert!(encoded.len() > rsi_agent_session_protocol::MAXIMUM_SESSION_FACT_BYTES);
        drop(encoded);
        assert_eq!(budget.used(), 0);
    }
    #[tokio::test]
    async fn scratch_waiters_are_bounded_by_admitted_calls_and_release_on_drop() {
        use futures_util::FutureExt;
        let scratch = Scratch {
            control: Arc::new(tokio::sync::Semaphore::new(2 * 1024 * 1024)),
            data: Arc::new(tokio::sync::Semaphore::new(
                rsi_api_protocol::MAXIMUM_API_BYTES,
            )),
        };
        let small = scratch.reserve(Operation::Submit).await.unwrap();
        let mut read = Box::pin(scratch.reserve(Operation::Recent));
        assert!(read.as_mut().now_or_never().is_none());
        drop(small);
        let large = read.await.unwrap();
        let mut other = Box::pin(scratch.reserve(Operation::History));
        assert!(other.as_mut().now_or_never().is_none());
        drop(other);
        drop(large);
        let next = scratch.reserve(Operation::History).await.unwrap();
        drop(next);
        assert_eq!(
            scratch.data.available_permits(),
            rsi_api_protocol::MAXIMUM_API_BYTES
        );
        for operation in [
            Operation::Commands,
            Operation::SelectModel,
            Operation::ExecuteCommand,
            Operation::CommandStatus,
        ] {
            let command = scratch.reserve(operation).await.unwrap();
            assert_eq!(scratch.data.available_permits(), 0);
            let control = scratch.reserve(Operation::MessageStatus).await.unwrap();
            drop(control);
            let mut waiting = Box::pin(scratch.reserve(operation));
            assert!(waiting.as_mut().now_or_never().is_none());
            drop(command);
            drop(waiting.await.unwrap());
            assert_eq!(
                scratch.data.available_permits(),
                rsi_api_protocol::MAXIMUM_API_BYTES
            );
        }
    }
}
