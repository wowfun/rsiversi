//! Shared native program engine and opt-in foreground Tool contribution.
#![deny(unsafe_code)]
#![warn(missing_docs)]
mod error;
pub use error::ProgramError;
mod node_runtime;
pub use node_runtime::{
    MINIMUM_NODE_VERSION, NODE_RUNTIME_PLUGIN_ID, NodeRuntime, NodeRuntimeConfiguration,
    NodeRuntimeContract, NodeRuntimeFactory, ProgramRuntimeSource, expected_node_arch,
};
mod runtime;
mod tool;
use async_trait::async_trait;
use node_runtime::LocalNode;
use rsi_jobs::{
    JobProducerRegistration, JobRequest, JobScopeAuthority, JobSubmission, Jobs, JobsContract,
};
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use rsi_process::{DuplexProcessContract, DuplexProcessSpec};
use rsi_tools_protocol::{ToolExecution, ToolProcess};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
pub use tool::ProgramToolsFactory;

const OWNER_RETIREMENT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Program runtime factory identity in standard Host composition.
pub const PROGRAM_RUNTIME_PLUGIN_ID: &str = "rsi.agent.program.runtime";
/// Program Tool contribution identity in standard Agent composition.
pub const PROGRAM_TOOLS_PLUGIN_ID: &str = "rsi.agent.program.tools";

const PRODUCER: &str = "rsi.agent.program";
/// Frozen native process configuration. Environment is explicit and complete.
pub type ProgramConfiguration = NodeRuntimeConfiguration;
/// Process-local preparation service for foreground TypeScript calls.
#[derive(Debug)]
pub struct ProgramRuntime {
    node: LocalNode,
    jobs: Arc<dyn Jobs>,
    tasks: tokio_util::task::TaskTracker,
    cancellation: CancellationToken,
}
impl ProgramRuntime {
    /// Resolves and confines the exact Node bootstrap before requesting Approval.
    ///
    /// # Errors
    /// Rejects missing target dependencies, cancellation or confinement failures.
    pub async fn prepare_process(
        &self,
        execution: &ToolExecution,
    ) -> Result<ToolProcess, ProgramError> {
        if execution.cancellation.is_cancelled() || self.cancellation.is_cancelled() {
            return Err("program preparation cancelled".into());
        }
        let plan = execution
            .prepare_process(
                "node",
                async {
                    tokio::select! {
                        biased;
                        () = execution.cancellation.cancelled() => Err(rsi_tools_protocol::ToolError::Cancelled),
                        () = self.cancellation.cancelled() => Err(rsi_tools_protocol::ToolError::Cancelled),
                        result = self.node.resolve(execution, &self.tasks) => result.map_err(rsi_tools_protocol::ToolError::Execution),
                    }
                },
                vec![
                    "--max-old-space-size=512".into(),
                    "--disable-warning=ExperimentalWarning".into(),
                    "--input-type=commonjs".into(),
                    "--eval".into(),
                    include_str!("node.cjs").into(),
                ],
            )
            .await?;
        if execution.cancellation.is_cancelled() || self.cancellation.is_cancelled() {
            return Err("program preparation cancelled".into());
        }
        Ok(plan)
    }

    /// Admits a reviewed process to an exact Jobs scope, without starting Node.
    ///
    /// # Errors
    /// Rejects oversized scripts, unavailable executables, confinement or Job admission failure.
    pub async fn admit(
        &self,
        script: String,
        timeout_ms: u64,
        execution: &ToolExecution,
        scope: &JobScopeAuthority,
        rpc: Arc<dyn rsi_agent_turn_protocol::ProgramToolDispatcher>,
        process: ToolProcess,
    ) -> Result<AdmittedProgram, ProgramError> {
        if !(1..=tool::MAXIMUM_TIMEOUT_MS).contains(&timeout_ms) {
            return Err("program timeout must be within 1..=600000 ms".into());
        }
        if script.len() > rsi_agent_session_protocol::MAXIMUM_PROGRAM_SCRIPT_BYTES {
            return Err("script exceeds 64 KiB".into());
        }
        if execution.cancellation.is_cancelled() || self.cancellation.is_cancelled() {
            return Err("program preparation cancelled".into());
        }
        let definitions = runtime::contain_sync(|| rpc.definitions()).map_err(|_| {
            ProgramError::Failed("program RPC definitions panicked before admission".into())
        })?;
        let (control, completion) = runtime::Control::channel(execution.cancellation.child_token());
        let request = runtime::Request {
            scope: execution
                .extension::<rsi_agent_turn_protocol::ProgramScope>()
                .map(|scope| (scope, process.enforcement().clone())),
            script,
            maximum_subcalls: timeout_ms * 1024 / 60_000,
            definitions,
            rpc,
        };
        let id = self
            .jobs
            .submit(
                scope,
                JobSubmission {
                    name: "agent-program".into(),
                    producer: PRODUCER.into(),
                    origin: execution
                        .extension::<rsi_jobs::JobOrigin>()
                        .map(|origin| origin.as_str().to_owned()),
                    request: JobRequest::new(runtime::Launch {
                        request,
                        control: control.clone(),
                        spec: DuplexProcessSpec {
                            process,
                            stdout_buffer_bytes: runtime::MAXIMUM_FRAME,
                            stderr_max_bytes: 64 * 1024,
                            termination_grace_ms: 500,
                        },
                        completion,
                    }),
                    reporting: rsi_jobs::JobReporting::Required,
                },
            )
            .await
            .map_err(ProgramError::from)?;
        Ok(AdmittedProgram {
            id,
            control,
            started: false,
        })
    }
}
/// An admitted Job whose process cannot start until its owner opens the latch.
#[derive(Debug)]
pub struct AdmittedProgram {
    id: String,
    control: Arc<runtime::Control>,
    started: bool,
}
impl AdmittedProgram {
    /// Exact process-local Job identity.
    pub fn job_id(&self) -> &str {
        &self.id
    }
    /// Opens the latch once durable authorization is established by the caller.
    ///
    /// # Errors
    /// Rejects a repeated start or cancellation before start.
    pub fn start(&mut self) -> Result<(), String> {
        if self.started {
            return Err("program already started".into());
        }
        if self.control.cancel.is_cancelled() {
            return Err("program was cancelled before start".into());
        }
        self.started = true;
        self.control.start.cancel();
        Ok(())
    }
    /// Requests cancellation; `result` joins the engine and its RPC owners.
    pub fn cancel(&self) {
        self.control.cancel.cancel();
    }
    pub(crate) async fn cancel_with(&self, reason: &str) -> Result<Arc<Value>, ProgramError> {
        self.cancel();
        match self.result().await {
            Err(ProgramError::OutcomeUnknown) => Err(ProgramError::OutcomeUnknown),
            _ => Err(reason.into()),
        }
    }
    /// Joins RPC and process settlement. All readers share the bounded result.
    /// A non-cooperative handler can retain settlement after process termination.
    ///
    /// # Errors
    /// Reports script, protocol, cancellation or process-settlement failure.
    pub async fn result(&self) -> Result<Arc<Value>, ProgramError> {
        runtime::wait_result(self.control.outcome.clone()).await
    }
}
impl Drop for AdmittedProgram {
    fn drop(&mut self) {
        self.control.cancel.cancel();
    }
}
/// Local runtime service, independent of any model-visible Tool catalog.
#[derive(Debug)]
pub struct ProgramRuntimeContract;
impl LocalContract for ProgramRuntimeContract {
    const KEY: &'static str = "rsi.agent.program.runtime";
    type Service = ProgramRuntime;
}
/// Registers the shared Jobs producer and runtime in a native Host generation.
#[derive(Clone, Debug)]
pub struct ProgramRuntimeFactory(Arc<rsi_node_runtime::StartupPath>);

impl ProgramRuntimeFactory {
    /// Capture the Host search path and temporary home without probing Node.
    pub fn capture(temporary: &std::path::Path) -> Self {
        Self(Arc::new(rsi_node_runtime::StartupPath::capture(temporary)))
    }
}
#[async_trait]
impl PluginFactory for ProgramRuntimeFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let source = ProgramRuntimeSource::deserialize(desired)
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        source.validate().map_err(MetaError::InvalidInput)?;
        let shared = matches!(source, ProgramRuntimeSource::Shared { .. });
        let retained = size_of_val(&source)
            + match &source {
                ProgramRuntimeSource::Direct(config) => config.heap_bytes(),
                ProgramRuntimeSource::Auto | ProgramRuntimeSource::Shared { .. } => 0,
            };
        let mut prepared = PreparedActivation::unchanged_with_state(source, retained)
            .requiring_local::<JobsContract>()
            .requiring_local::<DuplexProcessContract>();
        if shared {
            prepared = prepared.requiring_local::<NodeRuntimeContract>();
        }
        Ok(prepared)
    }
    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let node = match plan.take_state::<ProgramRuntimeSource>()? {
            ProgramRuntimeSource::Auto => LocalNode::automatic(self.0.clone()),
            ProgramRuntimeSource::Direct(configuration) => LocalNode::Fixed(
                NodeRuntime::activate(configuration)
                    .await
                    .map_err(MetaError::Activation)?
                    .configuration()
                    .clone(),
            ),
            ProgramRuntimeSource::Shared { .. } => {
                LocalNode::Fixed(plan.local::<NodeRuntimeContract>()?.configuration().clone())
            }
        };
        let jobs = plan.local::<JobsContract>()?;
        let tasks = tokio_util::task::TaskTracker::new();
        let producer = jobs
            .register_producer(JobProducerRegistration {
                name: PRODUCER.into(),
                producer: Arc::new(runtime::Producer {
                    process: plan.local::<DuplexProcessContract>()?,
                    tasks: tasks.clone(),
                }),
            })
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        let runtime = Arc::new(ProgramRuntime {
            node,
            jobs,
            tasks,
            cancellation: CancellationToken::new(),
        });
        plan.provide_local::<ProgramRuntimeContract>(runtime.clone())?;
        plan.defer(
            "retire program runtime",
            Box::new(move || {
                Box::pin(async move {
                    runtime.cancellation.cancel();
                    let reaped = producer.retire().await.map_err(|error| error.to_string());
                    runtime.tasks.close();
                    let joined =
                        tokio::time::timeout(OWNER_RETIREMENT_TIMEOUT, runtime.tasks.wait())
                            .await
                            .map_err(|_| {
                                "program owner retirement timed out; admitted work remains owned"
                                    .to_owned()
                            });
                    reaped.and(joined)
                })
            }),
        )
    }
}
