//! Durable program ownership and bounded initial-child completion receipts.
use crate::{
    ActivationId, AgentResultLocator, EffectId, ForkTurnSelection, ModelSelection, ProgramRunId,
    Result, SessionError, SessionId, TurnId, validate_safe_diagnostic, validate_sha256,
};
use rsi_sandbox::SandboxMode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Maximum in-flight foreground nested calls and native Program RPC requests.
/// Context replay enforces this same durable active-effect bound.
pub const MAXIMUM_PROGRAM_OUTSTANDING_CALLS: usize = 16;
/// Maximum UTF-8 script bytes.
pub const MAXIMUM_PROGRAM_SCRIPT_BYTES: usize = 64 * 1024;
/// Maximum encoded curated result bytes.
pub const MAXIMUM_PROGRAM_RESULT_BYTES: usize = 256 * 1024;
/// Maximum continuation domains admitted by Program preparation.
pub const MAXIMUM_PROGRAM_CONTINUATION_DOMAINS: usize = 64;

/// Maximum initial child admissions for one program run.
pub const MAXIMUM_PROGRAM_CHILDREN: u32 = 128;
/// Total canonical run-record allowance, independent of each child's Turn budget.
pub const MAXIMUM_PROGRAM_RECORD_BYTES: u64 = 8 * 1024 * 1024;
/// Close-path space unavailable to ordinary progress and child admission.
pub const PROGRAM_TERMINAL_RESERVE_BYTES: u64 = 4 * 1024 * 1024;
/// One bounded progress payload.
pub const MAXIMUM_PROGRAM_PROGRESS_BYTES: usize = 16 * 1024;
/// Maximum UTF-8 phase name bytes.
pub const MAXIMUM_PROGRAM_PHASE_BYTES: usize = 256;
/// Registered detached-capable coordinator name, shared with result consumers.
pub const RUN_WORKFLOW_TOOL_NAME: &str = "run_workflow";

/// Non-authorizing locator returned by the Workflow coordinator.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct WorkflowRunLocator {
    /// Exact owning Session.
    pub session_id: SessionId,
    /// Exact accepted run.
    pub run_id: ProgramRunId,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
enum InvocationStatus {
    Running,
}

/// Coordinator return value shared by the producer and history presentation.
/// `T` lets readers ignore curated JSON without allocating another owned copy.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct WorkflowInvocationResult<T = serde_json::Value> {
    run: WorkflowRunLocator,
    detached: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<InvocationStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<ProgramOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<T>,
}
impl<T> WorkflowInvocationResult<T> {
    /// A detached invocation has returned while its independent owner runs.
    pub fn running(run: WorkflowRunLocator) -> Self {
        Self {
            run,
            detached: true,
            status: Some(InvocationStatus::Running),
            outcome: None,
            value: None,
        }
    }
    /// A foreground observation has established an authoritative terminal outcome.
    pub fn finished(run: WorkflowRunLocator, outcome: ProgramOutcome, value: T) -> Self {
        Self {
            run,
            detached: false,
            status: None,
            outcome: Some(outcome),
            value: Some(value),
        }
    }
    /// Rejects contradictory invocation lifecycle fields at a JSON boundary.
    pub fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        if self.detached {
            if self.status != Some(InvocationStatus::Running)
                || self.outcome.is_some()
                || self.value.is_some()
            {
                return Err(invalid("invalid detached Workflow invocation"));
            }
        } else if let Some(outcome) = &self.outcome {
            if self.status.is_some() {
                return Err(invalid("invalid terminal Workflow invocation"));
            }
            outcome.validate()?;
        } else {
            return Err(invalid("invalid terminal Workflow invocation"));
        }
        Ok(())
    }
}
impl WorkflowInvocationResult {
    /// Decodes only the bounded detached locator, ignoring an optional curated value.
    pub fn detached_run(value: &serde_json::Value) -> Result<Option<ProgramRunId>> {
        let decoded = WorkflowInvocationResult::<serde::de::IgnoredAny>::deserialize(value)
            .map_err(|e| invalid(&e.to_string()))?;
        decoded.validate()?;
        Ok(decoded.detached.then_some(decoded.run.run_id))
    }
}

/// Execution ownership is independent of inherited history and tree presentation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[allow(missing_docs)]
pub enum ExecutionOwner {
    /// Normal activation-owned child, with its exact creator Turn.
    TurnActivation {
        session_id: SessionId,
        turn_id: TurnId,
    },
    /// Initial activation belongs to a detached-capable program generation.
    ProgramRun {
        session_id: SessionId,
        run_id: ProgramRunId,
        ordinal: u32,
    },
    /// An enabled application plugin acting for its exact live parent.
    Plugin {
        session_id: SessionId,
        plugin: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool: Option<PluginToolOrigin>,
    },
}

/// A plugin delegation performed within this exact started model Tool.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PluginToolOrigin {
    /// Turn that started the tool.
    pub turn_id: TurnId,
    /// Effect identifying the Tool intent and its start.
    pub effect_id: EffectId,
}
impl ExecutionOwner {
    /// Session whose authority the creator exercised.
    pub const fn session_id(&self) -> &SessionId {
        match self {
            Self::TurnActivation { session_id, .. }
            | Self::ProgramRun { session_id, .. }
            | Self::Plugin { session_id, .. } => session_id,
        }
    }

    /// Checks the durable creator identity.
    pub fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        if let Self::ProgramRun { ordinal, .. } = self
            && (*ordinal == 0
                || rsi_counters::observe!(Budgets, *ordinal > MAXIMUM_PROGRAM_CHILDREN))
        {
            return Err(invalid("program execution owner ordinal is out of bounds"));
        }
        if let Self::Plugin { plugin, .. } = self {
            crate::validate_plugin_name(plugin)?;
        }
        Ok(())
    }
}
/// Fixed completed-parent interval reused by every initial child in one run.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct ProgramForkBoundary {
    pub requested_turns: ForkTurnSelection,
    pub resolved_after_seq: u64,
    pub resolved_terminal_seq: u64,
    pub resolved_terminal_control_seq: u64,
    pub effective_turns: u64,
}
impl ProgramForkBoundary {
    /// Revalidates the same finite paired horizon used by ordinary forks.
    pub fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        self.requested_turns.validate_interval(
            self.resolved_after_seq,
            self.resolved_terminal_seq,
            self.resolved_terminal_control_seq,
            self.effective_turns,
        )
    }
}
/// Immutable CAS binding for a script or final curated JSON result.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct ProgramBlob {
    pub sha256: String,
    pub bytes: u64,
}
impl ProgramBlob {
    /// Validates the digest and caller-selected content limit.
    pub fn validate(&self, maximum: u64) -> Result<()> {
        rsi_counters::observe!(Verification);
        validate_sha256("program blob", &self.sha256)?;
        if self.bytes == 0 || self.bytes > maximum {
            return Err(invalid("program blob exceeds its content bound"));
        }
        Ok(())
    }
}
/// Frozen durable authorization facts. This value alone is never live authority.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct ProgramRunDescriptor {
    pub run_id: ProgramRunId,
    pub session_id: SessionId,
    pub creator_turn_id: TurnId,
    pub creator_effect_id: EffectId,
    pub parent_header_sha256: String,
    pub fork: ProgramForkBoundary,
    pub selection: ModelSelection,
    pub sandbox: SandboxMode,
    pub require_approval: bool,
    pub script: ProgramBlob,
    pub guard: Option<ProgramDomainGuard>,
}
impl ProgramRunDescriptor {
    /// Rejects invalid parent bindings, horizons and script bounds.
    pub fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        validate_sha256("program parent Header", &self.parent_header_sha256)?;
        self.fork.validate()?;
        self.selection.validate()?;
        if let Some(guard) = &self.guard {
            guard.validate()?;
        }
        self.script.validate(MAXIMUM_PROGRAM_SCRIPT_BYTES as u64)?;
        Ok(())
    }
    /// Stable child identity, independent of the retired creator Tool's call ID.
    pub fn child_session_id(&self, ordinal: u32) -> Result<SessionId> {
        if ordinal == 0 || rsi_counters::observe!(Budgets, ordinal > MAXIMUM_PROGRAM_CHILDREN) {
            return Err(invalid("program child ordinal is out of bounds"));
        }
        rsi_counters::observe!(Serialization);
        let encoded =
            serde_json::to_vec(&(self.session_id.as_str(), self.run_id.as_str(), ordinal))
                .map_err(|error| invalid(&error.to_string()))?;
        rsi_counters::observe!(Hashing);
        let mut hash = Sha256::new();
        hash.update(b"rsi-program-child-v1\0");
        hash.update(encoded);
        SessionId::new(format!("program-child-{}", hex::encode(hash.finalize())))
    }
}
/// Digest-bound output receipt, excluding the display preview's repeated bytes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct ProgramResultBinding {
    pub locator: AgentResultLocator,
    pub schema_sha256: String,
    pub value_sha256: String,
}
impl ProgramResultBinding {
    /// Verifies exact output coordinates and both authoritative digests.
    pub fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        if self.locator.fact_seq == 0 {
            return Err(invalid("program result has no exact Fact"));
        }
        validate_sha256("program result schema", &self.schema_sha256)?;
        validate_sha256("program result value", &self.value_sha256)
    }
}
/// Terminal child receipt written only by exact initial-activation settlement.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct ProgramChildReceipt {
    pub ordinal: u32,
    pub child_session_id: SessionId,
    pub activation_id: Option<ActivationId>,
    pub outcome: ProgramOutcome,
    pub result: Option<ProgramResultBinding>,
}
/// Closed run/child outcome. Interruptions never authorize replay.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
#[allow(missing_docs)]
pub enum ProgramOutcome {
    Completed,
    Cancelled,
    Interrupted,
    Failed { code: String, message: String },
}
impl ProgramOutcome {
    /// Revalidates bounded terminal diagnostics.
    pub fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        if let Self::Failed { code, message } = self {
            crate::validate_identifier("program failure", code)?;
            validate_safe_diagnostic("program failure", message)?;
        }
        Ok(())
    }
}
impl ProgramChildReceipt {
    /// Validates receipt identity independently of the owning run's admission ledger.
    pub fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        if self.ordinal == 0
            || rsi_counters::observe!(Budgets, self.ordinal > MAXIMUM_PROGRAM_CHILDREN)
        {
            return Err(invalid("program receipt ordinal is out of bounds"));
        }
        self.outcome.validate()?;
        if let Some(result) = &self.result {
            result.validate()?;
            if self.outcome != ProgramOutcome::Completed
                || result.locator.child_session_id != self.child_session_id
                || self.activation_id.as_ref() != Some(&result.locator.activation_id)
            {
                return Err(invalid("program completion and result identities differ"));
            }
        }
        Ok(())
    }
}
fn invalid(message: &str) -> SessionError {
    SessionError::Invalid(message.into())
}

/// One append-only run event. External execution and replay decisions remain Kernel-owned.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
#[allow(missing_docs)]
pub enum ProgramRunEvent {
    Accepted {
        descriptor: Box<ProgramRunDescriptor>,
    },
    Started,
    Detached,
    CancellationRequested,
    ChildAdmitted {
        ordinal: u32,
        child_session_id: SessionId,
        message_id: crate::MessageId,
    },
    ChildStarted {
        ordinal: u32,
        activation_id: ActivationId,
    },
    ChildSettled {
        receipt: ProgramChildReceipt,
    },
    Progress {
        phase: Option<String>,
        message: String,
    },
    Terminal {
        outcome: ProgramOutcome,
        result: Option<ProgramBlob>,
    },
}
impl ProgramRunEvent {
    /// Revalidates event-local bounds without interpreting the run state machine.
    pub fn validate(&self, run_id: &ProgramRunId) -> Result<()> {
        rsi_counters::observe!(Verification);
        match self {
            Self::Accepted { descriptor } => {
                descriptor.validate()?;
                if &descriptor.run_id != run_id {
                    return Err(invalid("program acceptance identity mismatch"));
                }
            }
            Self::ChildAdmitted { ordinal, .. } | Self::ChildStarted { ordinal, .. } => {
                if *ordinal == 0
                    || rsi_counters::observe!(Budgets, *ordinal > MAXIMUM_PROGRAM_CHILDREN)
                {
                    return Err(invalid("program child ordinal is out of bounds"));
                }
            }
            Self::ChildSettled { receipt } => receipt.validate()?,
            Self::Progress { phase, message } => {
                if rsi_counters::observe!(Budgets, message.len() > MAXIMUM_PROGRAM_PROGRESS_BYTES)
                    || message.contains('\0')
                {
                    return Err(invalid("program progress exceeds its bound"));
                }
                if let Some(phase) = phase {
                    crate::validate_safe_text(
                        "program phase",
                        phase,
                        MAXIMUM_PROGRAM_PHASE_BYTES,
                        false,
                    )?;
                }
            }
            Self::Terminal { outcome, result } => {
                outcome.validate()?;
                if let Some(result) = result {
                    result.validate(MAXIMUM_PROGRAM_RESULT_BYTES as u64)?;
                    if *outcome != ProgramOutcome::Completed {
                        return Err(invalid("only a completed program can retain a result"));
                    }
                }
            }
            Self::Started | Self::Detached | Self::CancellationRequested => {}
        }
        Ok(())
    }
    /// Closure records can consume the reserved tail of the record allowance.
    pub const fn is_closure(&self) -> bool {
        matches!(
            self,
            Self::ChildSettled { .. } | Self::CancellationRequested | Self::Terminal { .. }
        )
    }
}

/// Exact optional policy snapshot whose mutation revokes live run admission.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct ProgramDomainGuard {
    pub domain: crate::DomainIdentity,
    pub revision: crate::DomainRevision,
    pub snapshot_sha256: String,
}
impl ProgramDomainGuard {
    /// Requires one exact durable revision and a valid snapshot binding.
    pub fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        if self.revision.get() == 0 {
            return Err(invalid("program guard requires a durable domain revision"));
        }
        validate_sha256("program domain guard", &self.snapshot_sha256)
    }
}
/// One bounded notification coordinate, claimable only in its live Kernel generation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct ProgramCompletionSource {
    pub run_id: ProgramRunId,
    pub generation: String,
    pub terminal_control_seq: u64,
}
impl ProgramCompletionSource {
    /// Checks coordinates without granting scheduling authority.
    pub fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        validate_sha256("program notice generation", &self.generation)?;
        if self.terminal_control_seq == 0 {
            return Err(invalid("program notice has no terminal control"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod invocation_tests {
    use super::*;
    #[test]
    fn invocation_codec_keeps_detached_and_terminal_results_distinct() {
        let run = WorkflowRunLocator {
            session_id: SessionId::new("session").unwrap(),
            run_id: ProgramRunId::new("program-codec").unwrap(),
        };
        let running = serde_json::to_value(WorkflowInvocationResult::<serde_json::Value>::running(
            run.clone(),
        ))
        .unwrap();
        assert_eq!(
            running,
            serde_json::json!({"run":{"session_id":"session","run_id":"program-codec"},"status":"running","detached":true})
        );
        assert_eq!(
            WorkflowInvocationResult::detached_run(&running).unwrap(),
            Some(run.run_id.clone())
        );
        for outcome in [ProgramOutcome::Completed, ProgramOutcome::Cancelled] {
            let terminal = serde_json::to_value(WorkflowInvocationResult::finished(
                run.clone(),
                outcome,
                serde_json::json!({"total":42}),
            ))
            .unwrap();
            assert_eq!(
                WorkflowInvocationResult::detached_run(&terminal).unwrap(),
                None
            );
        }
        for patch in [
            serde_json::json!({"detached":false}),
            serde_json::json!({"outcome":{"status":"completed"}}),
            serde_json::json!({"value":42}),
            serde_json::json!({"run":{"session_id":"session","run_id":"bad/name"}}),
        ] {
            let mut malformed = running.clone();
            malformed
                .as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            assert!(WorkflowInvocationResult::detached_run(&malformed).is_err());
        }
    }
}
