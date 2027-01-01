//! Exact-claim foreground program dispatch, independent of any script engine.
use async_trait::async_trait;
use rsi_tools_protocol::{ToolDefinition, ToolResult};
use serde_json::value::RawValue;
use std::{fmt, sync::Arc};
use tokio_util::sync::CancellationToken;

/// Executor-owned dispatch implementation for one still-started coordinator.
#[async_trait]
pub trait ProgramToolDispatcher: fmt::Debug + Send + Sync + 'static {
    /// Exact eligible definitions in the frozen claim catalog.
    fn definitions(&self) -> Arc<[ToolDefinition]>;
    /// Admits one internal call; dropping a waiter does not erase admitted work.
    async fn call(
        &self,
        name: String,
        arguments: serde_json::Value,
        cancellation: CancellationToken,
    ) -> rsi_tools_protocol::Result<Arc<ToolResult>>;
}
/// Typed Local extension injected by the executor, never from model arguments.
#[derive(Clone, Debug)]
pub struct ProgramToolCalls(pub Arc<dyn ProgramToolDispatcher>);

/// Authorities supplied together under the Kernel's started-effect fence.
#[derive(Debug)]
pub struct ToolStartAuthorities {
    /// Authenticated exact Tool caller.
    pub caller: crate::AgentCallerAuthority,
    /// Session owner for direct and authenticated Program calls.
    pub background: Option<Arc<rsi_jobs::BackgroundJobs>>,
    /// Transient REPL bindings available only to a started coordinator.
    pub program: Option<Arc<ProgramScope>>,
}

/// Resident Agent's last successful foreground program bindings, never durable.
#[derive(Debug, Default)]
pub struct ProgramScope(std::sync::Mutex<Option<(rsi_sandbox::EnforcementStamp, Box<RawValue>)>>);

impl ProgramScope {
    /// Transfers bindings only to an identically confined invocation.
    pub fn take(&self, stamp: &rsi_sandbox::EnforcementStamp) -> Option<Box<RawValue>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .filter(|(previous, _)| previous == stamp)
            .map(|(_, values)| values)
    }

    /// Retains the worker's settled bindings object until the next call or Session eviction.
    pub fn store(&self, stamp: rsi_sandbox::EnforcementStamp, bindings: Box<RawValue>) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((stamp, bindings));
    }
}
