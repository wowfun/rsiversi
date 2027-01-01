use crate::wire::{self, HandleReply, HandleRequest, Operation, domain};
use rsi_agent_session_protocol::{DomainRequestId, MessageId, SessionCommandInvocation};
use rsi_api_protocol::{ApiHandler, ApiRegistrar, ApiRegistration, json_handler};
use rsi_session_protocol::{
    CreateSession, SessionHandle, SessionIngress, SessionService, SubmitDirectImage, SubmitInput,
};
use serde::{Serialize, de::DeserializeOwned};
use std::{future::Future, sync::Arc};

fn finite<I, O, F, Fut>(service: Arc<dyn SessionIngress>, call: F) -> Arc<dyn ApiHandler>
where
    I: DeserializeOwned + Send + 'static,
    O: Serialize + Send + 'static,
    F: Fn(Arc<dyn SessionHandle>, I) -> Fut + Send + Sync + Clone + 'static,
    Fut: Future<Output = rsi_session_protocol::Result<O>> + Send + 'static,
{
    json_handler(move |context, request: HandleRequest<I>| {
        let service = service.scoped(context.origin);
        let call = call.clone();
        async move {
            let value = async {
                let target = request.target;
                let owner = service.attach(&target).await?;
                let body = call(owner, request.input).await?;
                Ok(HandleReply { target, body })
            }
            .await;
            domain(value)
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
        service: &Arc<dyn SessionIngress>,
    ) -> rsi_api_protocol::Result<Self> {
        let mut registrations = Vec::with_capacity(Operation::ALL.len());
        for (operation, handler) in handle_operations(service) {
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
            Operation::JobsObserve,
            Operation::ObserveJobOutput,
        ] {
            registrations.push(registrar.register(
                operation.spec(),
                Arc::new(crate::server_stream::Handler {
                    service: service.clone(),
                    operation,
                }),
            )?);
        }
        register_root_operations(registrar, service, &mut registrations)?;
        Ok(Self { registrations })
    }
    /// Retires admission and drains server-owned mutations before dependencies retire.
    pub async fn close(self) {
        futures_util::future::join_all(self.registrations.into_iter().map(ApiRegistration::close))
            .await;
    }
}
fn register_root_operations(
    registrar: &dyn ApiRegistrar,
    service: &Arc<dyn SessionIngress>,
    registrations: &mut Vec<ApiRegistration>,
) -> rsi_api_protocol::Result<()> {
    use rsi_agent_store_protocol::{CasGcRequest, PurgeRequest};
    use rsi_session_protocol::{
        ChatImport, InactiveSchedules, OpenWorkspaceConversation, RecentSessionCursor,
        ScheduledTaskDeletion, ScheduledTaskId,
    };
    macro_rules! root {
        ($op:ident, |$owner:ident, $input:ident: $ty:ty| $body:expr) => {{
            let owner = service.clone();
            registrar.register(
                Operation::$op.spec(),
                json_handler(move |context, $input: $ty| {
                    let $owner = owner.scoped(context.origin);
                    async move { domain(async move { $body }.await) }
                }),
            )?
        }};
    }
    registrations.extend([
        root!(CasGcPreview, |owner, limit: usize| owner
            .preview_cas_gc(limit)
            .await),
        root!(CasGc, |owner, request: CasGcRequest| owner
            .collect_cas(request)
            .await),
        root!(PurgePreview, |owner, request: PurgeRequest| owner
            .preview_purge(request)
            .await),
        root!(Purge, |owner, request: PurgeRequest| owner
            .purge(request)
            .await),
        root!(PurgeStatus, |owner, id: String| owner
            .purge_status(&id)
            .await),
        root!(CasGcStatus, |owner, id: String| owner
            .cas_gc_status(&id)
            .await),
        root!(ChatImportLimits, |owner, _input: ()| owner
            .chat_import_limits()
            .await),
        root!(ImportChat, |owner, request: ChatImport| owner
            .import_chat(request)
            .await),
        root!(
            WorkspaceConversation,
            |owner, request: OpenWorkspaceConversation| {
                owner.open_workspace(request).await?.header().await
            }
        ),
        root!(
            WorkspaceShells,
            |owner, id: rsi_workspace_protocol::WorkspaceId| owner.workspace_shells(&id).await
        ),
        root!(Create, |owner, creation: CreateSession| {
            let draft = owner
                .create(creation.clone())
                .await?
                .draft_snapshot()
                .await?;
            Ok(wire::Created { creation, draft })
        }),
        root!(Attach, |owner, request: wire::Attach| {
            owner.attach(&request.session_id).await?.header().await
        }),
        root!(History, |owner, request: wire::HistoryRequest| {
            read_history(owner.as_ref(), request).await
        }),
        root!(
            ConversationHistory,
            |owner, request: wire::HistoryRequest| {
                read_conversation_history(owner.as_ref(), request).await
            }
        ),
        root!(ReadSummary, |owner, request: wire::Attach| owner
            .read_summary(&request.session_id)
            .await),
        root!(
            ScheduledTasks,
            |owner, after: Option<RecentSessionCursor>| owner.scheduled_tasks(after.as_ref()).await
        ),
        root!(ScheduledTaskHistory, |owner, task: ScheduledTaskId| owner
            .scheduled_task_history(task)
            .await),
        root!(
            DeleteInactiveSchedules,
            |owner, groups: Vec<InactiveSchedules>| owner.delete_inactive_schedules(groups).await
        ),
        root!(RunScheduledTask, |owner, task: ScheduledTaskId| owner
            .run_scheduled_task(task)
            .await),
        root!(DeleteScheduledTask, |owner, task: ScheduledTaskDeletion| {
            owner.delete_scheduled_task(task).await
        }),
        root!(Recent, |owner, request: wire::Recent| {
            rsi_agent_store_protocol::validate_session_read_limit(request.limit)
                .map_err(|error| rsi_session_protocol::SessionError::Invalid(error.to_string()))?;
            let limit = request.limit.min(wire::RECENT_READ_LIMIT);
            owner.list_recent(request.after.as_ref(), limit).await
        }),
    ]);
    Ok(())
}
#[allow(clippy::too_many_lines)] // Keep the closed operation-to-handler mapping reviewable in one place.
fn handle_operations(
    service: &Arc<dyn SessionIngress>,
) -> impl IntoIterator<Item = (Operation, Arc<dyn ApiHandler>)> {
    macro_rules! add {
        ($operation:ident, $call:expr) => {
            (Operation::$operation, finite(service.clone(), $call))
        };
    }
    [
        add!(
            ReleaseReference,
            |owner, snapshot: rsi_agent_session_protocol::ReferenceSnapshotRef| async move {
                owner.release_reference(snapshot).await
            }
        ),
        add!(
            TeamTasks,
            |owner, tasks: rsi_session_protocol::TeamTaskBatch| async move {
                owner.team_tasks(tasks).await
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
        add!(
            TurnOutline,
            |owner, number: std::num::NonZeroU64| async move { owner.turn_outline(number).await }
        ),
        add!(
            InheritedHistory,
            |owner, cursor: rsi_session_protocol::InheritedCursor| async move {
                owner.inherited_history(cursor).await
            }
        ),
        add!(IsHostOwner, |owner, (): ()| async move {
            owner.is_host_owner().await
        }),
        add!(
            JobKill,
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
        add!(TerminalShells, |owner, (): ()| async move {
            owner.terminal_catalog().await
        }),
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
        (Operation::TerminalInput, {
            let service = service.clone();
            rsi_api_protocol::finite_handler(
                crate::terminal_input::decode,
                move |context, request| {
                    let service = service.scoped(context.origin);
                    async move {
                        domain(
                            async move {
                                let target = request.target;
                                let owner = service.attach(&target).await?;
                                let body = owner.terminal(request.input).await?;
                                Ok(HandleReply { target, body })
                            }
                            .await,
                        )
                    }
                },
            )
        }),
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
            ToolResult,
            |owner, request: rsi_session_protocol::RecordedToolRead| async move {
                owner.recorded_tool(request).await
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
        add!(ModelSelection, |owner, (): ()| async move {
            owner.model_selection().await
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
            ResumeQueue,
            |owner, request: rsi_agent_session_protocol::QueueResumeRequest| async move {
                owner.resume_queue(request).await
            }
        ),
        add!(
            MutateQueue,
            |owner, request: rsi_agent_session_protocol::QueueMutationRequest| async move {
                let edit = request.freeze().map_err(|error| {
                    rsi_session_protocol::SessionError::Invalid(error.to_string())
                })?;
                owner.mutate_queue(edit).await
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
        add!(AgentSubtree, |owner, (): ()| async move {
            owner.agent_subtree().await
        }),
        add!(
            Inspect,
            |owner, (): ()| async move { owner.inspect().await }
        ),
        add!(
            HoldInteraction,
            |owner, request: rsi_session_protocol::HoldInteraction| async move {
                owner.hold_interaction(request).await
            }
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
        add!(PermissionCatalog, |owner, (): ()| async move {
            owner.permission_catalog().await
        }),
        add!(
            AnswerResponse,
            |owner, request: rsi_session_protocol::ResponseAnswer| async move {
                owner.answer_response(request).await
            }
        ),
        add!(
            AnswerAndRemember,
            |owner, request: rsi_session_protocol::RememberApproval| async move {
                owner.answer_and_remember(request).await
            }
        ),
    ]
}

async fn read_history(
    owner: &dyn SessionService,
    request: wire::HistoryRequest,
) -> rsi_session_protocol::Result<wire::HistoryReply<rsi_session_protocol::SessionHistoryPage>> {
    let session = owner.attach(&request.target).await?;
    let body = bound_history(
        session
            .history_before(request.input.before, request.input.limit)
            .await?,
    );
    history_reply(session.as_ref(), request, !body.has_more, body).await
}

async fn read_conversation_history(
    owner: &dyn SessionService,
    request: wire::HistoryRequest,
) -> rsi_session_protocol::Result<
    wire::HistoryReply<Arc<rsi_session_protocol::ConversationHistoryPage>>,
> {
    let session = owner.attach(&request.target).await?;
    let body = session
        .conversation_history_before(request.input.before, request.input.limit)
        .await?;
    history_reply(
        session.as_ref(),
        request,
        body.next_before_seq.is_none(),
        body,
    )
    .await
}

async fn history_reply<T>(
    session: &dyn SessionHandle,
    request: wire::HistoryRequest,
    at_start: bool,
    body: T,
) -> rsi_session_protocol::Result<wire::HistoryReply<T>> {
    let inspect_origin = request.input.include_inherited && at_start;
    let (coordinates, has_inherited) = if request.input.include_coordinates || inspect_origin {
        let header = session.header().await?;
        let inherited = inspect_origin
            && header.history_origin().is_some_and(|origin| {
                origin.effective_turns > 0
                    || matches!(
                        origin.requested_turns,
                        rsi_agent_session_protocol::ForkTurnSelection::All
                    )
            });
        (
            request
                .input
                .include_coordinates
                .then(|| header.coordinates().clone()),
            inherited,
        )
    } else {
        (None, false)
    };
    Ok(wire::HistoryReply {
        has_inherited,
        target: request.target,
        body,
        coordinates,
    })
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
    use rsi_agent_session_protocol::{EffectId, SessionFact, SessionFactBody, TurnId};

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
            durable_control_seq: 741,
            before_seq: 3,
            durable_seq: 2,
            has_more: false,
            facts: vec![
                sized_fact(1, 28 * 1024 * 1024),
                sized_fact(2, 36 * 1024 * 1024),
            ],
        });
        assert_eq!(page.durable_control_seq, 741);
        assert_eq!(page.facts.len(), 1);
        assert_eq!(page.facts[0].seq(), 2);
        assert_eq!(
            page.facts[0].encoded_len(),
            rsi_agent_session_protocol::MAXIMUM_SESSION_FACT_BYTES
        );
        assert!(page.has_more);
        page.validate().unwrap();
        let budget = rsi_api_protocol::ByteBudget::default();
        let encoded = budget
            .encode(
                &HandleReply {
                    target: rsi_agent_session_protocol::SessionId::new("session").unwrap(),
                    body: page,
                },
                wire::LARGE_REPLY,
            )
            .unwrap();
        assert!(encoded.len() > rsi_agent_session_protocol::MAXIMUM_SESSION_FACT_BYTES);
        drop(encoded);
        assert_eq!(budget.used(), 0);
    }
}
