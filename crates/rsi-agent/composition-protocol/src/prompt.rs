//! Native prompt preparation stays inside the admitted Agent generation.

use crate::ContributionResult;
use async_trait::async_trait;
use rsi_agent_session_protocol::{
    ContributionId, ModelSelection, SessionHeader, StepInstruction, StepToolName,
};
use rsi_meta::LocalContract;
use rsi_meta_scope::{ScopeKey, ScopeRoot};
use std::fmt;
use tokio_util::sync::CancellationToken;

/// One external named system-prompt section merged into [`PromptAssembler`].
#[derive(Clone, Debug, PartialEq)]
pub struct NamedPromptSection {
    /// Attribution producer recorded in `StepPrepared.prompt.attributed_digests`.
    pub producer: ContributionId,
    /// Unique section name used for `PromptAssembler` sorting and collision checks.
    pub name: String,
    /// Finite presentation order.
    pub order: f64,
    /// Bounded UTF-8 section text.
    pub text: String,
}

/// Selects borrowed literal sections for both native and standalone assembly.
/// The caller supplies the names of already merged scoped registrations.
///
/// # Errors
/// Rejects duplicate explicit names, invalid external declarations and oversized text.
#[allow(clippy::cast_precision_loss)] // Admitted instruction counts fit exactly in f64.
pub fn prompt_literals<'a, 'n>(
    header: &'a SessionHeader,
    instructions: &'a [StepInstruction],
    external: &'a [NamedPromptSection],
    native_names: impl Iterator<Item = &'n str>,
) -> ContributionResult<Vec<(ContributionId, f64, &'a str)>> {
    use crate::ContributionError::Invalid;
    let section_id =
        |name: &str| ContributionId::new(name).map_err(|error| Invalid(error.to_string()));
    let mut names: std::collections::BTreeSet<_> = native_names.collect();
    let mut rows = Vec::with_capacity(2 + instructions.len() + external.len());
    for section in external {
        if !section.order.is_finite() {
            return Err(Invalid(
                "external prompt section order must be finite".into(),
            ));
        }
        if rsi_counters::observe!(
            Budgets,
            section.text.len() > rsi_agent_session_protocol::MAXIMUM_ASSEMBLED_PROMPT_SECTION_BYTES
        ) {
            return Err(Invalid("prompt section exceeds 256 KiB".into()));
        }
        let id = section_id(&section.name)?;
        if !names.insert(section.name.as_str()) {
            return Err(Invalid(format!(
                "duplicate prompt section {}",
                section.name
            )));
        }
        rows.push((id, section.order, section.text.as_str()));
    }
    if !names.contains("rsi.header") {
        rows.push((
            section_id("rsi.header")?,
            -2000.0,
            header.settings().system_prompt(),
        ));
    }
    if !names.contains("rsi.delegation")
        && let Some(persona) = header
            .delegation_policy()
            .and_then(|policy| policy.persona())
    {
        rows.push((section_id("rsi.delegation")?, -1000.0, persona));
    }
    for (index, instruction) in instructions.iter().enumerate() {
        if !names.insert(instruction.producer.as_str()) {
            return Err(Invalid(format!(
                "duplicate prompt section {}",
                instruction.producer
            )));
        }
        rows.push((
            instruction.producer.clone(),
            index as f64,
            instruction.text.as_str(),
        ));
    }
    Ok(rows)
}

/// Immutable values borrowed from one admitted request series.
pub struct PromptInput<'a> {
    /// Canonical working directory selected for this request.
    pub cwd: &'a str,
    /// Additional directories admitted for this Turn.
    pub workspace_roots: &'a [std::path::PathBuf],
    /// Immutable Session defaults and delegation persona.
    pub header: &'a SessionHeader,
    /// Actual selected route and reasoning effort.
    pub model: &'a ModelSelection,
    /// Explicit exact scope, absent for a global-only assembly.
    pub scope: Option<&'a ScopeKey>,
    /// Ordered guidance from the existing native `BeforeStep` contributors.
    pub instructions: &'a [StepInstruction],
    /// Ordered external named sections captured from the plugin host for this request series.
    pub external_sections: &'a [NamedPromptSection],
    /// Already admitted names; the Tool owner retains schemas and execution authority.
    pub tools: &'a [StepToolName],
    /// Presentation vocabulary includes names hidden by delegation.
    /// Only names in `tools` are available on this Step.
    pub known_tool_role: &'a (dyn Fn(&str) -> Option<rsi_tools_protocol::ToolProgramRole> + Sync),
}

impl fmt::Debug for PromptInput<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PromptInput")
            .field("model", self.model)
            .field("scope", &self.scope)
            .field("tools", &self.tools)
            .finish_non_exhaustive()
    }
}

/// Resolved output; only the existing Step and input publication persists it.
#[derive(Debug)]
pub struct PreparedPrompt {
    /// Complete system sections, including any selected Header/persona defaults.
    pub sections: Vec<StepInstruction>,
    /// Rendered snapshot; the executor claims only a changed retained value.
    pub runtime_context: String,
    /// Canonical name order when absent, otherwise a permutation of indices in [`PromptInput::tools`].
    pub tool_order: Option<Vec<usize>>,
}

/// Native preparation service frozen with the selected Agent generation.
#[async_trait]
pub trait PromptAssembler: fmt::Debug + Send + Sync + 'static {
    /// Evaluates once per request series, outside framework locks.
    async fn assemble(
        &self,
        input: PromptInput<'_>,
        cancellation: CancellationToken,
    ) -> ContributionResult<PreparedPrompt>;
}

/// Optional generation-local native prompt implementation.
#[derive(Debug)]
pub struct PromptAssemblerContract;
impl LocalContract for PromptAssemblerContract {
    const KEY: &'static str = "rsi.agent.prompt-assembler";
    type Service = dyn PromptAssembler;
}

/// Scope identity supplied to prompt providers by the generation's registrar owner.
#[derive(Clone, Debug)]
pub struct AgentPromptScope {
    /// Existing composition Scope root; no second Runtime or ownership graph.
    pub root: ScopeRoot,
    /// Exact hidden Agent generation scope.
    pub key: ScopeKey,
}

/// Narrow authoring input for a generation's scoped prompt registry.
#[derive(Debug)]
pub struct AgentPromptScopeContract;
impl LocalContract for AgentPromptScopeContract {
    const KEY: &'static str = "rsi.agent.prompt-scope";
    type Service = AgentPromptScope;
}
