//! Bounded foreground dispatch while the coordinator still owns its exact claim.
use super::*;
use futures_util::stream::FuturesUnordered;
use rsi_agent_session_protocol::{MAXIMUM_PROGRAM_OUTSTANDING_CALLS, ToolOrigin};
use rsi_agent_turn_protocol::{ProgramToolCalls, ProgramToolDispatcher};
use rsi_tools_protocol::{ToolDefinition, ToolProgramRole};
use tokio::sync::{Mutex as Cursor, mpsc, oneshot};

fn program_eligible(definition: &ToolDefinition) -> bool {
    definition.program_role() == ToolProgramRole::Callable
}

pub(super) fn coordinator_sandbox(current: SandboxMode, arguments: &Value) -> SandboxMode {
    match arguments.get("sandbox_permissions").and_then(Value::as_str) {
        Some("danger-full-access") => SandboxMode::DangerFullAccess,
        Some("workspace-write") if current == SandboxMode::ReadOnly => SandboxMode::WorkspaceWrite,
        _ => current,
    }
}

// The claim binds its exact identity, execution lease and location. This
// borrow and its dispatcher end with the one started coordinator effect.
struct CoordinatorScope<'a> {
    claim: &'a TurnClaim,
    parent: &'a EffectId,
    standing: ResolvedTurnPolicy,
    ceiling: SandboxMode,
}

fn scoped_tool(name: &str) -> bool {
    matches!(name, "bash" | "pwsh" | "write" | "edit" | "apply_patch")
}

fn selected(names: Option<&[String]>, name: &str) -> bool {
    names.is_none_or(|names| {
        names
            .binary_search_by(|item| item.as_str().cmp(name))
            .is_ok()
    })
}

pub(super) struct EffectiveStepCatalog {
    names: Option<Arc<[String]>>,
    pub(super) sdk_only: bool,
}

impl EffectiveStepCatalog {
    pub(super) fn new(composition: &AgentCompositionPin, names: Option<Arc<[String]>>) -> Self {
        Self {
            sdk_only: composition.uses_sdk_bindings(names.as_deref()),
            names,
        }
    }

    pub(super) fn admits(&self, name: &str) -> bool {
        selected(self.names.as_deref(), name)
    }

    pub(super) fn model_catalog(
        &self,
        composition: &AgentCompositionPin,
    ) -> rsi_tools_protocol::Result<Vec<ToolDefinition>> {
        if self.names.as_deref().is_some_and(<[_]>::is_empty) {
            return Ok(Vec::new());
        }
        composition
            .validate_tool_catalog()
            .map_err(|error| ToolError::InvalidInput(error.to_string()))?;
        let tools = composition.tools();
        let include_bindings = self.sdk_only
            && self.admits("run_code")
            && tools.program_role("run_code") == Some(ToolProgramRole::Coordinator);
        let mut visible = Vec::new();
        let mut bindings = serde_json::Map::new();
        tools.visit_definitions(&mut |definition| {
            if !self.admits(definition.name()) {
                return;
            }
            if !self.sdk_only || !program_eligible(definition) {
                visible.push(definition.clone());
            } else if include_bindings {
                let mut arguments = definition.input_schema().clone();
                if let Some(fields) = arguments.as_object_mut() {
                    fields.insert("description".into(), Value::from(definition.description()));
                }
                bindings.insert(definition.name().to_owned(), arguments);
            }
        });
        if !bindings.is_empty()
            && let Some(coordinator) = visible.iter_mut().find(|tool| tool.name() == "run_code")
        {
            let mut schema = coordinator.input_schema().clone();
            schema["$defs"] = Value::Object(bindings);
            let description = format!(
                "{} Use each $defs entry as the argument schema for await tools.<name>(args). These bindings are available only in this program.",
                coordinator.description()
            );
            *coordinator = ToolDefinition::new("run_code", description, schema)?
                .with_program_role(ToolProgramRole::Coordinator);
        }
        Ok(visible)
    }
}

struct RequestInput {
    scheduling: ToolScheduling,
    name: String,
    arguments: Value,
    cancellation: CancellationToken,
}
type Reply = oneshot::Sender<rsi_tools_protocol::Result<ToolResult>>;
pub(super) struct Request {
    input: RequestInput,
    reply: Reply,
    permit: OwnedSemaphorePermit,
}
#[derive(Debug)]
struct Dispatch {
    definitions: Vec<ToolDefinition>,
    sender: mpsc::UnboundedSender<Request>,
    capacity: Arc<Semaphore>,
}

pub(super) fn selected_dispatch(
    composition: &AgentCompositionPin,
    names: Option<&[String]>,
    sender: mpsc::UnboundedSender<Request>,
) -> ProgramToolCalls {
    let mut definitions = Vec::new();
    composition.tools().visit_definitions(&mut |definition| {
        if program_eligible(definition) && selected(names, definition.name()) {
            definitions.push(definition.clone());
        }
    });
    ProgramToolCalls(Arc::new(Dispatch {
        definitions,
        sender,
        capacity: Arc::new(Semaphore::new(MAXIMUM_PROGRAM_OUTSTANDING_CALLS)),
    }))
}
#[async_trait]
impl ProgramToolDispatcher for Dispatch {
    fn definitions(&self) -> &[ToolDefinition] {
        &self.definitions
    }
    async fn call(
        &self,
        name: String,
        arguments: Value,
        cancellation: CancellationToken,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        if cancellation.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let Some(definition) = self
            .definitions
            .iter()
            .find(|definition| definition.name() == name)
        else {
            return Err(ToolError::Unknown(name));
        };
        if scoped_tool(&name)
            && (arguments.get("sandbox_permissions").is_some()
                || arguments.get("justification").is_some())
        {
            return Err(ToolError::InvalidInput(
                "Request sandbox access on run_code. Nested tools cannot grant access.".into(),
            ));
        }
        rsi_counters::observe!(Budgets);
        let permit = self
            .capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| ToolError::Capacity)?;
        let (reply, result) = oneshot::channel();
        self.sender
            .send(Request {
                input: RequestInput {
                    scheduling: definition.scheduling(),
                    name,
                    arguments,
                    cancellation,
                },
                reply,
                permit,
            })
            .map_err(|_| ToolError::Cancelled)?;
        // Executor owns the request after admission, including when this waiter disappears.
        result.await.unwrap_or(Err(ToolError::OutcomeUnknown))
    }
}
impl Driver {
    #[allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "The coordinator and nested calls share exact claim, policy, pin and cancellation owners."
    )]
    pub(super) async fn start_tool(
        &self,
        effect_id: &EffectId,
        prepared: Box<dyn PreparedToolCall>,
        identity: &ToolResultIdentity,
        composition: &AgentCompositionPin,
        claim: &TurnClaim,
        job_scope: Option<&JobScopeAuthority>,
        scheduling: ToolScheduling,
        turn_policy: ResolvedTurnPolicy,
        cancellation: &CancellationToken,
        stop: &CancellationToken,
        coordinator: Option<(&mut ModelContextState, SandboxMode)>,
    ) -> std::result::Result<(ToolResult, Vec<SettledToolCall>), DriveFailure> {
        let Some((fold, sandbox)) = coordinator else {
            return self
                .start_tool_raw(
                    effect_id,
                    prepared,
                    identity,
                    composition,
                    claim,
                    job_scope,
                    scheduling,
                    turn_policy.sandbox,
                    cancellation,
                    stop,
                    None,
                )
                .await
                .map(|result| (result, vec![]));
        };
        // The permit on every Request bounds both queued and executing calls.
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let combined = combine_cancellation(cancellation, stop);
        let token = combined.token();
        let run = self.start_tool_raw(
            effect_id,
            prepared,
            identity,
            composition,
            claim,
            job_scope,
            scheduling,
            sandbox,
            &token,
            stop,
            Some(sender),
        );
        tokio::pin!(run);
        // One task polls all nested calls. FIFO admission gives each request
        // its ordinal before releasing the cursor for actual Tool execution.
        let scope = CoordinatorScope {
            claim,
            parent: effect_id,
            standing: turn_policy,
            ceiling: sandbox,
        };
        let fold = Cursor::new(fold);
        let mut active = FuturesUnordered::new();
        let mut ordinal = 0_u32;
        let mut settled = Vec::new();
        let mut deferred: Option<Request> = None;
        let mut exclusive = false;
        let mut closed = false;
        let mut completed = None;
        let mut failure = None;
        loop {
            if closed && active.is_empty() {
                let result = match completed {
                    Some(result) => result,
                    None => run.await,
                };
                return match failure {
                    Some(failure) => Err(failure),
                    None => result.map(|result| {
                        settled.sort_unstable_by_key(|call: &SettledToolCall| {
                            match call.request().body() {
                                SessionFactBody::ToolIntent {
                                    origin: ToolOrigin::Program { ordinal, .. },
                                    ..
                                }
                                | SessionFactBody::ToolRejected {
                                    origin: ToolOrigin::Program { ordinal, .. },
                                    ..
                                } => *ordinal,
                                _ => unreachable!("only nested calls enter the program batch"),
                            }
                        });
                        (result, settled)
                    }),
                };
            }
            let request = if active.is_empty()
                && let Some(request) = deferred.take()
            {
                request
            } else {
                tokio::select! {
                    biased;
                    result = &mut run, if completed.is_none() => {
                        completed = Some(result);
                        closed = true;
                        deferred = None;
                        continue;
                    },
                    Some((reply, outcome)) = active.next(), if !active.is_empty() => {
                        exclusive = false;
                        let reply: Reply = reply;
                        match outcome {
                            Ok((result, fact)) => {
                                if composition.contributions().entries().iter().any(|entry| {
                                    matches!(entry.kind(), rsi_agent_composition_protocol::ContributionKind::PostTool(scope, _) if scope.matches(&fact))
                                }) {
                                    settled.push(fact);
                                }
                                let _ = reply.send(Ok(result));
                            }
                            Err(error) => {
                                let reply_error = match &error {
                                    DriveFailure::Turn(TurnOutcome::Interrupted { .. })
                                    | DriveFailure::SettledTool {
                                        outcome: TurnOutcome::Interrupted { .. }, ..
                                    } => ToolError::OutcomeUnknown,
                                    _ => ToolError::Execution(
                                        "program Tool execution failed; see its durable evidence".into(),
                                    ),
                                };
                                let _ = reply.send(Err(reply_error));
                                failure.get_or_insert(error);
                                receiver.close();
                                while let Ok(request) = receiver.try_recv() {
                                    let _ = request.reply.send(Err(ToolError::Cancelled));
                                }
                                deferred = None;
                                closed = true;
                                combined.cancel();
                            }
                        }
                        continue;
                    }
                    request = receiver.recv(), if !closed && !exclusive && deferred.is_none() => {
                        let Some(request) = request else {
                            closed = true;
                            continue;
                        };
                        request
                    },
                }
            };
            if request.input.cancellation.is_cancelled() {
                let _ = request.reply.send(Err(ToolError::Cancelled));
                continue;
            }
            if request.input.scheduling != ToolScheduling::ParallelSafe {
                if !active.is_empty() {
                    deferred = Some(request);
                    continue;
                }
                exclusive = true;
            }
            ordinal = ordinal
                .checked_add(1)
                .ok_or_else(|| fatal("program ordinal exhausted"))?;
            let nested = self.run_program_call(
                &scope,
                ordinal,
                composition,
                job_scope,
                &fold,
                request.input,
                &token,
                stop,
            );
            active.push(async move {
                let _permit = request.permit;
                (request.reply, nested.await)
            });
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Nested admission keeps the original claim pin, policy, evidence fold and cancellation explicit."
    )]
    async fn run_program_call(
        &self,
        scope: &CoordinatorScope<'_>,
        ordinal: u32,
        composition: &AgentCompositionPin,
        job_scope: Option<&JobScopeAuthority>,
        fold: &Cursor<&mut ModelContextState>,
        request: RequestInput,
        cancellation: &CancellationToken,
        stop: &CancellationToken,
    ) -> std::result::Result<(ToolResult, SettledToolCall), DriveFailure> {
        let claim = scope.claim;
        let mut turn_policy = scope.standing;
        if scoped_tool(&request.name) {
            turn_policy.sandbox = scope.ceiling;
        }
        let combined = combine_cancellation(cancellation, &request.cancellation);
        let token = combined.token();
        rsi_counters::observe!(Locking);
        let mut cursor = fold.lock().await;
        let origin = ToolOrigin::Program {
            parent_effect_id: scope.parent.clone(),
            ordinal,
        };
        let pending = self
            .prepare_tool_call(
                origin,
                claim,
                composition,
                ToolInput::Nested(ToolCall {
                    id: next_effect_id().map_err(fatal)?.to_string(),
                    name: request.name,
                    arguments: request.arguments,
                }),
                request.scheduling,
                false,
                turn_policy,
                &token,
                stop,
            )
            .await?;
        let pending = match pending {
            ToolPreparation::Ready(pending) => pending,
            ToolPreparation::ShortCircuit(short) => {
                let fact = self
                    .execute_short_circuit_tool(claim, composition, &mut cursor, short)
                    .await?;
                let SessionFactBody::ToolResult { result, .. } = fact.settlement().body() else {
                    return Err(fatal("program short-circuit settlement has no result"));
                };
                return Ok((result.clone(), fact));
            }
            ToolPreparation::Rejected(body) => {
                let fact = self
                    .publish_tool_rejection(claim, &mut cursor, *body)
                    .await?;
                let SessionFactBody::ToolRejected { rejection, .. } = fact.settlement().body()
                else {
                    return Err(fatal("program refusal has no rejection"));
                };
                let message = rejection.message().into_owned();
                let result = ToolResult::new(
                    serde_json::json!({"rejected": true, "message": message}),
                    vec![rsi_tools_protocol::ToolContent::Text { text: message }],
                    true,
                )
                .map_err(fatal)?;
                return Ok((result, fact));
            }
        };
        let prepared = self
            .publish_tool_start(claim, composition, &mut cursor, pending)
            .await?;
        drop(cursor);
        let (effect_id, identity) = intent_key(prepared.intent.body());
        let result = self
            .start_tool_raw(
                effect_id,
                prepared.prepared,
                identity,
                composition,
                claim,
                job_scope,
                request.scheduling,
                turn_policy.sandbox,
                &token,
                stop,
                None,
            )
            .await?;
        rsi_counters::observe!(Locking);
        let mut cursor = fold.lock().await;
        let fact = self
            .publish_tool_result(claim, composition, &mut cursor, prepared.intent, result)
            .await?;
        let SessionFactBody::ToolResult { result, .. } = fact.settlement().body() else {
            return Err(fatal("program settlement has no result"));
        };
        Ok((result.clone(), fact))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn permits_cover_abandoned_waiters_and_dequeued_calls_until_completion() {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let dispatch = Dispatch {
            definitions: vec![
                ToolDefinition::new("echo", "Echo a value", serde_json::json!({"type":"object"}))
                    .unwrap()
                    .with_program_role(ToolProgramRole::Callable),
            ],
            sender,
            capacity: Arc::new(Semaphore::new(MAXIMUM_PROGRAM_OUTSTANDING_CALLS)),
        };
        let call = |token| dispatch.call("echo".into(), serde_json::json!({}), token);
        for _ in 0..MAXIMUM_PROGRAM_OUTSTANDING_CALLS {
            assert!(call(CancellationToken::new()).now_or_never().is_none());
        }
        let active = receiver.try_recv().unwrap();
        assert!(matches!(
            call(CancellationToken::new()).await,
            Err(ToolError::Capacity)
        ));
        drop(active);
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(matches!(call(cancelled).await, Err(ToolError::Cancelled)));
        assert!(call(CancellationToken::new()).now_or_never().is_none());
        drop(receiver);
        assert!(matches!(
            call(CancellationToken::new()).await,
            Err(ToolError::Cancelled)
        ));
        assert_eq!(
            dispatch.capacity.available_permits(),
            MAXIMUM_PROGRAM_OUTSTANDING_CALLS
        );
    }
}
