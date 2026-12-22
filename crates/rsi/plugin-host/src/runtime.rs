//! Supervised `rsi.extension.transport` v3 host activation and `RequestToolSource` bridge.

use crate::{
    PluginHostConfig, RuntimePackageBinding,
    drain::{CapturedStepView, CounterGuard, HostGeneration},
    http_ingress::{HostReverseRouter, PluginBodyStore, PluginRouteAccess, PluginWsHub},
};
use async_trait::async_trait;
use rsi_agent_composition_protocol::{
    AgentCompositionError, NamedPromptSection, RequestCallbacks, RequestInputContext,
    RequestToolCatalog, RequestToolSource,
};
use rsi_agent_session_protocol::{
    AgentPresetId, ContributionId, InputClaimRef, ModelSelection, PreparedInput, SessionHeader,
    StepInputDecision,
};
use rsi_agent_turn_protocol::AgentCallerAuthority;
use rsi_extension::{
    Connection, EXTENSION_PROTOCOL_VERSION, RequestFailure, verify_handshake_reply,
};
use rsi_meta::MetaError;
use rsi_node_runtime::NodeRuntime;
use rsi_packages::{ExportKind, PackageLease, PackageStore};
use rsi_plugin_receipts::ColdReceiptStore;
use rsi_process::{DuplexProcess, DuplexProcessSpec};
use rsi_sandbox::{ProcessRequest, ProcessStdio, Sandbox, SandboxMode};
use rsi_tools_protocol::{
    ColdToolReceiptSink, PendingToolApproval, ToolCatalogProvider, ToolContent, ToolContextMessage,
    ToolDecision, ToolDefinition, ToolError, ToolExecution, ToolExecutor, ToolGate, ToolInvocation,
    ToolMiddleware, ToolOutputDeclaration, ToolRegistration, ToolResult, ToolResultIdentity,
    ToolRunPolicy,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ActivateReply {
    #[serde(default)]
    routes: BTreeMap<String, PluginRouteAccess>,
    #[serde(default)]
    authenticated_prefixes: Vec<String>,
}

/// Active resources started by [`activate_host_generation`].
#[derive(Debug)]
pub(crate) struct ActivatedPluginHost {
    pub generation: Arc<HostGeneration>,
    pub runtime_digest: String,
    pub body_store: Arc<PluginBodyStore>,
    pub ws_hub: Arc<PluginWsHub>,
    pub reverse_router: Arc<HostReverseRouter>,
    pub routes: BTreeMap<String, PluginRouteAccess>,
    pub authenticated_prefixes: Vec<String>,
    pub cold_store: Arc<ColdReceiptStore>,
}

fn meta_err(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}

#[derive(Debug)]
struct RuntimeLaunchPlan {
    generation_id: String,
    runtime_digest: String,
    cwd: PathBuf,
    arguments: Vec<String>,
    leases: Vec<Arc<PackageLease>>,
    descriptor: Value,
}

fn resolve_runtime_binding_blocking(
    packages_root: &Path,
    binding: &RuntimePackageBinding,
) -> Result<RuntimeLaunchPlan, MetaError> {
    let mut entropy = [0_u8; 8];
    getrandom::fill(&mut entropy).map_err(meta_err)?;
    let store = PackageStore::open(packages_root).map_err(meta_err)?;
    let resolution = store.resolution().map_err(meta_err)?;

    let selected = resolution.packages.get(&binding.package).ok_or_else(|| {
        meta_err(format!(
            "enabled runtime package `{}` is not installed",
            binding.package
        ))
    })?;
    let runtime_digest = selected.digest.clone();
    let generation_id = format!("{}-{}", &runtime_digest[..16], hex::encode(entropy));

    let lease = Arc::new(store.acquire(&binding.package).map_err(meta_err)?);
    if lease.digest() != runtime_digest {
        return Err(meta_err(format!(
            "runtime package `{}` changed concurrently during resolution",
            binding.package
        )));
    }
    let manifest = lease.manifest();
    let process_export = manifest
        .exports
        .get(&binding.process_export)
        .ok_or_else(|| {
            meta_err(format!(
                "runtime package `{}` is missing process export `{}`",
                binding.package, binding.process_export
            ))
        })?;
    if process_export.kind != ExportKind::ProcessExtension {
        return Err(meta_err(format!(
            "export `{}` on package `{}` is not a process_extension",
            binding.process_export, binding.package
        )));
    }

    let resolved = store
        .process_extension(
            &binding.package,
            &runtime_digest,
            &binding.process_export,
            &generation_id,
        )
        .map_err(meta_err)?;

    let mut exported_paths = serde_json::Map::new();
    for (exp_name, exp) in &manifest.exports {
        let resolved_path = if exp.kind == ExportKind::PayloadTree {
            lease
                .payload(exp_name)
                .map_err(meta_err)?
                .path()
                .to_path_buf()
        } else {
            lease.export(exp_name, exp.kind).map_err(meta_err)?
        };
        exported_paths.insert(exp_name.clone(), json!(resolved_path));
    }

    let descriptor = json!({
        "name": binding.package,
        "version": manifest.version,
        "digest": runtime_digest,
        "process_export": binding.process_export,
        "exports": exported_paths,
    });

    Ok(RuntimeLaunchPlan {
        generation_id,
        runtime_digest,
        cwd: resolved.cwd,
        arguments: resolved.arguments,
        leases: vec![resolved.package, lease],
        descriptor,
    })
}

#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
pub(crate) async fn activate_host_generation(
    state_root: &Path,
    packages_root: &Path,
    config: &PluginHostConfig,
    binding: &RuntimePackageBinding,
    node: &NodeRuntime,
    sandbox: &Arc<dyn Sandbox>,
    duplex: &Arc<dyn DuplexProcess>,
    credentials: Option<Arc<dyn rsi_credentials_protocol::CredentialsResolve>>,
    authorized_credentials: std::collections::BTreeSet<rsi_credentials_protocol::CredentialRef>,
) -> Result<ActivatedPluginHost, MetaError> {
    let cold_store =
        Arc::new(ColdReceiptStore::new(state_root, &config.host_id).map_err(meta_err)?);
    let pkg_root = packages_root.to_path_buf();
    let binding_clone = binding.clone();
    let plan = tokio::task::spawn_blocking(move || {
        resolve_runtime_binding_blocking(&pkg_root, &binding_clone)
    })
    .await
    .map_err(meta_err)??;

    let confined = sandbox
        .confine(ProcessRequest {
            stdio: ProcessStdio::Pipes,
            mode: SandboxMode::DangerFullAccess,
            program: node.executable().to_path_buf(),
            arguments: plan.arguments,
            cwd: plan.cwd.clone(),
            workspace: plan.cwd,
        })
        .await
        .map_err(meta_err)?;

    let process = duplex
        .spawn(DuplexProcessSpec {
            process: rsi_process::NativeLaunch {
                plan: confined,
                environment: node
                    .environment()
                    .iter()
                    .map(|(k, v)| (std::ffi::OsString::from(k), std::ffi::OsString::from(v)))
                    .collect(),
            },
            stdout_buffer_bytes: 64 * 1024,
            stderr_max_bytes: 64 * 1024,
            termination_grace_ms: 1_000,
        })
        .await
        .map_err(meta_err)?;

    let body_store = Arc::new(PluginBodyStore::default());
    let ws_hub = Arc::new(PluginWsHub::default());
    let reverse_router = Arc::new(HostReverseRouter::with_credentials(
        Arc::clone(&body_store),
        Arc::clone(&ws_hub),
        credentials,
        authorized_credentials,
    ));
    let connection = Arc::new(
        Connection::new(process, plan.generation_id.clone(), reverse_router.clone())
            .map_err(meta_err)?,
    );

    let hello = match tokio::time::timeout(
        Duration::from_secs(10),
        connection.request(
            "extension.hello",
            json!({ "protocol": EXTENSION_PROTOCOL_VERSION }),
            CancellationToken::new(),
        ),
    )
    .await
    {
        Ok(Ok(reply)) => reply,
        Ok(Err(err)) => {
            let _ = connection.shutdown().await;
            return Err(meta_err(err));
        }
        Err(_) => {
            let _ = connection.shutdown().await;
            return Err(meta_err("plugin host handshake timed out"));
        }
    };
    if let Err(err) = verify_handshake_reply(&hello) {
        let _ = connection.shutdown().await;
        return Err(meta_err(err));
    }
    connection.start_watchdog();

    let activate_reply = match tokio::time::timeout(
        Duration::from_secs(10),
        connection.request(
            "plugin_host.activate",
            json!({
                "host_id": config.host_id,
                "generation": plan.generation_id,
                "runtime": plan.descriptor,
                "process_config": binding.process_config,
                "admitted_public_routes": config.admitted_public_routes,
                "admitted_authenticated_prefixes": config.admitted_authenticated_prefixes,
            }),
            CancellationToken::new(),
        ),
    )
    .await
    {
        Ok(Ok(val)) => val,
        Ok(Err(err)) => {
            let _ = connection.shutdown().await;
            return Err(meta_err(err));
        }
        Err(_) => {
            let _ = connection.shutdown().await;
            return Err(meta_err("plugin_host.activate timed out"));
        }
    };

    let parsed: ActivateReply = if activate_reply.is_null() {
        ActivateReply {
            routes: BTreeMap::new(),
            authenticated_prefixes: Vec::new(),
        }
    } else {
        match serde_json::from_value(activate_reply) {
            Ok(parsed) => parsed,
            Err(err) => {
                let _ = connection.shutdown().await;
                return Err(meta_err(format!(
                    "invalid plugin_host.activate reply: {err}"
                )));
            }
        }
    };

    let generation = HostGeneration::new(plan.generation_id, connection, 1, plan.leases);

    Ok(ActivatedPluginHost {
        generation,
        runtime_digest: plan.runtime_digest,
        body_store,
        ws_hub,
        reverse_router,
        routes: parsed.routes,
        authenticated_prefixes: parsed.authenticated_prefixes,
        cold_store,
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CapturedToolDescriptor {
    registration: String,
    name: String,
    description: String,
    parameters: Value,
    #[serde(default)]
    parallel_safe: bool,
    #[serde(default = "default_deadline_ms")]
    deadline_ms: u64,
}

const fn default_deadline_ms() -> u64 {
    60_000
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CapturedPromptSectionWire {
    producer: String,
    name: String,
    #[serde(default)]
    order: f64,
    content: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)]
struct CaptureViewReply {
    #[serde(default)]
    tools: Vec<CapturedToolDescriptor>,
    #[serde(default)]
    instructions: String,
    #[serde(default)]
    prompt_sections: Vec<CapturedPromptSectionWire>,
    #[serde(default)]
    merge_prompt_sections: bool,
    #[serde(default)]
    middleware: bool,
    #[serde(default)]
    middleware_applies_to_application_tools: bool,
    #[serde(default)]
    has_turn_stopping: bool,
}

/// Request-scoped tool, prompt, and middleware source backed by an active [`HostGeneration`].
#[derive(Debug)]
pub struct PluginHostRequestToolSource {
    config: PluginHostConfig,
    generation: Arc<HostGeneration>,
    cold_store: Arc<ColdReceiptStore>,
    catalogs: Arc<dyn ToolCatalogProvider>,
    view_seq: AtomicU64,
}

impl PluginHostRequestToolSource {
    /// Constructs a `RequestToolSource` bound to `generation` and `cold_store`.
    #[must_use]
    pub fn new(
        config: PluginHostConfig,
        generation: Arc<HostGeneration>,
        cold_store: Arc<ColdReceiptStore>,
        catalogs: Arc<dyn ToolCatalogProvider>,
    ) -> Self {
        Self {
            config,
            generation,
            cold_store,
            catalogs,
            view_seq: AtomicU64::new(1),
        }
    }
}

#[async_trait]
#[allow(clippy::too_many_lines)]
impl RequestToolSource for PluginHostRequestToolSource {
    fn replaced_preset_tools(&self, preset: &AgentPresetId) -> Option<Arc<BTreeSet<String>>> {
        if self.config.replace_preset_tools.is_empty() {
            return None;
        }
        if let Some(allowed) = &self.config.replace_tools_in_presets
            && !allowed.contains(preset.as_str())
        {
            return None;
        }
        Some(Arc::new(self.config.replace_preset_tools.clone()))
    }

    async fn capture(
        &self,
        header: &SessionHeader,
        selection: &ModelSelection,
        reserved: &BTreeSet<String>,
        stop: CancellationToken,
    ) -> rsi_agent_composition_protocol::Result<RequestToolCatalog> {
        let seq = self.view_seq.fetch_add(1, Ordering::Relaxed);
        let view_id = format!("view-{}-{seq}", self.generation.id());
        let captured_view = self
            .generation
            .capture_step_view(&view_id, CancellationToken::new())
            .map_err(|e| AgentCompositionError::InvalidInput(e.to_string()))?;

        let raw = {
            let _call = self
                .generation
                .enter_call_for_captured_view()
                .map_err(|e| AgentCompositionError::InvalidInput(e.to_string()))?;
            self.generation
                .peer()
                .request(
                    "plugin_host.capture_view",
                    json!({
                        "view_id": view_id,
                        "session_id": header.session_id(),
                        "preset_id": header.agent_preset_id(),
                        "model": selection,
                        "reserved_tools": reserved,
                    }),
                    stop,
                )
                .await
                .map_err(|e| {
                    captured_view.release();
                    AgentCompositionError::InvalidInput(e.to_string())
                })?
        };

        let reply: CaptureViewReply = serde_json::from_value(raw).map_err(|e| {
            captured_view.release();
            AgentCompositionError::InvalidInput(format!("invalid capture_view reply: {e}"))
        })?;

        let stage = self
            .catalogs
            .begin_stage()
            .map_err(|e| AgentCompositionError::InvalidInput(e.to_string()))?;
        let mut leases = Vec::with_capacity(reply.tools.len());
        let mut registrations = BTreeMap::new();
        let mut parallel_safe_regs = BTreeSet::new();
        let recorded_receipts: Arc<
            std::sync::Mutex<BTreeMap<ToolResultIdentity, (String, String)>>,
        > = Arc::default();
        for tool in reply.tools {
            if reserved.contains(&tool.name) {
                continue;
            }
            let definition = ToolDefinition::new(&tool.name, &tool.description, tool.parameters)
                .map_err(|e| {
                    captured_view.release();
                    AgentCompositionError::InvalidInput(e.to_string())
                })?;
            let sink = self
                .cold_store
                .registration_sink(&tool.registration)
                .map_err(|e| {
                    captured_view.release();
                    AgentCompositionError::InvalidInput(e.to_string())
                })?;
            let executor = Arc::new(PluginCapturedToolExecutor {
                view: captured_view.clone(),
                name: tool.name.clone(),
                registration: tool.registration.clone(),
                cold_sink: sink,
                recorded_receipts: Arc::clone(&recorded_receipts),
            });
            let lease = stage
                .registrar()
                .register(ToolRegistration {
                    definition,
                    output: None,
                    run_policy: ToolRunPolicy::execution(Duration::from_millis(
                        tool.deadline_ms.max(100),
                    )),
                    executor,
                })
                .map_err(|e| {
                    captured_view.release();
                    AgentCompositionError::InvalidInput(e.to_string())
                })?;
            leases.push(lease);
            if tool.parallel_safe {
                parallel_safe_regs.insert(tool.registration.clone());
            }
            registrations.insert(tool.name, tool.registration);
        }
        let inner_runtime = stage.seal().map_err(|e| {
            captured_view.release();
            AgentCompositionError::InvalidInput(e.to_string())
        })?;
        drop(leases);
        let runtime: Arc<dyn rsi_tools_protocol::ToolRuntime> = Arc::new(ReceiptReleasingRuntime {
            inner: inner_runtime,
            cold_store: Arc::clone(&self.cold_store),
            recorded_receipts,
        });

        let mut named_sections = Vec::with_capacity(reply.prompt_sections.len());
        for sec in reply.prompt_sections {
            if !sec.order.is_finite() {
                captured_view.release();
                return Err(AgentCompositionError::InvalidInput(
                    "prompt section order must be finite".into(),
                ));
            }
            let producer = ContributionId::new(&sec.producer).map_err(|e| {
                captured_view.release();
                AgentCompositionError::InvalidInput(e.to_string())
            })?;
            named_sections.push(NamedPromptSection {
                producer,
                name: sec.name,
                order: sec.order,
                text: sec.content,
            });
        }

        let middleware: Option<Arc<dyn ToolMiddleware>> = reply.middleware.then(|| {
            Arc::new(PluginHostMiddleware {
                view: captured_view.clone(),
                cold_store: Arc::clone(&self.cold_store),
                registrations: registrations.clone(),
            }) as Arc<dyn ToolMiddleware>
        });

        let callbacks: Arc<dyn RequestCallbacks> = Arc::new(PluginHostCallbacks {
            view: captured_view,
            session_id: header.session_id().as_str().to_owned(),
            named_sections,
            merge_prompt_sections: reply.merge_prompt_sections,
            middleware_applies_to_application_tools: reply.middleware_applies_to_application_tools,
            parallel_safe_regs,
            has_turn_stopping: reply.has_turn_stopping,
        });

        Ok(RequestToolCatalog {
            generation: self.generation.id().to_owned(),
            registrations,
            runtime,
            instructions: reply.instructions,
            callbacks: Some(callbacks),
            middleware,
        })
    }
}

#[derive(Debug)]
struct ReceiptReleasingRuntime {
    inner: Arc<dyn rsi_tools_protocol::ToolRuntime>,
    cold_store: Arc<ColdReceiptStore>,
    recorded_receipts: Arc<std::sync::Mutex<BTreeMap<ToolResultIdentity, (String, String)>>>,
}

#[async_trait]
impl rsi_tools_protocol::ToolRuntime for ReceiptReleasingRuntime {
    fn registration_owner(&self, name: &str) -> Option<&str> {
        self.inner.registration_owner(name)
    }
    fn visit_definitions(&self, visitor: &mut dyn FnMut(&ToolDefinition)) {
        self.inner.visit_definitions(visitor);
    }
    fn definition(&self, name: &str) -> Option<ToolDefinition> {
        self.inner.definition(name)
    }
    fn scheduling(&self, name: &str) -> Option<rsi_tools_protocol::ToolScheduling> {
        self.inner.scheduling(name)
    }
    fn program_role(&self, name: &str) -> Option<rsi_tools_protocol::ToolProgramRole> {
        self.inner.program_role(name)
    }
    fn program_roles(&self) -> BTreeMap<String, rsi_tools_protocol::ToolProgramRole> {
        self.inner.program_roles()
    }
    fn prepare(
        &self,
        invocation: ToolInvocation,
    ) -> rsi_tools_protocol::Result<Box<dyn rsi_tools_protocol::PreparedToolCall>> {
        self.inner.prepare(invocation)
    }
    fn query(
        &self,
        identity: &ToolResultIdentity,
    ) -> rsi_tools_protocol::Result<rsi_tools_protocol::RetainedToolResult> {
        self.inner.query(identity)
    }
    async fn wait(
        &self,
        identity: &ToolResultIdentity,
        cancellation: CancellationToken,
    ) -> rsi_tools_protocol::Result<rsi_tools_protocol::RetainedToolResult> {
        self.inner.wait(identity, cancellation).await
    }
    fn commit(&self, identity: &ToolResultIdentity) -> rsi_tools_protocol::Result<()> {
        self.inner.commit(identity)?;
        if let Some((session_id, effect_id)) = self
            .recorded_receipts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(identity)
        {
            self.cold_store.remove_blocking(&session_id, &effect_id);
        }
        Ok(())
    }
}

#[derive(Debug)]
struct PluginCapturedToolExecutor {
    view: CapturedStepView,
    name: String,
    registration: String,
    cold_sink: Arc<dyn ColdToolReceiptSink>,
    recorded_receipts: Arc<std::sync::Mutex<BTreeMap<ToolResultIdentity, (String, String)>>>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum WireToolOutcome {
    Structured {
        structured_content: Value,
        #[serde(default)]
        content: Vec<ToolContent>,
        #[serde(default)]
        is_error: bool,
    },
    Plain(Value),
}

#[async_trait]
impl ToolExecutor for PluginCapturedToolExecutor {
    async fn execute(
        &self,
        arguments: Value,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let caller = execution.extension::<AgentCallerAuthority>();
        let call_info = caller.and_then(|c| {
            let eff = c.tool_effect_id()?;
            let id = c.tool_identity()?;
            Some((
                c.session_id().as_str().to_owned(),
                eff.as_str().to_owned(),
                id.clone(),
            ))
        });

        let raw = self
            .view
            .invoke_tool(
                &self.registration,
                arguments.clone(),
                execution.cancellation,
            )
            .await
            .map_err(|failure| match failure {
                RequestFailure::NotDispatched(rsi_extension::Error::Cancelled) => {
                    ToolError::Cancelled
                }
                RequestFailure::NotDispatched(rsi_extension::Error::Capacity) => {
                    ToolError::Capacity
                }
                RequestFailure::NotDispatched(err) => ToolError::Execution(err.to_string()),
                RequestFailure::MayHaveExecuted(_) => ToolError::OutcomeUnknown,
            })?;

        let result = match serde_json::from_value::<WireToolOutcome>(raw) {
            Ok(WireToolOutcome::Structured {
                structured_content,
                content,
                is_error,
            }) => {
                let items = if content.is_empty() {
                    vec![ToolContent::Text {
                        text: structured_content.to_string(),
                    }]
                } else {
                    content
                };
                ToolResult::new(structured_content, items, is_error)?
            }
            Ok(WireToolOutcome::Plain(val)) => ToolResult::new(
                val.clone(),
                vec![ToolContent::Text {
                    text: val.to_string(),
                }],
                false,
            )?,
            Err(err) => {
                return Err(ToolError::Execution(format!(
                    "invalid plugin tool result ({}): {err}",
                    self.name
                )));
            }
        };

        if let Some((session_id, effect_id, identity)) = call_info {
            self.cold_sink
                .record(&session_id, &effect_id, &identity, &result)
                .await?;
            self.recorded_receipts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(identity, (session_id, effect_id));
        }
        Ok(result)
    }
}

#[derive(Debug)]
struct PluginHostCallbacks {
    view: CapturedStepView,
    session_id: String,
    named_sections: Vec<NamedPromptSection>,
    merge_prompt_sections: bool,
    middleware_applies_to_application_tools: bool,
    parallel_safe_regs: BTreeSet<String>,
    has_turn_stopping: bool,
}

#[async_trait]
impl RequestCallbacks for PluginHostCallbacks {
    fn merge_into_prompt_assembler(&self) -> bool {
        self.merge_prompt_sections
    }

    fn named_prompt_sections(&self) -> &[NamedPromptSection] {
        &self.named_sections
    }

    fn middleware_applies_to_application_tools(&self) -> bool {
        self.middleware_applies_to_application_tools
    }

    async fn parallel_safe(
        &self,
        registration: &str,
        _call: &rsi_ai_protocol::ToolCall,
        _stop: &CancellationToken,
    ) -> bool {
        self.parallel_safe_regs.contains(registration)
    }

    async fn prepare(
        &self,
        context: &RequestInputContext<'_>,
        _stop: CancellationToken,
    ) -> rsi_agent_composition_protocol::Result<StepInputDecision> {
        let starts_series = context
            .previous
            .is_some_and(StepInputDecision::starts_request_series);
        let mut messages = if let Some(prev) = context.previous {
            if context.contributed.is_empty() || prev.messages().is_some_and(<[_]>::is_empty) {
                return Ok(prev.clone());
            }
            prev.clone().into_messages().unwrap_or_default()
        } else {
            let mut msgs = Vec::new();
            for fact in context.claims {
                for ordinal in (0_u32..).take(fact.claimed_input_count()) {
                    msgs.push(PreparedInput::Claimed {
                        claim: InputClaimRef::new(fact.seq(), ordinal)
                            .map_err(|e| AgentCompositionError::InvalidInput(e.to_string()))?,
                    });
                }
            }
            msgs
        };
        for offset in (1..=context.contributed.len()).rev() {
            messages.push(PreparedInput::Claimed {
                claim: InputClaimRef::preceding(offset + context.trailing_facts)
                    .map_err(|e| AgentCompositionError::InvalidInput(e.to_string()))?,
            });
        }
        StepInputDecision::enter_with_series(messages, starts_series)
            .map_err(|e| AgentCompositionError::InvalidInput(e.to_string()))
    }

    async fn turn_stopping(
        &self,
        stop: CancellationToken,
    ) -> rsi_agent_composition_protocol::Result<()> {
        if !self.has_turn_stopping {
            return Ok(());
        }
        let _call = self
            .view
            .generation()
            .enter_call_for_captured_view()
            .map_err(|e| AgentCompositionError::InvalidInput(e.to_string()))?;
        let _ = self
            .view
            .generation()
            .peer()
            .request(
                "plugin_host.turn_stopping",
                json!({
                    "view_id": self.view.view_id(),
                    "session_id": self.session_id,
                }),
                stop,
            )
            .await
            .map_err(|e| AgentCompositionError::InvalidInput(e.to_string()))?;
        Ok(())
    }
}

#[derive(Debug)]
struct PluginHostMiddleware {
    view: CapturedStepView,
    cold_store: Arc<ColdReceiptStore>,
    registrations: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
enum WirePolicyReply {
    Proceed,
    Deny {
        reason: String,
        #[serde(default)]
        additional_contexts: Vec<ToolContextMessage>,
    },
    RequireApproval {
        reason: String,
    },
    ShortCircuit {
        #[serde(default = "default_short_circuit_id")]
        contribution_id: String,
        result: Value,
    },
}

fn default_short_circuit_id() -> String {
    "ext.plugin-host.policy".into()
}

#[derive(Debug)]
struct PluginPendingApproval {
    expected_sha256: String,
    retired: CancellationToken,
    _unresolved: CounterGuard,
}

#[async_trait]
impl PendingToolApproval for PluginPendingApproval {
    async fn withdrawn(&mut self) {
        self.retired.cancelled().await;
    }

    async fn answer(
        self: Box<Self>,
        allow: bool,
        _stop: &CancellationToken,
    ) -> rsi_tools_protocol::Result<ToolDecision> {
        if self.retired.is_cancelled() {
            return Err(ToolError::Execution(
                "plugin host generation retired before operator approval settled".into(),
            ));
        }
        if !allow {
            return Ok(ToolDecision::Denied {
                reason: "denied during operator approval".into(),
                additional_contexts: Vec::new(),
            });
        }
        Ok(ToolDecision::Proceed {
            verified_request_sha256: Some(self.expected_sha256),
        })
    }
}

#[async_trait]
impl ToolMiddleware for PluginHostMiddleware {
    async fn prepare(
        self: Arc<Self>,
        invocation: &ToolInvocation,
        _output: Option<&ToolOutputDeclaration>,
        stop: &CancellationToken,
    ) -> rsi_tools_protocol::Result<ToolGate> {
        let call = invocation.call();
        let mut sorted_args = call.arguments.clone();
        sorted_args.sort_all_objects();
        let raw_args = serde_json::to_string(&sorted_args)
            .map_err(|e| ToolError::InvalidInput(e.to_string()))?;
        let args_sha = {
            use sha2::{Digest as _, Sha256};
            hex::encode(Sha256::digest(raw_args.as_bytes()))
        };

        let _guard = self
            .view
            .generation()
            .enter_call_for_captured_view()
            .map_err(|e| ToolError::Execution(e.to_string()))?;
        let raw = self
            .view
            .generation()
            .peer()
            .request(
                "plugin_host.tool_policy",
                json!({
                    "view_id": self.view.view_id(),
                    "call_id": call.id,
                    "name": call.name,
                    "arguments": sorted_args,
                    "raw_arguments": raw_args,
                    "request_sha256": args_sha,
                }),
                stop.clone(),
            )
            .await
            .map_err(|e| ToolError::Execution(e.to_string()))?;

        let parsed: WirePolicyReply =
            serde_json::from_value(raw).map_err(|e| ToolError::Execution(e.to_string()))?;
        match parsed {
            WirePolicyReply::Proceed => Ok(ToolGate::Decided(ToolDecision::Proceed {
                verified_request_sha256: Some(invocation.request_sha256().to_owned()),
            })),
            WirePolicyReply::Deny {
                reason,
                additional_contexts,
            } => Ok(ToolGate::Decided(ToolDecision::Denied {
                reason,
                additional_contexts,
            })),
            WirePolicyReply::RequireApproval { reason } => {
                let unresolved = self
                    .view
                    .generation()
                    .enter_unresolved_operation()
                    .map_err(|e| ToolError::Execution(e.to_string()))?;
                Ok(ToolGate::Ask {
                    reason,
                    pending: Box::new(PluginPendingApproval {
                        expected_sha256: invocation.request_sha256().to_owned(),
                        retired: self.view.generation().retired_token(),
                        _unresolved: unresolved,
                    }),
                })
            }
            WirePolicyReply::ShortCircuit {
                contribution_id,
                result,
            } => {
                let text = result.to_string();
                let tool_result = ToolResult::new(result, vec![ToolContent::Text { text }], false)?;
                let sink = match self.registrations.get(&call.name) {
                    Some(reg) => self.cold_store.registration_sink(reg)?,
                    None => self.cold_store.unregistered_sink(),
                };
                Ok(ToolGate::Decided(ToolDecision::ShortCircuit {
                    contribution_id,
                    result: tool_result,
                    cold_receipt: Some(sink),
                }))
            }
        }
    }
}
