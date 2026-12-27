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
use rsi_jobs::{
    JobProducerRegistration, JobRequest, JobScopeAuthority, JobSubmission, Jobs, JobsContract,
};
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use rsi_process::{DuplexProcessContract, DuplexProcessSpec};
use rsi_tools_protocol::{ToolExecution, ToolProcess};
pub use runtime::ProgramRpc;
use serde::Deserialize;
use serde_json::Value;
use std::{
    ffi::OsString,
    sync::{Arc, Mutex},
};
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
    configuration: Arc<ProgramConfiguration>,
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
                || {
                    (
                        self.configuration.node.clone(),
                        self.configuration
                            .environment
                            .iter()
                            .map(|(name, value)| (OsString::from(name), OsString::from(value)))
                            .collect(),
                    )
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
        rpc: Arc<dyn ProgramRpc>,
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
        let (outcome, result) = tokio::sync::watch::channel(None);
        let request = Arc::new(runtime::Request {
            scope: execution
                .extension::<rsi_agent_turn_protocol::ProgramScope>()
                .map(|scope| (scope, process.enforcement().clone())),
            spec: Mutex::new(Some(DuplexProcessSpec {
                process,
                stdout_buffer_bytes: runtime::MAXIMUM_FRAME,
                stderr_max_bytes: 64 * 1024,
                termination_grace_ms: 500,
            })),
            script,
            maximum_subcalls: timeout_ms * 1024 / 60_000,
            definitions,
            rpc,
            cancelled_at_settlement: std::sync::atomic::AtomicBool::new(false),
            start: CancellationToken::new(),
            cancel: execution.cancellation.child_token(),
            outcome: result,
            completion: Mutex::new(Some(outcome)),
        });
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
                    request: JobRequest::new(request.clone()),
                    reporting: rsi_jobs::JobReporting::Required,
                },
            )
            .await
            .map_err(ProgramError::from)?;
        Ok(AdmittedProgram {
            id,
            request,
            started: false,
        })
    }
}
/// An admitted Job whose process cannot start until its owner opens the latch.
#[derive(Debug)]
pub struct AdmittedProgram {
    id: String,
    request: Arc<runtime::Request>,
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
        if self.request.cancel.is_cancelled() {
            return Err("program was cancelled before start".into());
        }
        self.started = true;
        self.request.start.cancel();
        Ok(())
    }
    /// Requests cancellation; `result` joins the engine and its RPC owners.
    pub fn cancel(&self) {
        self.request.cancel.cancel();
    }
    pub(crate) async fn cancel_with(&self, reason: &str) -> Result<Value, ProgramError> {
        self.cancel();
        match self.result().await {
            Err(ProgramError::OutcomeUnknown) => Err(ProgramError::OutcomeUnknown),
            _ => Err(reason.into()),
        }
    }
    /// Waits for RPC and process settlement and their bounded result/diagnostic.
    /// A non-cooperative handler can retain settlement after process termination.
    ///
    /// # Errors
    /// Reports script, protocol, cancellation or process-settlement failure.
    pub async fn result(&self) -> Result<Value, ProgramError> {
        runtime::wait_result(self.request.outcome.clone()).await
    }
}
impl Drop for AdmittedProgram {
    fn drop(&mut self) {
        self.request.cancel.cancel();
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
#[derive(Clone, Copy, Debug, Default)]
pub struct ProgramRuntimeFactory;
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
                ProgramRuntimeSource::Shared { .. } => 0,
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
        let configuration = match plan.take_state::<ProgramRuntimeSource>()? {
            ProgramRuntimeSource::Direct(configuration) => NodeRuntime::activate(configuration)
                .await
                .map_err(MetaError::Activation)?
                .configuration()
                .clone(),
            ProgramRuntimeSource::Shared { .. } => {
                plan.local::<NodeRuntimeContract>()?.configuration().clone()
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
            configuration,
            jobs,
            tasks,
            cancellation: CancellationToken::new(),
        });
        let supply = plan
            .context()
            .provide_local::<ProgramRuntimeContract>(runtime.clone())?;
        plan.defer(
            "retire program runtime",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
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
