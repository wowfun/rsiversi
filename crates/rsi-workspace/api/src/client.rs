use crate::wire::{
    CheckFoldersRequest, Failure, FindRequest, IdRequest, InsertBeforeRequest, ListRequest,
    Operation, RegisterRequest, UpdateRequest,
};
use async_trait::async_trait;
use rsi_api_protocol::{ApiClient, ApiClientContract, ApiError, call_json};
use rsi_meta::{ActivationPlan, ConfigValue, PluginFactory, PreparedActivation};
use rsi_workspace_protocol::{
    MAXIMUM_WORKSPACES_PER_PAGE, Result, WorkspaceCursor, WorkspaceDisplayOrder, WorkspaceError,
    WorkspaceId, WorkspacePage, WorkspaceRecord, WorkspaceRegistry, WorkspaceRegistryContract,
    WorkspaceStatus, validate_registration_path,
};
use serde::{Serialize, de::DeserializeOwned};
use std::{path::Path, sync::Arc};

/// Workspace proxy retaining one negotiated generic API client generation.
#[derive(Debug)]
pub struct WorkspaceClient {
    api: Arc<dyn ApiClient>,
}
impl WorkspaceClient {
    /// Creates a typed proxy; availability is resolved when each operation is called.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self { api }
    }
    async fn call<I: Serialize + Sync, O: DeserializeOwned>(
        &self,
        operation: Operation,
        input: &I,
    ) -> Result<O> {
        call_json::<_, O, Failure>(self.api.as_ref(), &operation.spec(), input)
            .await
            .map_err(WorkspaceError::Api)?
            .map_err(WorkspaceError::from)
    }
}
#[async_trait]
impl WorkspaceRegistry for WorkspaceClient {
    async fn display_order(&self) -> Result<WorkspaceDisplayOrder> {
        let order: WorkspaceDisplayOrder = self
            .call(Operation::DisplayOrder, &serde_json::json!({}))
            .await?;
        order.validate()?;
        Ok(order)
    }
    async fn insert_before(
        &self,
        id: &WorkspaceId,
        before: Option<&WorkspaceId>,
    ) -> Result<WorkspaceDisplayOrder> {
        let order: WorkspaceDisplayOrder = self
            .call(
                Operation::InsertBefore,
                &InsertBeforeRequest {
                    id: id.clone(),
                    before: before.cloned(),
                },
            )
            .await?;
        order.validate().map_err(crate::wire::invalid_record)?;
        let moved = order.ids.iter().position(|value| value == id);
        let expected = match before {
            Some(anchor) if anchor == id => moved,
            Some(anchor) => order
                .ids
                .iter()
                .position(|value| value == anchor)
                .and_then(|index| index.checked_sub(1)),
            None => order.ids.len().checked_sub(1),
        };
        if moved.is_none() || moved != expected {
            return Err(WorkspaceError::Api(ApiError::OutcomeUnknown));
        }
        Ok(order)
    }
    async fn order_seed(&self) -> Result<rsi_workspace_protocol::WorkspaceOrderSeed> {
        let seed: rsi_workspace_protocol::WorkspaceOrderSeed = self
            .call(Operation::OrderSeed, &serde_json::json!({}))
            .await?;
        seed.validate()?;
        Ok(seed)
    }
    async fn get(&self, id: &WorkspaceId) -> Result<WorkspaceRecord> {
        let record: WorkspaceRecord = self
            .call(Operation::Get, &IdRequest { id: id.clone() })
            .await?;
        record.validate()?;
        if record.id != *id {
            return Err(WorkspaceError::Corrupt(
                "Workspace response changed the requested identity".into(),
            ));
        }
        Ok(record)
    }
    async fn find(
        &self,
        key: &rsi_workspace_protocol::WorkspaceKey,
    ) -> Result<Option<WorkspaceRecord>> {
        let record: Option<WorkspaceRecord> = self
            .call(Operation::Find, &FindRequest { key: key.clone() })
            .await?;
        if let Some(record) = &record {
            record.validate()?;
            if rsi_workspace_protocol::WorkspaceKey::from_coordinates(&record.coordinates) != *key {
                return Err(WorkspaceError::Corrupt(
                    "Workspace response changed the requested coordinates".into(),
                ));
            }
        }
        Ok(record)
    }
    async fn list(&self, after: Option<WorkspaceCursor>, limit: usize) -> Result<WorkspacePage> {
        if !(1..=MAXIMUM_WORKSPACES_PER_PAGE).contains(&limit) {
            return Err(WorkspaceError::InvalidInput(
                "workspace page limit must be 1..=256".into(),
            ));
        }
        let page: WorkspacePage = self
            .call(
                Operation::List,
                &ListRequest {
                    after,
                    limit,
                    include_order: false,
                },
            )
            .await?;
        page.validate(after, limit)?;
        Ok(page)
    }
    async fn register_at(
        &self,
        location: &rsi_workspace_protocol::ExecutionLocation,
        path: &Path,
        accepted_installation_paths: Vec<String>,
    ) -> Result<WorkspaceRecord> {
        validate_registration_path(location, path)?;
        let record: WorkspaceRecord = self
            .call(
                Operation::Register,
                &RegisterRequest {
                    location: location.clone(),
                    path: path.into(),
                    accepted_installation_paths,
                },
            )
            .await?;
        record.validate().map_err(crate::wire::invalid_record)?;
        if record.coordinates.location() != location {
            return Err(WorkspaceError::Api(ApiError::OutcomeUnknown));
        }
        Ok(record)
    }
    async fn status(&self, id: &WorkspaceId) -> Result<WorkspaceStatus> {
        self.call(Operation::Status, &IdRequest { id: id.clone() })
            .await
    }
    async fn update(
        &self,
        id: &WorkspaceId,
        name: Option<rsi_workspace_protocol::WorkspaceName>,
        folders: Option<Vec<String>>,
        accepted_installation_paths: Vec<String>,
    ) -> Result<WorkspaceRecord> {
        let request = UpdateRequest {
            id: id.clone(),
            name,
            folders,
            accepted_installation_paths,
        };
        let record: WorkspaceRecord = self.call(Operation::Update, &request).await?;
        record.validate().map_err(crate::wire::invalid_record)?;
        if record.id != *id
            || request
                .name
                .is_some_and(|name| record.display_title() != name.as_str())
            || request
                .folders
                .is_some_and(|folders| record.extra_paths.len() + 1 != folders.len())
        {
            return Err(WorkspaceError::Api(ApiError::OutcomeUnknown));
        }
        Ok(record)
    }
    async fn check_folders(
        &self,
        id: &WorkspaceId,
        folders: Vec<String>,
    ) -> Result<rsi_workspace_protocol::WorkspaceFolderCheck> {
        let count = folders.len();
        let check: rsi_workspace_protocol::WorkspaceFolderCheck = self
            .call(
                Operation::CheckFolders,
                &CheckFoldersRequest {
                    id: id.clone(),
                    folders,
                },
            )
            .await?;
        if check.statuses.len() != count
            || check.inside_installation_directory.len() > count
            || !crate::wire::valid_installation_paths(&check.inside_installation_directory)
        {
            return Err(WorkspaceError::Corrupt("wrong status count".into()));
        }
        Ok(check)
    }
    async fn delete_registration(&self, id: &WorkspaceId) -> Result<bool> {
        self.call(Operation::Delete, &IdRequest { id: id.clone() })
            .await
    }
}

/// Ordinary Meta client plugin, independent of rendering or native Workspace providers.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceClientFactory;
#[async_trait]
impl PluginFactory for WorkspaceClientFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        crate::empty(config)?;
        Ok(PreparedActivation::new(ConfigValue::Null).requiring_local::<ApiClientContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let client = WorkspaceClient::new(plan.local::<ApiClientContract>()?);
        plan.provide_local::<WorkspaceRegistryContract>(Arc::new(client))
    }
}
