//! Product-owned first-use directory policy; Workspace remains a registry.
use async_trait::async_trait;
use rsi_agent_store_protocol::{SessionStore, SessionStoreContract};
use rsi_api_protocol::{ApiError, ApiRegistrarContract, CallOrigin, json_handler};
use rsi_configuration_access::{ConfigurationAccess, ConfigurationAccessContract};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_storage_domain::{Domain, DomainFacilityContract, DomainSpec, Schema};
use rsi_workspace_protocol::{
    WorkspaceError, WorkspaceId, WorkspaceIngress, WorkspaceIngressContract, WorkspaceRecord,
    WorkspaceRegistry, WorkspaceRegistryContract,
};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::Mutex;

#[cfg(test)]
mod tests;

fn create_default_directory(documents: &std::path::Path) -> std::io::Result<()> {
    use rsi_files_native_fs::{
        DirectoryCreationError, create_directory_no_follow, open_absolute_directory_no_follow,
        open_relative_directory_no_follow,
    };
    let mut parent = open_absolute_directory_no_follow(documents)?;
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
    }
    Ok(())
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
const STORAGE_VERSION: u32 = 3;
struct Owner {
    documents: Option<PathBuf>,
    domain: Domain,
    workspace: Arc<dyn WorkspaceRegistry>,
    ingress: Arc<dyn WorkspaceIngress>,
    store: Arc<dyn SessionStore>,
    access: Arc<ConfigurationAccess>,
    receipt: Mutex<Option<Arc<WorkspaceId>>>,
}

impl Owner {
    async fn has_sessions(&self) -> rsi_api_protocol::Result<bool> {
        Ok(!self
            .store
            .list_sessions(None, 1)
            .await
            .map_err(read_failure)?
            .sessions
            .is_empty())
    }

    async fn initialize(
        self: Arc<Self>,
        origin: CallOrigin,
    ) -> rsi_api_protocol::Result<std::result::Result<Option<WorkspaceRecord>, String>> {
        let _grant = self.access.admit(&origin)?;
        let selected = self.ingress.scoped(origin);
        let mut receipt = self.receipt.lock().await;
        if let Some(saved) = receipt.clone() {
            drop(receipt);
            return match selected.get(&saved).await {
                Ok(record)
                    if record.coordinates.location()
                        == &rsi_workspace_protocol::ExecutionLocation::Local =>
                {
                    Ok(Ok(Some(record)))
                }
                Ok(_) => Err(read_failure("Default workspace must be local")),
                Err(WorkspaceError::Unknown(_)) => Ok(Ok(None)),
                Err(error) => Ok(Err(error.to_string())),
            };
        }
        let Some(documents) = &self.documents else {
            return Ok(Ok(None));
        };
        let path = documents.join("RSIversi/default-workspace");
        let existing = self.workspace.list(None, 2).await.map_err(read_failure)?;
        let record = if existing.records.is_empty() {
            if self.has_sessions().await? {
                return Ok(Ok(None));
            }
            let directory = documents.clone();
            let created = tokio::task::spawn_blocking(move || create_default_directory(&directory))
                .await
                .map_err(|_| ApiError::OutcomeUnknown)?;
            if let Err(error) = created {
                return Ok(Err(format!(
                    "Default workspace directory could not be opened: {}",
                    error.kind()
                )));
            }
            // Registration and history can change while the directory is created.
            if !self
                .workspace
                .list(None, 1)
                .await
                .map_err(read_failure)?
                .records
                .is_empty()
                || self.has_sessions().await?
            {
                return Ok(Ok(None));
            }
            match selected.get_or_create(&path).await {
                Ok(record) => record,
                Err(error) => return Ok(Err(error.to_string())),
            }
        } else {
            // Recover a prior registration interrupted before receipt publication.
            let Ok(canonical) = tokio::fs::canonicalize(&path).await else {
                return Ok(Ok(None));
            };
            let canonical = rsi_workspace_protocol::canonical_native_path(canonical);
            let Some(record) = existing.records.into_iter().find(|record| {
                record.coordinates.location() == &rsi_workspace_protocol::ExecutionLocation::Local
                    && canonical == std::path::Path::new(record.coordinates.path())
            }) else {
                return Ok(Ok(None));
            };
            record
        };
        *receipt = Some(
            self.domain
                .global::<WorkspaceId>()
                .map_err(read_failure)?
                .set(record.id.clone())
                .await
                .map_err(|_| ApiError::OutcomeUnknown)?,
        );
        Ok(Ok(Some(record)))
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
            .requiring_local::<DomainFacilityContract>()
            .requiring_local::<WorkspaceRegistryContract>()
            .requiring_local::<WorkspaceIngressContract>()
            .requiring_local::<SessionStoreContract>()
            .requiring_local::<ConfigurationAccessContract>()
            .requiring_local::<ApiRegistrarContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let domain = plan
            .local::<DomainFacilityContract>()?
            .open(
                DomainSpec {
                    id: "rsi.workspace-default".into(),
                    backend: "base".into(),
                    version: STORAGE_VERSION,
                    maximum_records: 1,
                    maximum_bytes: 128 * 1024,
                    ..DomainSpec::default()
                },
                Schema::default()
                    .global::<WorkspaceId>()
                    .map_err(|error| MetaError::Activation(error.to_string()))?,
            )
            .await
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        let receipt = domain
            .global::<WorkspaceId>()
            .and_then(|global| global.get())
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        let owner = Arc::new(Owner {
            documents: self.documents.clone(),
            domain,
            workspace: plan.local::<WorkspaceRegistryContract>()?,
            ingress: plan.local::<WorkspaceIngressContract>()?,
            store: plan.local::<SessionStoreContract>()?,
            access: plan.local::<ConfigurationAccessContract>()?,
            receipt: Mutex::new(receipt),
        });
        let service = owner.clone();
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
                    owner.domain.close().await;
                    Ok(())
                })
            }),
        )
    }
}

#[cfg(test)]
rsi_persistence_testkit::payload_contract!(
    persistence_default_workspace,
    WorkspaceId,
    STORAGE_VERSION,
    format!(
        "tests/fixtures/persistence/default_workspace-v{}.json",
        STORAGE_VERSION
    ),
    vec![WorkspaceId::from_bytes([2; 32])],
    |path, _| {
        let fixture: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        for value in fixture["payload"]["samples"].as_array().unwrap() {
            assert!(serde_json::from_str::<WorkspaceId>(value.as_str().unwrap()).is_err());
        }
    }
);
