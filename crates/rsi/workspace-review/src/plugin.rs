use crate::{WorkspaceReview, git::Git, owner::Observer, scratch_root::Root};
use async_trait::async_trait;
use rsi_agent_turn_protocol::TurnServiceContract;
use rsi_api_protocol::{ApiError, ApiRegistrarContract, ApiRegistration, json_handler};
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use rsi_workspace_review_api::{ConversationIdentity, Reply, Request};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc};
use tokio_util::task::TaskTracker;
fn meta(e: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(e.to_string())
}
/// Local owner of finite workspace execution evidence.
#[derive(Debug)]
pub struct WorkspaceReviewContract;
impl LocalContract for WorkspaceReviewContract {
    const KEY: &'static str = "rsi.workspace-review";
    type Service = WorkspaceReview;
}
/// Product plugin for isolated Git captures and changed-Turn markers.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceReviewFactory;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    directory: PathBuf,
    program: PathBuf,
}
#[async_trait]
impl PluginFactory for WorkspaceReviewFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let input: Config = Config::deserialize(config).map_err(meta)?;
        if !input.directory.is_absolute() || !input.program.is_absolute() {
            return Err(meta("review scratch and Git executable must be absolute"));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<TurnServiceContract>()
            .requiring_local::<rsi_process::ProcessContract>()
            .requiring_local::<rsi_sandbox::SandboxContract>()
            .requiring_local::<rsi_files_protocol::FilesContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let input: Config =
            serde::Deserialize::deserialize(plan.config().as_ref()).map_err(meta)?;
        let root = Root::open(input.directory).await.map_err(meta)?;
        let git = Git {
            process: plan.local::<rsi_process::ProcessContract>()?,
            sandbox: plan.local::<rsi_sandbox::SandboxContract>()?,
            files: plan.local::<rsi_files_protocol::FilesContract>()?,
            program: input.program,
            quota: Arc::new(tokio::sync::Semaphore::new(1024 * 1024 * 1024)),
            tasks: TaskTracker::new(),
        };
        let owner = WorkspaceReview::open(
            plan.local::<TurnServiceContract>()?,
            root,
            git,
            plan.context().runtime().execution().clone(),
        );
        let observer: Arc<dyn rsi_agent_turn_protocol::ExecutionObserver> =
            Arc::new(Observer(owner.clone()));
        let observation = plan
            .context()
            .provide_local::<rsi_agent_turn_protocol::ExecutionObserverContract>(observer)?;
        let supply = plan
            .context()
            .provide_local::<WorkspaceReviewContract>(owner.clone())?;
        plan.defer(
            "drain workspace review",
            Box::new(move || {
                Box::pin(async move {
                    drop((supply, observation));
                    owner.close().await;
                    Ok(())
                })
            }),
        )
    }
}
/// Read API adapter independently reauthorizing every requested source.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceReviewApiFactory;
#[derive(Serialize)]
enum Never {}

struct ReviewReads {
    owner: Arc<WorkspaceReview>,
    sessions: Arc<dyn rsi_session_protocol::SessionReads>,
    workspaces: Arc<dyn rsi_workspace_protocol::WorkspaceRegistry>,
    external: Arc<dyn rsi_acp_protocol::service::ExternalConversations>,
    execution: Arc<dyn rsi_execution::ExecutionResolver>,
    store: Arc<dyn rsi_agent_store_protocol::SessionStore>,
    budget: rsi_api_protocol::ByteBudget,
}

impl ReviewReads {
    async fn read(
        &self,
        context: rsi_api_protocol::ApiContext,
        request: Request,
    ) -> rsi_api_protocol::Result<Reply> {
        request.validate()?;
        let scope = request.scope();
        let workspace = self
            .workspaces
            .find(&scope.workspace)
            .await
            .map_err(|_| ApiError::Unavailable)?
            .ok_or(ApiError::Unavailable)?;
        match &scope.conversation {
            ConversationIdentity::Native(id) => {
                let lease = self
                    .sessions
                    .acquire(context.origin, id)
                    .await
                    .map_err(|_| ApiError::Unavailable)?;
                if lease.header().coordinates() != &workspace.coordinates {
                    return Err(ApiError::Invalid("review source outside workspace".into()));
                }
                tokio::select! {
                    biased;
                    () = lease.fence().retired() => Err(ApiError::Unavailable),
                    () = context.retiring.cancelled() => Err(ApiError::ShuttingDown),
                    reply = crate::journal::stored(
                        &self.owner, self.store.as_ref(), &self.budget,
                        lease.header().session_id(), request, &context.retiring,
                    ) => reply,
                }
            }
            ConversationIdentity::External(id) => {
                let _admission = self
                    .execution
                    .admit(&context.origin, workspace.coordinates.location())?;
                let coordinates = rsi_workspace_protocol::ExecutionCoordinates::new(
                    rsi_workspace_protocol::ExecutionLocation::Local,
                    self.external
                        .view(id)
                        .await
                        .map_err(|_| ApiError::Unavailable)?
                        .snapshot
                        .cwd,
                )
                .map_err(|_| ApiError::Unavailable)?;
                if workspace.coordinates != coordinates {
                    return Err(ApiError::Invalid("review source outside workspace".into()));
                }
                self.owner.current(&request, &context.retiring)
            }
        }
    }
}

#[async_trait]
impl PluginFactory for WorkspaceReviewApiFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(meta("workspace review API config must be null"));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<WorkspaceReviewContract>()
            .requiring_local::<rsi_session_protocol::SessionReadContract>()
            .requiring_local::<ApiRegistrarContract>()
            .requiring_local::<rsi_execution::ExecutionResolverContract>()
            .requiring_local::<rsi_workspace_protocol::WorkspaceRegistryContract>()
            .requiring_local::<rsi_agent_store_protocol::SessionStoreContract>()
            .requiring_local::<rsi_acp_protocol::service::ExternalConversationsContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let reads = Arc::new(ReviewReads {
            owner: plan.local::<WorkspaceReviewContract>()?,
            sessions: plan.local::<rsi_session_protocol::SessionReadContract>()?,
            workspaces: plan.local::<rsi_workspace_protocol::WorkspaceRegistryContract>()?,
            external: plan.local::<rsi_acp_protocol::service::ExternalConversationsContract>()?,
            execution: plan.local::<rsi_execution::ExecutionResolverContract>()?,
            store: plan.local::<rsi_agent_store_protocol::SessionStoreContract>()?,
            budget: rsi_api_protocol::ByteBudget::new(
                8 * rsi_agent_session_protocol::MAXIMUM_REVIEW_BYTES,
            )
            .map_err(meta)?,
        });
        let registrar = plan.local::<ApiRegistrarContract>()?;
        let mut registrations = Vec::new();
        for spec in rsi_workspace_review_api::operations() {
            let reads = Arc::clone(&reads);
            let expected = spec.id.name().to_owned();
            let handler = json_handler(move |context, request: Request| {
                let matches = request.name() == expected;
                let reads = Arc::clone(&reads);
                async move {
                    if !matches {
                        return Err(ApiError::Invalid("review operation mismatch".into()));
                    }
                    reads.read(context, request).await.map(Ok::<_, Never>)
                }
            });
            registrations.push(registrar.register(spec, handler).map_err(meta)?);
        }
        plan.defer(
            "withdraw workspace review API",
            Box::new(move || {
                Box::pin(async move {
                    futures_util::future::join_all(
                        registrations.into_iter().map(ApiRegistration::close),
                    )
                    .await;
                    Ok(())
                })
            }),
        )
    }
}
