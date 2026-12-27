use crate::LocalSessionService;
use async_trait::async_trait;
use rsi_agent_composition_protocol::AgentCompositionContract;
use rsi_agent_store_protocol::SessionStoreContract;
use rsi_agent_turn_protocol::{
    SessionCommandsContract, SessionProjectionsContract, TurnServiceContract,
};
use rsi_ai_protocol::{ImageCallContract, LanguageCallContract};
use rsi_media_protocol::MediaContract;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_session_protocol::{
    AgentSettingsContract, SessionApprovalControlContract, SessionContract, SessionIngressContract,
    SessionReadContract, SessionTurnIngressContract,
};
use rsi_user_questions_protocol::UserQuestionsContract;
use rsi_workspace_protocol::WorkspaceRegistryContract;
use std::sync::Arc;

/// Ordinary owner of one native Session domain service generation.
#[derive(Clone, Debug)]
pub struct SessionFactory {
    browser_slot: &'static str,
}
impl SessionFactory {
    /// Binds Host operator controls to the composition's managed browser identity.
    pub const fn new(browser_slot: &'static str) -> Self {
        Self { browser_slot }
    }
}

#[async_trait]
impl PluginFactory for SessionFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() {
            return Err(MetaError::InvalidInput(
                "Session configuration must be null".into(),
            ));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<rsi_execution::ExecutionResolverContract>()
            .requiring_local::<rsi_pty_protocol::PtyProviderContract>()
            .requiring_local::<rsi_sandbox::SandboxContract>()
            .requiring_local::<TurnServiceContract>()
            .requiring_local::<rsi_agent_turn_protocol::TurnJobsContract>()
            .requiring_local::<SessionCommandsContract>()
            .requiring_local::<rsi_agent_turn_protocol::SessionContinuationsContract>()
            .requiring_local::<rsi_goal::GoalControllerContract>()
            .requiring_local::<SessionProjectionsContract>()
            .requiring_local::<rsi_agent_turn_protocol::SessionResourcesContract>()
            .requiring_local::<SessionStoreContract>()
            .requiring_local::<rsi_agent_context::ContextBudgetContract>()
            .requiring_local::<rsi_agent_references::ReferencesContract>()
            .requiring_local::<AgentCompositionContract>()
            .requiring_local::<WorkspaceRegistryContract>()
            .requiring_local::<AgentSettingsContract>()
            .requiring_local::<LanguageCallContract>()
            .requiring_local::<ImageCallContract>()
            .requiring_local::<MediaContract>()
            .requiring_local::<SessionApprovalControlContract>()
            .requiring_local::<UserQuestionsContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let service = LocalSessionService::new(
            plan.context().runtime().execution().clone(),
            plan.local::<SessionCommandsContract>()?,
            plan.local::<SessionProjectionsContract>()?,
            plan.local::<TurnServiceContract>()?,
            plan.local::<SessionStoreContract>()?,
            plan.local::<rsi_agent_context::ContextBudgetContract>()?
                .as_ref()
                .clone(),
            plan.local::<AgentCompositionContract>()?,
            plan.local::<WorkspaceRegistryContract>()?,
            plan.local::<AgentSettingsContract>()?,
            plan.local::<LanguageCallContract>()?,
            plan.local::<ImageCallContract>()?,
            plan.local::<MediaContract>()?,
            plan.local::<SessionApprovalControlContract>()?,
        )
        .with_files({
            let context = plan.context().clone();
            move || context.lookup_local::<rsi_media_protocol::FileReadContract>()
        })
        .with_protection(Arc::new({
            let context = plan.context().clone();
            rsi_session_protocol::SessionProtectionLookup::new(move || {
                context.lookup_local::<rsi_session_protocol::SessionProtectionContract>()
            })
        }))
        .with_execution(plan.local::<rsi_execution::ExecutionResolverContract>()?)
        .with_terminals(
            plan.local::<rsi_pty_protocol::PtyProviderContract>()?,
            plan.local::<rsi_sandbox::SandboxContract>()?,
        )
        .with_resources(plan.local::<rsi_agent_turn_protocol::SessionResourcesContract>()?)
        .with_references(plan.local::<rsi_agent_references::ReferencesContract>()?)
        .with_questions(Some(plan.local::<UserQuestionsContract>()?))
        .with_jobs(plan.local::<rsi_agent_turn_protocol::TurnJobsContract>()?)
        .with_goals(
            plan.local::<rsi_goal::GoalControllerContract>()?,
            plan.local::<rsi_agent_turn_protocol::SessionContinuationsContract>()?,
        );
        let context = plan.context().clone();
        let service = service.with_purge_cleanup(move || {
            context.lookup_local::<rsi_session_protocol::SessionPurgeCleanupContract>()
        });
        let context = plan.context().clone();
        let service =
            service.with_spill(move || context.lookup_local::<rsi_spill::SpillStoreContract>());
        let mut service = service;
        service.plugin_context = Some(plan.context().clone());
        service.browser_slot = Some(self.browser_slot);
        let service = Arc::new(service);
        let frozen_supply = plan
            .context()
            .provide_local::<rsi_session_protocol::FrozenSessionOwnerContract>(service.clone())?;
        plan.defer(
            "withdraw frozen Session owner",
            Box::new(move || {
                Box::pin(async move {
                    drop(frozen_supply);
                    Ok(())
                })
            }),
        )?;
        let cleanup = service.clone();
        plan.defer(
            "stop Session drafts",
            Box::new(move || {
                Box::pin(async move { cleanup.stop().await.map_err(|error| error.to_string()) })
            }),
        )?;
        let supply = plan
            .context()
            .provide_local::<SessionContract>(service.clone())?;
        let ingress = plan
            .context()
            .provide_local::<SessionIngressContract>(service.clone())?;
        let turn_ingress = plan
            .context()
            .provide_local::<SessionTurnIngressContract>(service.clone())?;
        let reads = plan
            .context()
            .provide_local::<SessionReadContract>(service.clone())?;
        let environment = plan
            .context()
            .provide_local::<rsi_agent_turn_protocol::WorkspaceEnvironmentContract>(
                service.clone(),
            )?;
        let drafts = plan
            .context()
            .provide_local::<rsi_session_protocol::SessionDraftControlContract>(service)?;
        plan.defer(
            "withdraw Session",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    drop(ingress);
                    drop(turn_ingress);
                    drop(reads);
                    drop(drafts);
                    drop(environment);
                    Ok(())
                })
            }),
        )
    }
}
