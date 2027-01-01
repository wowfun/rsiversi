//! A single definition source for model discovery, human previews and named spawn.
use super::*;
use rsi_agent_composition_protocol::{
    ContributionContext, ContributionError, ContributionKind, ContributionRegistrarContract,
    ContributionRegistration, ContributionResult, SessionResourceReader, ToolInstructions,
};
use rsi_agent_session_protocol::{
    ContributionId, ModelSelection, SessionFact, SessionHeader, SessionResourceDescriptor,
    SessionResourceValue, SpawnRoleReference, SpawnRoleSeed,
};
use rsi_agent_turn_protocol::SpawnRoleResolver;
use rsi_agent_workspace_context::{
    WorkspaceAgentDefinition, WorkspaceContext, WorkspaceContextContract, WorkspaceContextError,
};
use std::fmt::Write as _;
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub(super) struct Definitions {
    source: Arc<dyn WorkspaceContext>,
    inline: Arc<[DelegationRole]>,
    mentions: MentionHistory,
    subagents: Option<Arc<dyn rsi_settings_protocol::SettingsScope>>,
}
const INLINE_SOURCE: &str = "inline role configuration";

struct Listing {
    name: String,
    description: String,
    source: String,
    text: String,
    available: bool,
    model: Option<ModelSelection>,
}

fn error(value: impl std::fmt::Display) -> ContributionError {
    ContributionError::Invalid(value.to_string())
}
fn source_error(value: WorkspaceContextError) -> ContributionError {
    match value {
        WorkspaceContextError::Capacity => ContributionError::Capacity,
        WorkspaceContextError::Closed => ContributionError::Closed,
        value => error(value),
    }
}
impl Definitions {
    pub(super) fn install(
        plan: &ActivationPlan,
        inline: Arc<[DelegationRole]>,
    ) -> rsi_meta::Result<Arc<Self>> {
        let source = Arc::new(Self {
            source: plan.local::<WorkspaceContextContract>()?,
            inline,
            subagents: plan
                .context()
                .lookup_local::<rsi_settings_protocol::SettingsContract>()
                .and_then(|registry| registry.scope("rsi.subagent").ok()),
            mentions: MentionHistory::default(),
        });
        let registrar = plan.local::<ContributionRegistrarContract>()?;
        let context = plan.context().registration_context()?;
        let catalog = registrar
            .register(
                &context,
                ContributionRegistration::new(
                    ContributionId::new("rsi.available-agents").expect("static ID"),
                    10,
                    ContributionKind::ToolInstructions(source.clone()),
                ),
            )
            .map_err(|e| MetaError::Activation(e.to_string()))?;
        let resources = registrar
            .register(
                &context,
                ContributionRegistration::new(
                    ContributionId::new("rsi.agents").expect("static ID"),
                    0,
                    ContributionKind::ResourceRead(source.clone()),
                ),
            )
            .map_err(|e| MetaError::Activation(e.to_string()))?;
        plan.defer(
            "withdraw Agent definitions",
            Box::new(move || {
                Box::pin(async move {
                    drop(catalog);
                    drop(resources);
                    Ok(())
                })
            }),
        )?;
        Ok(source)
    }
    async fn files(
        &self,
        coordinates: &rsi_agent_session_protocol::ExecutionCoordinates,
        execution: Option<&rsi_execution::ExecutionLease>,
        id: Option<&str>,
        stop: CancellationToken,
    ) -> ContributionResult<Vec<WorkspaceAgentDefinition>> {
        self.source
            .agents(
                coordinates,
                execution,
                id,
                &self.inline.iter().map(|role| role.name.clone()).collect(),
                stop,
            )
            .await
            .map_err(source_error)
    }

    async fn load(
        &self,
        coordinates: &rsi_agent_session_protocol::ExecutionCoordinates,
        execution: Option<&rsi_execution::ExecutionLease>,
        id: Option<&str>,
        stop: CancellationToken,
    ) -> ContributionResult<Vec<Listing>> {
        let mut entries: Vec<_> = self
            .files(coordinates, execution, id, stop)
            .await?
            .into_iter()
            .map(|entry| Listing {
                name: entry.name,
                description: entry.description,
                source: entry.source,
                text: if id.is_some() {
                    entry.text
                } else {
                    String::new()
                },
                available: entry.seed.is_some(),
                model: entry.seed.and_then(|seed| seed.model),
            })
            .collect();
        for role in self.inline.iter() {
            let name = &role.name;
            if id.is_some_and(|id| name != id) || entries.iter().any(|entry| &entry.name == name) {
                // The workspace source already reports reserved names as collisions.
                continue;
            }
            entries.push(Listing {
                name: name.clone(),
                description: format!("Configured {name} agent"),
                source: INLINE_SOURCE.into(),
                text: if id.is_some() {
                    role.persona.clone().unwrap_or_default()
                } else {
                    String::new()
                },
                available: true,
                model: None,
            });
        }
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }
}
#[derive(Debug, Default)]
struct MentionHistory(std::sync::Mutex<std::collections::VecDeque<MentionCursor>>);
#[derive(Debug)]
struct MentionCursor {
    header: std::sync::Weak<SessionHeader>,
    turn: rsi_agent_session_protocol::TurnId,
    accepted: u64,
    through: u64,
    names: Arc<BTreeSet<String>>,
}
impl MentionHistory {
    async fn read(
        &self,
        context: &ContributionContext,
        pending: &[SessionFact],
        cancellation: CancellationToken,
    ) -> ContributionResult<Arc<BTreeSet<String>>> {
        let before_turn = context.accepted_fact_seq.saturating_sub(1);
        let through = pending.last().map_or(
            context.prepared_human_seq.max(before_turn),
            SessionFact::seq,
        );
        let matches = |item: &MentionCursor| {
            item.header.as_ptr() == Arc::as_ptr(&context.header)
                && item.turn == context.turn_id
                && item.accepted == context.accepted_fact_seq
        };
        let (cursor, mut mentions) = {
            let cache = self.0.lock().expect("Agent mention cache");
            match cache.iter().find(|item| matches(item)) {
                Some(item) if item.through <= context.horizon.fact_seq => {
                    if item.through >= through {
                        return Ok(item.names.clone());
                    }
                    (item.through, item.names.clone())
                }
                _ => (before_turn, Arc::default()),
            }
        };
        cancellation
            .run_until_cancelled(context.visit_human_text(cursor, pending, |text| {
                collect_mentions(&mut mentions, text)
            }))
            .await
            .ok_or(ContributionError::Closed)??;

        let mut cache = self.0.lock().expect("Agent mention cache");
        cache.retain(|item| !matches(item));
        if cache.len() == 32 {
            cache.pop_front();
        }
        cache.push_back(MentionCursor {
            header: Arc::downgrade(&context.header),
            turn: context.turn_id.clone(),
            accepted: context.accepted_fact_seq,
            through,
            names: mentions.clone(),
        });
        Ok(mentions)
    }
}
fn collect_mentions(mentions: &mut Arc<BTreeSet<String>>, text: &str) -> ContributionResult<()> {
    for token in rsi_agent_workspace_context::skill_input::at_tokens(text) {
        if !mentions.contains(token.name) {
            if mentions.len() == 4096 {
                return Err(ContributionError::Capacity);
            }
            Arc::make_mut(mentions).insert(token.name.to_owned());
        }
    }
    Ok(())
}
fn descriptor(entry: Listing) -> SessionResourceDescriptor {
    SessionResourceDescriptor {
        id: entry.name.clone(),
        name: entry.name,
        description: entry.description,
        source: entry.source,
        media_type: "text/markdown".into(),
        model_readable: entry.available,
    }
}
#[async_trait]
impl SpawnRoleResolver for Definitions {
    async fn resolve(
        &self,
        coordinates: &rsi_agent_session_protocol::ExecutionCoordinates,
        execution: Option<&rsi_execution::ExecutionLease>,
        reference: &SpawnRoleReference,
        cancellation: CancellationToken,
    ) -> rsi_agent_turn_protocol::Result<SpawnRoleSeed> {
        if reference.provider != "rsi.agents" {
            return Err(TurnError::Invalid(
                "unknown Agent definition provider".into(),
            ));
        }
        if let Some(entry) = self
            .files(coordinates, execution, Some(&reference.name), cancellation)
            .await
            .map_err(|e| match e {
                ContributionError::Capacity => TurnError::Capacity,
                ContributionError::Closed => TurnError::ShuttingDown,
                e => TurnError::Invalid(e.to_string()),
            })?
            .into_iter()
            .next()
        {
            return entry.seed.ok_or_else(|| {
                TurnError::Invalid(format!("{}: {}", entry.source, entry.description))
            });
        }
        let role = self
            .inline
            .iter()
            .find(|role| role.name == reference.name)
            .ok_or_else(|| {
                TurnError::Invalid(format!(
                    "agent '{}' is absent from the current catalog",
                    reference.name
                ))
            })?;
        Ok(SpawnRoleSeed {
            reference: reference.clone(),
            role: role.clone(),
            model: None,
            source: INLINE_SOURCE.into(),
            sha256: role.sha256(),
        })
    }
}
#[async_trait]
impl SessionResourceReader for Definitions {
    async fn read(
        &self,
        _header: &SessionHeader,
        coordinates: &rsi_agent_session_protocol::ExecutionCoordinates,
        execution: Option<&rsi_execution::ExecutionLease>,
        id: Option<&str>,
        cancellation: CancellationToken,
    ) -> ContributionResult<SessionResourceValue> {
        let entries = self.load(coordinates, execution, id, cancellation).await?;
        let value = if id.is_some() {
            let mut entry = entries
                .into_iter()
                .next()
                .ok_or_else(|| error("agent definition was not found"))?;
            let text = if entry.available {
                std::mem::take(&mut entry.text)
            } else {
                format!("{}\n\n{}", entry.description, entry.text)
            };
            SessionResourceValue::Read {
                resource: descriptor(entry),
                text,
            }
        } else {
            SessionResourceValue::List {
                entries: entries.into_iter().map(descriptor).collect(),
            }
        };
        value.validate().map_err(error)?;
        Ok(value)
    }
}
#[async_trait]
impl ToolInstructions for Definitions {
    async fn instructions(
        &self,
        context: &ContributionContext,
        pending: &[SessionFact],
        selected: &[rsi_agent_session_protocol::StepToolName],
        cancellation: CancellationToken,
    ) -> ContributionResult<String> {
        if !["subagent", "subagent_fork"]
            .iter()
            .any(|name| rsi_agent_session_protocol::step_tool_index(selected, name).is_some())
        {
            return Ok(String::new());
        }
        let depth = context.header.agent_path().depth();
        let limit = self
            .subagents
            .as_ref()
            .and_then(|scope| scope.get().ok())
            .and_then(|settings| settings.value["max_depth"].as_u64())
            .unwrap_or(rsi_agent_turn_protocol::SubagentModelPolicy::DEFAULT.max_depth as u64);
        if depth as u64 >= limit {
            return Ok(format!(
                "Delegation depth {depth} has reached the limit of {limit}. Do the work directly without spawning another agent."
            ));
        }
        let entries = match self
            .load(
                context.working_coordinates(),
                context.execution.as_ref(),
                None,
                cancellation.clone(),
            )
            .await
        {
            Ok(entries) => entries,
            Err(error @ (ContributionError::Capacity | ContributionError::Closed)) => {
                return Err(error);
            }
            Err(error) => {
                return Ok(format!(
                    "Agent catalog unavailable: {error}. Fresh spawn must validate its selected definition."
                ));
            }
        };
        if entries.is_empty() {
            return Ok(String::new());
        }
        let mut text = String::from(
            "Available subagents (bounded listing; exact names outside the listing can also resolve):\n",
        );
        let names = if entries.iter().any(|entry| entry.available) {
            Some(self.mentions.read(context, pending, cancellation).await?)
        } else {
            None
        };
        // The catalog is already ordered by name.
        let mut mentions = Vec::new();
        for entry in &entries {
            let available = if entry.available {
                if names
                    .as_ref()
                    .is_some_and(|names| names.contains(&entry.name))
                {
                    mentions.push(&entry.name);
                }
                "available"
            } else {
                "unavailable"
            };
            let _ = writeln!(
                text,
                "- {} ({available}): {}",
                entry.name, entry.description
            );
            if let Some(model) = entry.model.as_ref() {
                let _ = writeln!(
                    text,
                    "  deployment: {}\n  model: {}",
                    model.model.deployment(),
                    model.model.model()
                );
                if let Some(effort) = &model.reasoning_effort {
                    let _ = writeln!(text, "  reasoning effort: {}", effort.as_str());
                }
            }
        }
        text.push_str("\nWhen delegation is allowed, use the exact role name. For a human @name request, delegate the requested work and summarize the result.\n");
        if !mentions.is_empty() {
            let _ = writeln!(
                text,
                "Explicit Agent mentions in this Turn's Human input: {}. Use these roles for the corresponding requested work; do not automatically split one task into multiple tasks.",
                serde_json::to_string(&mentions).map_err(error)?
            );
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    async fn prepare(
        definitions: &Definitions,
        context: &ContributionContext,
        pending: &[SessionFact],
    ) -> ContributionResult<String> {
        offer(
            definitions,
            context,
            pending,
            &[rsi_agent_session_protocol::StepToolName::new("subagent").unwrap()],
        )
        .await
    }

    async fn offer(
        definitions: &Definitions,
        context: &ContributionContext,
        pending: &[SessionFact],
        tools: &[rsi_agent_session_protocol::StepToolName],
    ) -> ContributionResult<String> {
        let output = definitions
            .instructions(context, pending, tools, CancellationToken::new())
            .await?;
        if !output.is_empty() {
            rsi_agent_session_protocol::validate_step_instructions(&[
                rsi_agent_session_protocol::StepInstruction {
                    producer: ContributionId::new("rsi.available-agents").unwrap(),
                    text: output.clone(),
                },
            ])
            .expect("the full supported catalog fits the current instruction budget");
        }
        Ok(output)
    }
    #[derive(Debug)]
    struct CountedSource {
        inner: rsi_agent_workspace_context::LocalWorkspaceContext,
        calls: std::sync::atomic::AtomicUsize,
        fault: std::sync::Mutex<Option<rsi_agent_workspace_context::WorkspaceContextError>>,
    }
    #[async_trait]
    impl WorkspaceContext for CountedSource {
        async fn agents(
            &self,
            coordinates: &rsi_agent_session_protocol::ExecutionCoordinates,
            execution: Option<&rsi_execution::ExecutionLease>,
            id: Option<&str>,
            reserved: &BTreeSet<String>,
            cancellation: CancellationToken,
        ) -> Result<Vec<WorkspaceAgentDefinition>, rsi_agent_workspace_context::WorkspaceContextError>
        {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(error) = self.fault.lock().unwrap().clone() {
                return Err(error);
            }
            self.inner
                .agents(coordinates, execution, id, reserved, cancellation)
                .await
        }
        async fn skills(
            &self,
            coordinates: &rsi_agent_session_protocol::ExecutionCoordinates,
            execution: Option<&rsi_execution::ExecutionLease>,
            id: Option<&str>,
            audience: rsi_agent_workspace_context::SkillAudience,
            cancellation: CancellationToken,
        ) -> Result<SessionResourceValue, rsi_agent_workspace_context::WorkspaceContextError>
        {
            self.inner
                .skills(coordinates, execution, id, audience, cancellation)
                .await
        }
        async fn snapshot(
            &self,
            coordinates: &rsi_agent_session_protocol::ExecutionCoordinates,
            execution: Option<&rsi_execution::ExecutionLease>,
            requests: &rsi_agent_workspace_context::WorkspaceSkillRequests,
        ) -> Result<
            rsi_agent_workspace_context::WorkspaceContextSnapshot,
            rsi_agent_workspace_context::WorkspaceContextError,
        > {
            self.inner.snapshot(coordinates, execution, requests).await
        }
    }
    #[derive(Debug, Default)]
    struct MentionFacts(
        std::sync::Mutex<Vec<u64>>,
        Vec<Arc<rsi_agent_session_protocol::SessionFact>>,
    );
    #[async_trait]
    impl rsi_agent_composition_protocol::ContributionFactReader for MentionFacts {
        async fn read(
            &self,
            after: u64,
            _: usize,
        ) -> ContributionResult<rsi_agent_composition_protocol::ContributionFactPage> {
            self.0.lock().unwrap().push(after);
            Ok(rsi_agent_composition_protocol::ContributionFactPage {
                facts: self
                    .1
                    .iter()
                    .filter(|fact| fact.seq() == after + 1)
                    .cloned()
                    .collect(),
                through_seq: after + 1,
            })
        }
    }
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One ordered history proves cursor reuse across catalog edits and retirement.
    async fn mention_history_only_reads_the_suffix_and_rechecks_current_catalog() {
        use rsi_agent_session_protocol::{AgentPresetId, FrozenAgentSettings, StepId, TurnId};
        let temporary = tempfile::tempdir().unwrap();
        let header = SessionHeader::new_local(
            SessionId::new("mentions").unwrap(),
            1,
            temporary.path().to_str().unwrap(),
            AgentPresetId::new("standard").unwrap(),
            FrozenAgentSettings::new(
                "standard",
                "instructions",
                rsi_ai_protocol::ModelRef::new("route", "model").unwrap(),
                serde_json::from_value(json!("workspace-write")).unwrap(),
                false,
            )
            .unwrap(),
        )
        .unwrap();
        let definitions = Definitions {
            source: Arc::new(
                rsi_agent_workspace_context::LocalWorkspaceContext::new(
                    rsi_agent_workspace_context::WorkspaceContextConfig::default(),
                )
                .unwrap(),
            ),
            inline: Arc::default(),
            subagents: None,
            mentions: MentionHistory::default(),
        };
        let fact = rsi_agent_session_protocol::SessionFact::new(
            1,
            1,
            rsi_agent_session_protocol::SessionFactBody::TurnAccepted {
                turn_id: TurnId::new("turn").unwrap(),
                text: "@review and @later".into(),
                model: None,
                reasoning_effort: None,
                sandbox: serde_json::from_value(json!("workspace-write")).unwrap(),
                require_approval: false,
            },
        )
        .unwrap();
        let facts = Arc::new(MentionFacts(
            std::sync::Mutex::default(),
            vec![Arc::new(fact)],
        ));
        let mut context = ContributionContext {
            working_directory: None,
            execution: None,
            header: Arc::new(header),
            turn_id: TurnId::new("turn").unwrap(),
            accepted_fact_seq: 1,
            prepared_human_seq: 0,
            step_id: StepId::new("step").unwrap(),
            horizon: rsi_agent_composition_protocol::ContributionHorizon {
                fact_seq: 2,
                control_seq: 0,
            },
            domains: Arc::new([]),
            facts: facts.clone(),
        };
        let root = temporary.path().join(".agents/agents");
        std::fs::create_dir_all(&root).unwrap();
        let review = root.join("review.md");
        let later = root.join("later.md");
        std::fs::write(
            &review,
            "---\ndescription: first review description\n---\nPersona",
        )
        .unwrap();
        let initial = std::slice::from_ref(facts.1[0].as_ref());
        let output = prepare(&definitions, &context, initial).await.unwrap();
        assert!(output.contains("Human input: [\"review\"]"));
        assert!(
            facts.0.lock().unwrap().is_empty(),
            "current inputs need no I/O"
        );
        context.prepared_human_seq = 1;
        for horizon in [3, 3, 4, 2] {
            context.horizon.fact_seq = horizon;
            let output = prepare(&definitions, &context, &[]).await.unwrap();
            assert!(output.contains("first review description"));
            assert!(output.contains("Human input: [\"review\"]"));
            assert_eq!(
                *definitions.mentions.0.lock().unwrap().back().unwrap().names,
                BTreeSet::from(["later".into(), "review".into()])
            );
            let cached = definitions
                .mentions
                .0
                .lock()
                .unwrap()
                .back()
                .unwrap()
                .names
                .clone();
            let repeated = definitions
                .mentions
                .read(&context, &[], CancellationToken::new())
                .await
                .unwrap();
            assert!(Arc::ptr_eq(&cached, &repeated));
        }
        assert!(
            facts.0.lock().unwrap().is_empty(),
            "the same input cut needs no reread"
        );
        context.horizon.fact_seq = 5;
        let steer = SessionFact::new(
            5,
            5,
            rsi_agent_session_protocol::SessionFactBody::InputMessageClaimed {
                turn_id: context.turn_id.clone(),
                step_id: context.step_id.clone(),
                source: rsi_agent_session_protocol::InputMessageSource::Human {
                    message_id: rsi_agent_session_protocol::MessageId::new("steer").unwrap(),
                    attribution: None,
                },
                content: vec![rsi_agent_session_protocol::AgentMessageContent::Text {
                    text: "@new".into(),
                }],
            },
        )
        .unwrap();
        let advanced = definitions
            .mentions
            .read(&context, &[steer], CancellationToken::new())
            .await
            .unwrap();
        assert!(advanced.contains("new"));
        context.horizon.fact_seq = 2;
        let rewound = definitions
            .mentions
            .read(&context, &[], CancellationToken::new())
            .await
            .unwrap();
        assert!(!rewound.contains("new"));
        assert_eq!(
            *facts.0.lock().unwrap(),
            [0],
            "only rewinding past an input needs a read"
        );
        let previous_header = Arc::downgrade(&context.header);
        context.header = Arc::new((*context.header).clone());
        assert!(previous_header.upgrade().is_none());
        let rescanned = definitions
            .mentions
            .read(&context, &[], CancellationToken::new())
            .await
            .unwrap();
        assert!(rescanned.contains("review"));
        assert_eq!(*facts.0.lock().unwrap(), [0, 0]);
        std::fs::write(
            &review,
            "---\ndescription: changed review description\n---\nPersona",
        )
        .unwrap();
        std::fs::write(
            &later,
            "---\ndescription: newly available role\n---\nPersona",
        )
        .unwrap();
        let output = prepare(&definitions, &context, &[]).await.unwrap();
        assert!(output.contains("changed review description"));
        assert!(!output.contains("first review description"));
        assert!(output.contains("Human input: [\"later\",\"review\"]"));
        std::fs::remove_file(&review).unwrap();
        let output = prepare(&definitions, &context, &[]).await.unwrap();
        assert!(!output.contains("review description"));
        assert!(output.contains("Human input: [\"later\"]"));
        std::fs::remove_file(&later).unwrap();
        let output = prepare(&definitions, &context, &[]).await.unwrap();
        assert!(output.is_empty());
        definitions.mentions.0.lock().unwrap().clear();
        facts.0.lock().unwrap().clear();
        prepare(&definitions, &context, &[]).await.unwrap();
        assert!(definitions.mentions.0.lock().unwrap().is_empty());
        assert!(facts.0.lock().unwrap().is_empty());
        std::fs::write(&review, "---\ndescription: restored\n---\nPersona").unwrap();
        let restored = prepare(&definitions, &context, &[]).await.unwrap();
        assert!(restored.contains("Human input: [\"review\"]"));
        assert_eq!(*facts.0.lock().unwrap(), [0]);
        for index in 0..40 {
            context.turn_id = TurnId::new(format!("turn-{index}")).unwrap();
            prepare(&definitions, &context, &[]).await.unwrap();
        }
        assert_eq!(definitions.mentions.0.lock().unwrap().len(), 32);
    }
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One isolated catalog checks listing, typed failures and collision-body exclusion.
    async fn file_prefix_and_inline_roles_coexist_and_hidden_collisions_fail_closed() {
        use rsi_agent_session_protocol::{AgentPresetId, FrozenAgentSettings};
        use rsi_agent_workspace_context::{LocalWorkspaceContext, WorkspaceContextConfig};
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join(".agents/agents");
        std::fs::create_dir_all(&root).unwrap();
        let maximum_description = "\"".repeat(1024);
        let maximum_model = json!({
            "deployment": "\\".repeat(rsi_ai_protocol::MAX_ID_BYTES),
            "model": "\"".repeat(rsi_ai_protocol::MAX_ID_BYTES),
        });
        for index in 0..33 {
            std::fs::write(
                root.join(format!("role-{index:02}.md")),
                format!(
                    "---\n{}\n---\nPersona",
                    json!({
                        "description": maximum_description,
                        "model": maximum_model,
                        "reasoning_effort": "r".repeat(rsi_ai_protocol::MAX_REASONING_EFFORT_BYTES),
                    })
                ),
            )
            .unwrap();
        }
        let header = SessionHeader::new_local(
            SessionId::new("catalog").unwrap(),
            1,
            std::fs::canonicalize(temporary.path())
                .unwrap()
                .to_str()
                .unwrap(),
            AgentPresetId::new("standard").unwrap(),
            FrozenAgentSettings::new(
                "standard",
                "instructions",
                rsi_ai_protocol::ModelRef::new("route", "model").unwrap(),
                serde_json::from_value(json!("workspace-write")).unwrap(),
                false,
            )
            .unwrap(),
        )
        .unwrap();
        let source = Arc::new(CountedSource {
            inner: LocalWorkspaceContext::new(WorkspaceContextConfig::default()).unwrap(),
            calls: std::sync::atomic::AtomicUsize::new(0),
            fault: std::sync::Mutex::new(None),
        });
        let definitions = Definitions {
            subagents: None,
            mentions: MentionHistory::default(),
            source: source.clone(),
            inline: (0..32)
                .map(|index| DelegationRole {
                    name: format!("inline-{index}"),
                    persona: Some(format!("private persona {index}")),
                    allow: None,
                    deny: BTreeSet::new(),
                })
                .collect(),
        };
        let entries = definitions
            .load(header.coordinates(), None, None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(entries.len(), 64);
        assert_eq!(source.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(entries.iter().all(|entry| entry.available));
        assert!(
            entries.iter().all(|entry| entry.text.is_empty()),
            "listings need no persona"
        );
        let preview = definitions
            .read(
                &header,
                header.coordinates(),
                None,
                Some("inline-2"),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let SessionResourceValue::Read { resource, text } = preview else {
            panic!("exact inline preview")
        };
        assert!(resource.model_readable);
        assert_eq!(text, "private persona 2");
        let reference = SpawnRoleReference {
            provider: "rsi.agents".into(),
            name: resource.name,
        };
        let seed = definitions
            .resolve(
                header.coordinates(),
                None,
                &reference,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(seed.reference, reference);
        assert_eq!(seed.role, definitions.inline[2]);
        assert_eq!(
            seed.sha256,
            format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&seed.role).unwrap())
            )
        );
        seed.validate().unwrap();
        let context = ContributionContext {
            working_directory: None,
            execution: None,
            header: Arc::new(header.clone()),
            turn_id: rsi_agent_session_protocol::TurnId::new("turn").unwrap(),
            accepted_fact_seq: 1,
            prepared_human_seq: 0,
            step_id: rsi_agent_session_protocol::StepId::new("step").unwrap(),
            horizon: rsi_agent_composition_protocol::ContributionHorizon {
                fact_seq: 1,
                control_seq: 0,
            },
            domains: Arc::new([]),
            facts: Arc::new(MentionFacts::default()),
        };
        let before = source.calls.load(std::sync::atomic::Ordering::SeqCst);
        let restricted = offer(
            &definitions,
            &context,
            &[],
            &[rsi_agent_session_protocol::StepToolName::new("read").unwrap()],
        )
        .await
        .unwrap();
        assert!(restricted.is_empty());
        assert_eq!(
            source.calls.load(std::sync::atomic::Ordering::SeqCst),
            before
        );
        let fork = offer(
            &definitions,
            &context,
            &[],
            &[rsi_agent_session_protocol::StepToolName::new("subagent_fork").unwrap()],
        )
        .await
        .unwrap();
        assert!(fork.contains("inline-0"));
        assert!(!fork.contains("with subagent or"));
        for fault in [
            rsi_agent_workspace_context::WorkspaceContextError::Capacity,
            rsi_agent_workspace_context::WorkspaceContextError::Closed,
            rsi_agent_workspace_context::WorkspaceContextError::Invalid(
                "invalid observation".into(),
            ),
            rsi_agent_workspace_context::WorkspaceContextError::Failed("source unavailable".into()),
        ] {
            *source.fault.lock().unwrap() = Some(fault.clone());
            let result = prepare(&definitions, &context, &[]).await;
            let spawn = definitions
                .resolve(
                    header.coordinates(),
                    None,
                    &SpawnRoleReference {
                        provider: "rsi.agents".into(),
                        name: "role-00".into(),
                    },
                    CancellationToken::new(),
                )
                .await;
            if fault == WorkspaceContextError::Capacity {
                assert_eq!(result.unwrap_err(), ContributionError::Capacity);
                assert!(matches!(spawn, Err(TurnError::Capacity)));
            } else if fault == WorkspaceContextError::Closed {
                assert_eq!(result.unwrap_err(), ContributionError::Closed);
                assert!(matches!(spawn, Err(TurnError::ShuttingDown)));
            } else {
                let output = result.unwrap();
                assert!(output.starts_with("Agent catalog unavailable:"));
                assert!(!output.contains("Available subagents"));
                assert!(matches!(spawn, Err(TurnError::Invalid(_))));
            }
        }
        *source.fault.lock().unwrap() = None;
        let output = prepare(&definitions, &context, &[]).await.unwrap();
        assert!(output.contains("Available subagents"));
        assert!(!output.contains("Agent catalog unavailable:"));
        assert_eq!(output.matches(&maximum_description).count(), 32);
        std::fs::write(root.join("role-32.md"), "not YAML frontmatter").unwrap();
        let collision = Definitions {
            subagents: None,
            mentions: MentionHistory::default(),
            source: definitions.source,
            inline: [DelegationRole {
                name: "role-32".into(),
                persona: None,
                allow: None,
                deny: BTreeSet::new(),
            }]
            .into(),
        };
        let entries = collision
            .load(header.coordinates(), None, None, CancellationToken::new())
            .await
            .unwrap();
        let entry = entries
            .iter()
            .find(|entry| entry.name == "role-32")
            .unwrap();
        assert!(!entry.available);
        assert!(entry.description.contains("conflicts"));
        assert!(
            entry.text.is_empty(),
            "the conflicting body must not be read"
        );
        assert!(
            collision
                .resolve(
                    header.coordinates(),
                    None,
                    &SpawnRoleReference {
                        provider: "rsi.agents".into(),
                        name: "role-32".into()
                    },
                    CancellationToken::new()
                )
                .await
                .is_err()
        );
    }
}
