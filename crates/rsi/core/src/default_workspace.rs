//! Product-owned first-use directory policy; Workspace remains a registry.
use async_trait::async_trait;
use rsi_agent_store_protocol::{SessionStore, SessionStoreContract};
use rsi_api_protocol::{ApiError, ApiRegistrarContract, CallOrigin, json_handler};
use rsi_configuration_access::{ConfigurationAccess, ConfigurationAccessContract};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_workspace_protocol::{
    DefaultWorkspacePolicy, WorkspaceError, WorkspaceIngress, WorkspaceIngressContract,
    WorkspaceRecord,
};
use std::{path::PathBuf, sync::Arc};

#[cfg(test)]
mod tests;

fn create_default_directory(mut directory: PathBuf) -> std::io::Result<PathBuf> {
    use rsi_files_native_fs::{
        DirectoryCreationError, create_directory_no_follow, open_absolute_directory_no_follow,
        open_relative_directory_no_follow,
    };
    let mut parent = open_absolute_directory_no_follow(&directory)?;
    for name in ["RSIversi", "default-workspace"] {
        let child = match create_directory_no_follow(&parent, std::ffi::OsStr::new(name)) {
            Ok(child) => {
                child.sync_all()?;
                parent.sync_all()?;
                child
            }
            Err(DirectoryCreationError::NotCreated(error))
                if error.kind() == std::io::ErrorKind::AlreadyExists =>
            {
                open_relative_directory_no_follow(&parent, std::path::Path::new(name))?
            }
            Err(
                DirectoryCreationError::NotCreated(error) | DirectoryCreationError::Created(error),
            ) => return Err(error),
        };
        parent = child;
        directory.push(name);
    }
    Ok(directory)
}

fn read_failure(error: impl std::fmt::Display) -> ApiError {
    let mut message = error.to_string();
    let mut end = message.len().min(512);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    message.truncate(end);
    ApiError::Backend(message)
}

#[derive(Debug)]
pub(crate) struct Factory {
    pub documents: Option<PathBuf>,
}
struct Owner {
    documents: Option<PathBuf>,
    ingress: Arc<dyn WorkspaceIngress>,
    store: Arc<dyn SessionStore>,
    access: Arc<ConfigurationAccess>,
}

#[async_trait]
impl DefaultWorkspacePolicy for Owner {
    async fn has_sessions(&self) -> rsi_workspace_protocol::Result<bool> {
        self.store
            .list_sessions(None, 1)
            .await
            .map(|page| !page.sessions.is_empty())
            .map_err(|error| WorkspaceError::Api(read_failure(error)))
    }

    async fn create_directory(&self) -> rsi_workspace_protocol::Result<Option<PathBuf>> {
        let Some(directory) = &self.documents else {
            return Ok(None);
        };
        if self.has_sessions().await? {
            return Ok(None);
        }
        let directory = directory.clone();
        tokio::task::spawn_blocking(move || {
            create_default_directory(directory)
                .map(Some)
                .map_err(|error| {
                    WorkspaceError::Api(ApiError::Backend(format!(
                        "Default workspace directory could not be opened: {}",
                        error.kind()
                    )))
                })
        })
        .await
        .map_err(|_| WorkspaceError::Api(ApiError::OutcomeUnknown))?
    }
}

impl Owner {
    async fn initialize(
        self: Arc<Self>,
        origin: CallOrigin,
    ) -> rsi_api_protocol::Result<std::result::Result<Option<WorkspaceRecord>, String>> {
        let _grant = self.access.admit(&origin)?;
        match self.ingress.initialize_default(origin, self.as_ref()).await {
            Ok(record) => Ok(Ok(record)),
            Err(WorkspaceError::Api(error)) => Err(error),
            Err(error) => Ok(Err(error.to_string())),
        }
    }
}

#[async_trait]
impl PluginFactory for Factory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if config != &serde_json::json!({"documents":self.documents}) {
            return Err(MetaError::InvalidInput(
                "Default workspace policy must match captured Documents directory".into(),
            ));
        }
        Ok(PreparedActivation::new(ConfigValue::Null)
            .requiring_local::<WorkspaceIngressContract>()
            .requiring_local::<SessionStoreContract>()
            .requiring_local::<ConfigurationAccessContract>()
            .requiring_local::<ApiRegistrarContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let service = Arc::new(Owner {
            documents: self.documents.clone(),
            ingress: plan.local::<WorkspaceIngressContract>()?,
            store: plan.local::<SessionStoreContract>()?,
            access: plan.local::<ConfigurationAccessContract>()?,
        });
        let registration = plan
            .local::<ApiRegistrarContract>()?
            .register(
                rsi_workspace_default_api::operation(),
                json_handler(move |context, _: rsi_workspace_default_api::Initialize| {
                    service.clone().initialize(context.origin)
                }),
            )
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        plan.defer(
            "drain default workspace initialization",
            Box::new(move || {
                Box::pin(async move {
                    registration.close().await;
                    Ok(())
                })
            }),
        )
    }
}
