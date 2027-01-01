use super::{
    ContextContributor, ContributionError, ContributionResult, MAXIMUM_AGENT_CONTRIBUTIONS,
    PostToolContributor, ToolPolicy, ToolSettlementContributor,
};
use rsi_agent_session_protocol::{ContributionId, SessionCommandDescriptor};
use rsi_meta::{
    RegistrationContext, RegistrationLease, RegistrationOrderSnapshot, RegistrationPosition,
};
use rsi_meta_contract::LocalContract;
use std::{collections::BTreeSet, fmt, sync::Arc};

/// Closed framework execution stages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContributionStage {
    /// Before a replacement's executable selection is durably published.
    GenerationValidation,
    /// Before a new provider retry series.
    BeforeStep,
    /// After source-ordered Tool settlement.
    AfterTools,
    /// Pure domain changes committed together with one `ToolResult`.
    ToolSettlement,
    /// Before Tool approval or execution.
    ToolPolicy,
    /// Around the admitted body, inside retained execution.
    ToolAround,
    /// Explicit Session command dispatch, outside the execution loop.
    Command,
    /// Disposable extension view over a captured Session state.
    Projection,
    /// Finite resource discovery or body reads outside execution.
    ResourceRead,
    /// Pure initial-domain transformation at an immutable fork cut.
    ForkTransform,
}

/// One narrow callback registered in an Agent-only composition.
#[derive(Clone, Debug)]
pub enum ContributionKind {
    /// Loads and validates candidate private state without business effects.
    GenerationValidation(Arc<dyn crate::GenerationValidator>),
    /// Staged context, domain and Tool-subset preparation.
    BeforeStep(Arc<dyn super::BeforeStepContributor>),
    /// Current guidance for the selected Tools, after all filters.
    ToolInstructions(Arc<dyn super::ToolInstructions>),
    /// Model context input producer.
    Context(Arc<dyn ContextContributor>),
    /// Turn-local observation of direct calls without Domain authority.
    ToolAdvice(Arc<dyn super::ToolAdvisor>),
    /// Consumer of a durably settled Tool batch.
    PostTool(super::PostToolScope, Arc<dyn PostToolContributor>),
    /// Pure prepublication result/domain settlement.
    ToolSettlement(
        super::ToolSettlementScope,
        Arc<dyn ToolSettlementContributor>,
    ),
    /// Monotone prepared-Tool policy.
    ToolPolicy(super::ToolPolicyScope, Arc<dyn ToolPolicy>),
    /// Awaited native execution wrapper with a consuming continuation.
    ToolAround(Arc<dyn crate::ToolAroundContributor>),
    /// Effect-free Session command with bounded discovery metadata.
    Command(crate::SessionCommandRegistration),
    /// Read-only complete Session view, isolated from other projection failures.
    Projection(Arc<dyn crate::SessionProjection>),
    /// Bounded resource reader captured in this exact generation.
    ResourceRead(Arc<dyn crate::SessionResourceReader>),
    /// Initial-state transform for domains that cannot copy a selected history cut.
    ForkTransform(Arc<dyn super::ForkTransform>),
}

/// Stable identity, explicit priority and one callback.
#[derive(Clone, Debug)]
pub struct ContributionRegistration {
    id: ContributionId,
    priority: i32,
    kind: ContributionKind,
}

impl ContributionRegistration {
    /// Declares a contribution without acquiring lifecycle authority.
    pub const fn new(id: ContributionId, priority: i32, kind: ContributionKind) -> Self {
        Self { id, priority, kind }
    }
    /// Returns stable business identity, the final ordering tie break.
    pub const fn id(&self) -> &ContributionId {
        &self.id
    }
    /// Returns explicit primary sort priority (lower values run first).
    pub const fn priority(&self) -> i32 {
        self.priority
    }
    /// Borrows the exact frozen callback.
    pub const fn kind(&self) -> &ContributionKind {
        &self.kind
    }
    /// Returns its framework stage.
    pub const fn stage(&self) -> ContributionStage {
        match self.kind {
            ContributionKind::GenerationValidation(_) => ContributionStage::GenerationValidation,
            ContributionKind::Context(_)
            | ContributionKind::BeforeStep(_)
            | ContributionKind::ToolInstructions(_) => ContributionStage::BeforeStep,
            ContributionKind::PostTool(..) | ContributionKind::ToolAdvice(_) => {
                ContributionStage::AfterTools
            }
            ContributionKind::ToolSettlement(..) => ContributionStage::ToolSettlement,
            ContributionKind::ToolPolicy(..) => ContributionStage::ToolPolicy,
            ContributionKind::ToolAround(_) => ContributionStage::ToolAround,
            ContributionKind::Command(_) => ContributionStage::Command,
            ContributionKind::Projection(_) => ContributionStage::Projection,
            ContributionKind::ResourceRead(_) => ContributionStage::ResourceRead,
            ContributionKind::ForkTransform(_) => ContributionStage::ForkTransform,
        }
    }
}

/// Immutable callbacks captured with the same generation as Tools and domain codecs.
#[derive(Clone, Debug, Default)]
pub struct ContributionCatalog {
    entries: Arc<[ContributionRegistration]>,
}

impl ContributionCatalog {
    /// Freezes admitting registrations at one composition-order publication boundary.
    /// Existing pins retain this captured order and callbacks after owner withdrawal.
    ///
    /// # Errors
    /// Rejects duplicate identities, capacity, or positions from different Runtimes.
    pub fn freeze(
        mut entries: Vec<(ContributionRegistration, RegistrationPosition)>,
    ) -> ContributionResult<Self> {
        if rsi_counters::observe!(Budgets, entries.len() > MAXIMUM_AGENT_CONTRIBUTIONS) {
            return Err(ContributionError::Capacity);
        }
        entries.retain(|(_, position)| position.is_admitting());
        let mut ids = BTreeSet::new();
        let mut command_names = BTreeSet::new();
        for (entry, _) in &entries {
            if !ids.insert(entry.id()) {
                return Err(ContributionError::Duplicate(entry.id().clone()));
            }
            if let ContributionKind::Command(command) = entry.kind()
                && (command.descriptor().id() != entry.id()
                    || !command_names.insert(command.descriptor().name()))
            {
                return Err(ContributionError::Invalid(
                    "command identity mismatch or duplicate name".into(),
                ));
            }
        }
        let positions: Vec<_> = entries
            .iter()
            .map(|(_, position)| position.clone())
            .collect();
        let snapshot = RegistrationOrderSnapshot::capture(&positions)
            .map_err(|_| ContributionError::RegistrationUnavailable)?;
        let mut ranked: Vec<_> = entries.into_iter().zip(snapshot.ranks()).collect();
        ranked.sort_by(|((a, _), rank_a), ((b, _), rank_b)| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| rank_a.compare_position(rank_b))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(Self {
            entries: ranked.into_iter().map(|((entry, _), _)| entry).collect(),
        })
    }
    /// Borrows all callbacks in frozen execution order.
    pub fn entries(&self) -> &[ContributionRegistration] {
        &self.entries
    }

    /// Selects policies in frozen order using the actual prepared name.
    pub fn tool_policies<'a>(
        &'a self,
        name: &'a str,
    ) -> impl Iterator<Item = (&'a ContributionId, &'a dyn ToolPolicy)> {
        self.entries
            .iter()
            .filter_map(move |entry| match entry.kind() {
                ContributionKind::ToolPolicy(scope, policy) if scope.matches(name) => {
                    Some((entry.id(), policy.as_ref()))
                }
                _ => None,
            })
    }

    /// Lists public session commands in this generation's frozen order.
    pub fn command_descriptors(&self) -> Vec<SessionCommandDescriptor> {
        self.entries
            .iter()
            .filter_map(|entry| match entry.kind() {
                ContributionKind::Command(command) if command.is_application() => {
                    Some(command.descriptor().clone())
                }
                _ => None,
            })
            .collect()
    }
}

/// Write-only callback admission for one unpublished Agent generation.
pub trait ContributionRegistrar: fmt::Debug + Send + Sync + 'static {
    /// Installs exact undo before publication under the caller's Meta generation.
    ///
    /// # Errors
    /// Rejects closed stages, duplicates, capacity or unavailable registration ownership.
    fn register(
        &self,
        context: &RegistrationContext,
        contribution: ContributionRegistration,
    ) -> ContributionResult<RegistrationLease>;
}

/// Nominal Local contract for the unpublished callback registrar.
#[derive(Debug)]
pub struct ContributionRegistrarContract;
impl LocalContract for ContributionRegistrarContract {
    const KEY: &'static str = "rsi.agent.contribution.registrar";
    type Service = dyn ContributionRegistrar;
}
