use crate::wire::{self, HandleReply, HandleRequest, Operation, Target, domain};
use rsi_agent_session_protocol::{
    DomainRequestId, MessageId, SessionCommandInvocation, SessionHeader, SessionId,
};
use rsi_api_protocol::{ApiHandler, ApiRegistrar, ApiRegistration, json_handler};
use rsi_session_protocol::{
    CreateSession, SessionHandle, SessionIngress, SessionService, SubmitDirectImage, SubmitInput,
};
use serde::{Serialize, de::DeserializeOwned};
use std::{future::Future, sync::Arc};

pub(super) async fn handle(
    service: &dyn SessionService,
    target: &Target,
) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
    Ok(bound_header(service, target).await?.0)
}
async fn bound_header(
    service: &dyn SessionService,
    target: &Target,
) -> rsi_session_protocol::Result<(Arc<dyn SessionHandle>, Arc<SessionHeader>)> {
    target.validate()?;
    let (handle, header, key) = attach_header(service, &target.session_id).await?;
    if key != target.header_key {
        return Err(rsi_session_protocol::SessionError::NotFound(
            "Session Header no longer matches".into(),
        ));
    }
    Ok((handle, header))
}
async fn attach_header(
    service: &dyn SessionService,
    session_id: &SessionId,
) -> rsi_session_protocol::Result<(Arc<dyn SessionHandle>, Arc<SessionHeader>, String)> {
    let handle = service.attach(session_id).await?;
    let header = handle.header().await?;
    if header.session_id() != session_id {
        return Err(rsi_session_protocol::SessionError::NotFound(
            "Session Header no longer matches".into(),
        ));
    }
    let key = header
        .fingerprint()
        .map_err(|error| rsi_session_protocol::SessionError::Backend(error.to_string()))?;
    Ok((handle, header, key))
}
fn finite<A, I, O, F, Fut>(service: Arc<dyn SessionIngress>, call: F) -> Arc<dyn ApiHandler>
where
    I: DeserializeOwned + Send + 'static,
    O: Serialize + Send + 'static,
    A: DeserializeOwned + Into<wire::SessionAddress> + Send + 'static,
    F: Fn(Arc<dyn SessionHandle>, I) -> Fut + Send + Sync + Clone + 'static,
    Fut: Future<Output = rsi_session_protocol::Result<O>> + Send + 'static,
{
    json_handler(move |context, request: HandleRequest<I, A>| {
        let service = service.scoped(context.origin);
        let call = call.clone();
        async move {
            let value = async {
                let target = request.target.into();
                let owner = match &target {
                    wire::SessionAddress::Latest(id) => service.attach(id).await?,
                    wire::SessionAddress::Exact(target) => handle(service.as_ref(), target).await?,
                };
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
        service: Arc<dyn SessionIngress>,
    ) -> rsi_api_protocol::Result<Self> {
        let mut registrations = Vec::new();
        for (operation, handler) in handle_operations(&service) {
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
    service: Arc<dyn SessionIngress>,
    registrations: &mut Vec<ApiRegistration>,
) -> rsi_api_protocol::Result<()> {
    use rsi_agent_store_protocol::{CasGcRequest, PurgeRequest};
    use rsi_session_protocol::{OpenWorkspaceConversation, RecentSessionCursor, ScheduledTaskId};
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
        root!(
            WorkspaceConversation,
            |owner, request: OpenWorkspaceConversation| {
                owner.open_workspace(request).await?.header().await
            }
        ),
        root!(Attach, |owner, request: wire::Attach| {
            owner.attach(&request.session_id).await?.header().await
        }),
        root!(History, |owner, request: wire::HistoryRequest| {
            read_history(owner.as_ref(), request).await
        }),
        root!(ReadSummary, |owner, request: wire::Attach| owner
            .read_summary(&request.session_id)
            .await),
        root!(
            ScheduledTasks,
            |owner, after: Option<RecentSessionCursor>| owner.scheduled_tasks(after.as_ref()).await
        ),
        root!(RunScheduledTask, |owner, task: ScheduledTaskId| owner
            .run_scheduled_task(task)
            .await),
        root!(DeleteScheduledTask, |owner, task: ScheduledTaskId| owner
            .delete_scheduled_task(task)
            .await),
        root!(Recent, |owner, request: wire::Recent| {
            if rsi_agent_store_protocol::validate_session_read_limit(request.limit).is_err() {
                Err(rsi_session_protocol::SessionError::Invalid(
                    "recent Session limit must be within 1..=256".into(),
                ))
            } else {
                owner
                    .list_recent(
                        request.after.as_ref(),
                        request.limit.min(wire::RECENT_READ_LIMIT),
                    )
                    .await
            }
        }),
    ]);
    registrations.push(registrar.register(
        Operation::Create.spec(),
        json_handler(move |context, request: CreateSession| {
            let ingress = service.clone();
            async move {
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
                domain(result)
            }
        }),
    )?);

    Ok(())
}
#[allow(clippy::too_many_lines)] // Keep the closed operation-to-handler mapping reviewable in one place.
fn handle_operations(service: &Arc<dyn SessionIngress>) -> Vec<(Operation, Arc<dyn ApiHandler>)> {
    macro_rules! add {
        ($operation:ident, $call:expr) => {
            add!($operation, Target, $call)
        };
        ($operation:ident, $address:ty, $call:expr) => {
            (
                Operation::$operation,
                finite::<$address, _, _, _, _>(service.clone(), $call),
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
        add!(
            Submit,
            wire::SessionAddress,
            |owner, request: SubmitInput| async move { owner.submit(request).await }
        ),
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
        add!(
            MessageStatus,
            wire::SessionAddress,
            |owner, message: MessageId| async move { owner.message_status(&message).await }
        ),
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
        add!(
            Cancel,
            wire::SessionAddress,
            |owner, request: wire::Cancel| async move {
                owner.cancel(request.target, request.reason).await
            }
        ),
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

async fn read_history(
    owner: &dyn SessionService,
    request: wire::HistoryRequest,
) -> rsi_session_protocol::Result<wire::HistoryReply> {
    let (session, header, target, coordinates) = match request.target {
        wire::SessionAddress::Exact(target) => {
            let (session, header) = bound_header(owner, &target).await?;
            (session, header, target, None)
        }
        wire::SessionAddress::Latest(session_id) => {
            if request.input.before.is_some() {
                return Err(rsi_session_protocol::SessionError::Invalid(
                    "history cursor requires a Session target".into(),
                ));
            }
            let (session, header, header_key) = attach_header(owner, &session_id).await?;
            let coordinates = header.coordinates().clone();
            (
                session,
                header,
                Target {
                    session_id,
                    header_key,
                },
                Some(coordinates),
            )
        }
    };
    let body = bound_history(
        session
            .history_before(request.input.before, request.input.limit)
            .await?,
    );
    let has_inherited = request.input.include_inherited
        && !body.has_more
        && header.history_origin().is_some_and(|origin| {
            origin.effective_turns > 0
                || matches!(
                    origin.requested_turns,
                    rsi_agent_session_protocol::ForkTurnSelection::All
                )
        });
    Ok(wire::HistoryReply {
        has_inherited,
        target,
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
}
