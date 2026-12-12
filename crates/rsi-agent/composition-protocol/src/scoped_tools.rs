//! Claim-local discovery and preparation over an unchanged generation runtime.
use async_trait::async_trait;
use rsi_tools_protocol::{
    PreparedToolCall, RetainedToolResult, ToolDefinition, ToolError, ToolInvocation,
    ToolResultIdentity, ToolRuntime,
};
use std::{collections::BTreeSet, sync::Arc};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub(super) struct ScopedTools {
    pub inner: Arc<dyn ToolRuntime>,
    pub allowed: ToolScope,
}
#[derive(Debug)]
pub(super) enum ToolScope {
    Only(BTreeSet<String>),
    Except(Arc<BTreeSet<String>>),
}
impl ToolScope {
    fn contains(&self, name: &str) -> bool {
        match self {
            Self::Only(names) => names.contains(name),
            Self::Except(names) => {
                !names.contains(name) || name == rsi_agent_session_protocol::REPORT_RESULT_TOOL
            }
        }
    }
}
#[async_trait]
impl ToolRuntime for ScopedTools {
    fn registration_owner(&self, name: &str) -> Option<&str> {
        self.allowed
            .contains(name)
            .then(|| self.inner.registration_owner(name))
            .flatten()
    }
    fn visit_definitions(&self, visitor: &mut dyn FnMut(&rsi_tools_protocol::ToolDefinition)) {
        self.inner.visit_definitions(&mut |definition| {
            if self.allowed.contains(definition.name()) {
                visitor(definition);
            }
        });
    }

    fn scheduling(&self, name: &str) -> Option<rsi_tools_protocol::ToolScheduling> {
        self.allowed
            .contains(name)
            .then(|| self.inner.scheduling(name))
            .flatten()
    }
    fn program_role(&self, name: &str) -> Option<rsi_tools_protocol::ToolProgramRole> {
        self.allowed
            .contains(name)
            .then(|| self.inner.program_role(name))
            .flatten()
    }
    fn program_roles(
        &self,
    ) -> std::collections::BTreeMap<String, rsi_tools_protocol::ToolProgramRole> {
        self.inner
            .program_roles()
            .into_iter()
            .filter(|(name, _)| self.allowed.contains(name))
            .collect()
    }
    fn definition(&self, name: &str) -> Option<ToolDefinition> {
        self.allowed
            .contains(name)
            .then(|| self.inner.definition(name))
            .flatten()
    }
    fn output_declarations(
        &self,
    ) -> std::collections::BTreeMap<String, rsi_tools_protocol::ToolOutputDeclaration> {
        self.inner
            .output_declarations()
            .into_iter()
            .filter(|(name, _)| self.allowed.contains(name))
            .collect()
    }
    fn prepare(
        &self,
        invocation: ToolInvocation,
    ) -> rsi_tools_protocol::Result<Box<dyn PreparedToolCall>> {
        if !self.allowed.contains(&invocation.call().name) {
            return Err(ToolError::Unknown(invocation.into_call().name));
        }
        self.inner.prepare(invocation)
    }
    fn query(
        &self,
        identity: &ToolResultIdentity,
    ) -> rsi_tools_protocol::Result<RetainedToolResult> {
        self.inner.query(identity)
    }
    async fn wait(
        &self,
        identity: &ToolResultIdentity,
        cancellation: CancellationToken,
    ) -> rsi_tools_protocol::Result<RetainedToolResult> {
        self.inner.wait(identity, cancellation).await
    }
    fn commit(&self, identity: &ToolResultIdentity) -> rsi_tools_protocol::Result<()> {
        self.inner.commit(identity)
    }
}
