//! Pure reporting Tool with resident-Turn-owned exact retained results.
use async_trait::async_trait;
use rsi_agent_session_protocol::{OutputContract, REPORT_RESULT_TOOL};
use rsi_counters::Mutex;
use rsi_tools_protocol::{
    PreparedToolCall, RetainedToolResult, ToolArguments, ToolDefinition, ToolError, ToolInvocation,
    ToolResult, ToolResultIdentity, ToolRuntime, ToolStart,
};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub(super) struct ReportTools {
    inner: Arc<dyn ToolRuntime>,
    report: Arc<Report>,
}
#[derive(Debug)]
struct Report {
    owner: String,
    definition: ToolDefinition,
    contract: OutputContract,
    retained: Mutex<BTreeMap<ToolResultIdentity, Arc<ToolResult>>>,
}
impl ReportTools {
    pub fn new(
        inner: Arc<dyn ToolRuntime>,
        owner: &str,
        contract: OutputContract,
    ) -> super::Result<Self> {
        if inner.program_role(REPORT_RESULT_TOOL).is_some() {
            return Err(super::AgentCompositionError::InvalidInput(
                "reserved report_result name is already registered".into(),
            ));
        }
        let definition = ToolDefinition::new(REPORT_RESULT_TOOL,
            "Submit the required structured result and finish this activation. A valid submission ends execution immediately. Correct validation errors and retry within the current budget.", contract.schema().clone())
            .map_err(|error| super::AgentCompositionError::InvalidInput(error.to_string()))?;
        rsi_counters::observe!(Fingerprinting);
        rsi_counters::observe!(Hashing);
        Ok(Self {
            inner,
            report: Arc::new(Report {
                owner: format!("{:x}", Sha256::digest(owner.as_bytes())),
                definition,
                contract,
                retained: Mutex::new(BTreeMap::new()),
            }),
        })
    }
}
#[derive(Debug)]
struct PreparedReport {
    execution: Option<rsi_tools_protocol::ToolPreparation>,
    report: Arc<Report>,
    identity: ToolResultIdentity,
    arguments: ToolArguments,
}
#[async_trait]
impl PreparedToolCall for PreparedReport {
    fn requires_full_access(&self) -> bool {
        false
    }
    fn identity(&self) -> &ToolResultIdentity {
        &self.identity
    }
    async fn prepare_execution(
        &mut self,
        start: ToolStart,
    ) -> rsi_tools_protocol::Result<Option<rsi_execution::ExecutionReview>> {
        if self.execution.is_some() {
            return Err(ToolError::Execution(
                "report execution was already prepared".into(),
            ));
        }
        let (execution, _) = rsi_tools_protocol::ToolExecution::from_start(
            self.identity.call_id().to_owned(),
            start,
        )?;
        let preparation = rsi_tools_protocol::ToolPreparation::new(
            execution,
            rsi_tools_protocol::ToolPlan::default(),
        )?;
        let review = preparation.review()?;
        self.execution = Some(preparation);
        Ok(review)
    }
    async fn start(
        self: Box<Self>,
        start: ToolStart,
    ) -> rsi_tools_protocol::Result<Arc<ToolResult>> {
        let (execution, _) = self
            .execution
            .ok_or_else(|| ToolError::Execution("report execution was not prepared".into()))?
            .start(self.identity.call_id().to_owned(), start)?;
        if execution.cancellation.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let mut retained = self
            .report
            .retained
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(result) = retained.get(&self.identity) {
            return Ok(result.clone());
        }
        // Report calls are exclusive; at most one unsettled result is expected.
        // The defensive finite admission also covers direct Runtime consumers.
        if rsi_counters::observe!(Budgets, retained.len() >= 8) {
            return Err(ToolError::Capacity);
        }
        let result = Arc::new(match self.report.contract.validate_value(&self.arguments) {
            Ok(()) => ToolResult::new(self.arguments.into_value(), vec![], false)?,
            Err(error) => ToolResult::new(
                serde_json::json!({"error": error.to_string()}),
                vec![],
                true,
            )?,
        });
        retained.insert(self.identity, result.clone());
        Ok(result)
    }
}
#[async_trait]
impl ToolRuntime for ReportTools {
    fn visit_definitions(&self, visitor: &mut dyn FnMut(&rsi_tools_protocol::ToolDefinition)) {
        self.inner.visit_definitions(visitor);
        visitor(&self.report.definition);
    }

    fn scheduling(&self, name: &str) -> Option<rsi_tools_protocol::ToolScheduling> {
        if name == REPORT_RESULT_TOOL {
            Some(self.report.definition.scheduling())
        } else {
            self.inner.scheduling(name)
        }
    }
    fn program_role(&self, name: &str) -> Option<rsi_tools_protocol::ToolProgramRole> {
        if name == REPORT_RESULT_TOOL {
            Some(self.report.definition.program_role())
        } else {
            self.inner.program_role(name)
        }
    }
    fn definition(&self, name: &str) -> Option<ToolDefinition> {
        if name == REPORT_RESULT_TOOL {
            Some(self.report.definition.clone())
        } else {
            self.inner.definition(name)
        }
    }
    fn output_declarations(
        &self,
    ) -> std::collections::BTreeMap<String, rsi_tools_protocol::ToolOutputDeclaration> {
        self.inner.output_declarations()
    }
    fn prepare(
        &self,
        invocation: ToolInvocation,
    ) -> rsi_tools_protocol::Result<Box<dyn PreparedToolCall>> {
        if invocation.call().name != REPORT_RESULT_TOOL {
            return self.inner.prepare(invocation);
        }
        let (call, identity) = invocation.bind(&self.report.owner)?;
        Ok(Box::new(PreparedReport {
            execution: None,
            report: Arc::clone(&self.report),
            identity,
            arguments: call.arguments,
        }))
    }
    fn query(
        &self,
        identity: &ToolResultIdentity,
    ) -> rsi_tools_protocol::Result<RetainedToolResult> {
        if rsi_counters::observe!(Verification, identity.owner_id() != self.report.owner) {
            return self.inner.query(identity);
        }
        Ok(self
            .report
            .retained
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(identity)
            .cloned()
            .map_or(RetainedToolResult::Absent, RetainedToolResult::Returned))
    }
    async fn wait(
        &self,
        identity: &ToolResultIdentity,
        cancellation: CancellationToken,
    ) -> rsi_tools_protocol::Result<RetainedToolResult> {
        if rsi_counters::observe!(Verification, identity.owner_id() != self.report.owner) {
            return self.inner.wait(identity, cancellation).await;
        }
        // No await occurs inside start: its result is either absent or settled.
        self.query(identity)
    }
    fn commit(&self, identity: &ToolResultIdentity) -> rsi_tools_protocol::Result<()> {
        if rsi_counters::observe!(Verification, identity.owner_id() != self.report.owner) {
            return self.inner.commit(identity);
        }
        self.report
            .retained
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(identity);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Debug)]
    struct NoSandbox;
    #[async_trait]
    impl rsi_sandbox::Sandbox for NoSandbox {
        async fn workspace_read(
            &self,
            _: rsi_sandbox::WorkspaceReadRequest,
        ) -> rsi_sandbox::Result<rsi_sandbox::WorkspaceReadScope> {
            panic!("report must not read workspace")
        }
        async fn confine(
            &self,
            _: rsi_sandbox::ProcessRequest,
        ) -> rsi_sandbox::Result<rsi_sandbox::ConfinedProcess> {
            panic!("report must not spawn")
        }
    }
    #[tokio::test]
    async fn report_requires_preparation_and_retains_only_the_prepared_result() {
        let report = Arc::new(Report {
            owner: "owner".into(),
            definition: ToolDefinition::new(
                REPORT_RESULT_TOOL,
                "report",
                serde_json::json!({"type":"object"}),
            )
            .unwrap(),
            contract: OutputContract::new(serde_json::json!({"type":"object"})).unwrap(),
            retained: Mutex::default(),
        });
        let identity =
            ToolResultIdentity::new("owner", "invocation", "call", "a".repeat(64)).unwrap();
        let prepared = || {
            Box::new(PreparedReport {
                execution: None,
                report: report.clone(),
                identity: identity.clone(),
                arguments: serde_json::json!({}).try_into().unwrap(),
            })
        };
        let start = ToolStart {
            cancellation: CancellationToken::new(),
            policy: rsi_tools_protocol::ToolExecutionPolicy {
                mode: rsi_sandbox::SandboxMode::ReadOnly,
                cwd: "/workspace".into(),
                workspace: "/workspace".into(),
            },
            sandbox: Arc::new(NoSandbox),
            job_scope: None,
            extensions: rsi_tools_protocol::ToolExecutionExtensions::default(),
        };
        assert!(matches!(
            prepared().start(start.clone()).await,
            Err(ToolError::Execution(_))
        ));
        assert!(report.retained.lock().unwrap().is_empty());
        let mut ready = prepared();
        ready.prepare_execution(start.clone()).await.unwrap();
        let result = ready.start(start.clone()).await.unwrap();
        assert!(Arc::ptr_eq(
            &result,
            &report.retained.lock().unwrap()[&identity]
        ));
        let mut cancelled = prepared();
        cancelled.prepare_execution(start.clone()).await.unwrap();
        start.cancellation.cancel();
        assert!(matches!(
            cancelled.start(start).await,
            Err(ToolError::Cancelled)
        ));
    }
}
