use async_trait::async_trait;
use rsi_api::ApiRegistry;
use rsi_api_protocol::{
    ApiClient, ApiDispatch, ApiError, ApiOutput, ByteBudget, CallOrigin, ConnectionDescription,
    EndpointId, HostEpoch, OperationClass, OperationSpec, RetainedBytes,
};
use rsi_meta::Execution;
use rsi_workspace_api::{WorkspaceApi, WorkspaceClient};
use rsi_workspace_protocol::*;
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Clone, Debug)]
struct Provider {
    writes: Arc<AtomicUsize>,
    bad_record: bool,
}
#[async_trait]
impl WorkspaceRegistry for Provider {
    async fn find(&self, _: &WorkspaceKey) -> Result<Option<WorkspaceRecord>> {
        Ok(self.bad_record.then(|| {
            WorkspaceRecord::new(
                WorkspaceId::parse("a".repeat(64)).unwrap(),
                ExecutionCoordinates::new(ExecutionLocation::Local, "/different").unwrap(),
            )
        }))
    }

    async fn display_order(
        &self,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceDisplayOrder> {
        Ok(WorkspaceDisplayOrder { ids: vec![] })
    }
    async fn insert_before(
        &self,
        _: &rsi_workspace_protocol::WorkspaceId,
        _: Option<&rsi_workspace_protocol::WorkspaceId>,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceDisplayOrder> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        if self.bad_record {
            Ok(WorkspaceDisplayOrder { ids: vec![] })
        } else {
            Err(WorkspaceError::Storage(
                "order reply was lost after write".into(),
            ))
        }
    }

    async fn check_folders(
        &self,
        _: &rsi_workspace_protocol::WorkspaceId,
        _: Vec<String>,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceFolderCheck> {
        unreachable!("folder checks are not used by this fixture")
    }
    async fn update(
        &self,
        id: &WorkspaceId,
        name: Option<rsi_workspace_protocol::WorkspaceName>,
        _: Option<Vec<String>>,
        _: Vec<String>,
    ) -> Result<WorkspaceRecord> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        if self.bad_record {
            let coordinates = ExecutionCoordinates::new(
                ExecutionLocation::Local,
                if cfg!(windows) {
                    "C:/project"
                } else {
                    "/project"
                },
            )
            .unwrap();
            Ok(WorkspaceRecord {
                extra_paths: Vec::new(),
                environment_revision: 1,
                id: id.clone(),
                coordinates,
                name,
                created_at_ms: Some(u64::MAX),
                renamed_at_ms: None,
            })
        } else {
            Err(WorkspaceError::Storage(
                "rename reply was lost after write".into(),
            ))
        }
    }
    async fn order_seed(
        &self,
    ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceOrderSeed> {
        unreachable!("workspace order membership is not used by this fixture")
    }
    async fn get(&self, id: &WorkspaceId) -> Result<WorkspaceRecord> {
        Err(WorkspaceError::Unknown(id.clone()))
    }
    async fn list(&self, _: Option<WorkspaceCursor>, _: usize) -> Result<WorkspacePage> {
        Ok(WorkspacePage {
            records: vec![],
            next: None,
        })
    }
    async fn status(&self, id: &WorkspaceId) -> Result<WorkspaceStatus> {
        Err(WorkspaceError::Unknown(id.clone()))
    }
    async fn register_at(
        &self,
        _location: &rsi_workspace_protocol::ExecutionLocation,
        path: &Path,
        _: Vec<String>,
    ) -> Result<WorkspaceRecord> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        if self.bad_record {
            Ok(WorkspaceRecord {
                extra_paths: Vec::new(),
                environment_revision: 1,
                name: None,
                created_at_ms: Some(u64::MAX),
                renamed_at_ms: None,
                id: WorkspaceId::parse("0".repeat(64)).unwrap(),
                coordinates: rsi_workspace_protocol::ExecutionCoordinates::new(
                    rsi_workspace_protocol::ExecutionLocation::Local,
                    path.to_str().unwrap(),
                )
                .unwrap(),
            })
        } else {
            Err(WorkspaceError::Storage(
                "commit result was lost after write".into(),
            ))
        }
    }
    async fn delete_registration(&self, _: &WorkspaceId) -> Result<bool> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Err(WorkspaceError::Storage(
            "delete result was lost after write".into(),
        ))
    }
}
#[derive(Debug)]
struct Client {
    registry: Arc<ApiRegistry>,
    description: ConnectionDescription,
    operations: Vec<OperationSpec>,
}
#[async_trait]
impl ApiClient for Client {
    fn description(&self) -> &ConnectionDescription {
        &self.description
    }
    async fn operations(&self) -> rsi_api_protocol::Result<rsi_api_protocol::OperationCatalog> {
        rsi_api_protocol::OperationCatalog::new(self.operations.clone())
    }
    fn input_budget(&self, _: OperationClass) -> ByteBudget {
        ByteBudget::default()
    }
    async fn call(
        &self,
        operation: &OperationSpec,
        input: RetainedBytes,
    ) -> rsi_api_protocol::Result<ApiOutput> {
        self.registry
            .admit(&operation.call(), CallOrigin::Local)?
            .invoke(input)
            .await
    }
}

#[tokio::test]
async fn commit_result_loss_and_invalid_registration_reply_stay_unknown_without_replay() {
    for bad_record in [false, true] {
        let registry = Arc::new(ApiRegistry::new(Execution::native(
            tokio::runtime::Handle::current(),
        )));
        let provider = Arc::new(Provider {
            writes: Arc::new(AtomicUsize::new(0)),
            bad_record,
        });
        let endpoint = WorkspaceApi::register(registry.as_ref(), provider.clone()).unwrap();
        let operations = registry.operations().unwrap();
        let declared = rsi_workspace_api::Operation::ALL;
        assert_eq!(operations.len(), declared.len());
        for op in declared {
            assert!(operations.contains(&op.spec()));
        }
        let connection = Arc::new(Client {
            operations,
            registry: registry.clone(),
            description: ConnectionDescription {
                wire_version: rsi_api_protocol::API_WIRE_VERSION,
                endpoint_id: EndpointId::from_bytes([1; 16]),
                host_epoch: HostEpoch::from_bytes([2; 16]),
            },
        });
        let client = WorkspaceClient::new(connection);
        let found = client
            .find(&WorkspaceKey::from_coordinates(
                &ExecutionCoordinates::new(ExecutionLocation::Local, "/expected").unwrap(),
            ))
            .await;
        if bad_record {
            assert!(matches!(found, Err(WorkspaceError::Corrupt(_))));
        } else {
            assert_eq!(found.unwrap(), None);
        }
        assert!(matches!(
            client.get_or_create(Path::new("relative")).await,
            Err(WorkspaceError::InvalidInput(_))
        ));
        assert_eq!(provider.writes.load(Ordering::SeqCst), 0);
        let path = std::env::current_dir().unwrap();
        assert!(matches!(
            client.get_or_create(&path).await,
            Err(WorkspaceError::Api(ApiError::OutcomeUnknown))
        ));
        assert_eq!(provider.writes.load(Ordering::SeqCst), 1);
        let id = WorkspaceId::parse("0".repeat(64)).unwrap();
        assert!(matches!(
            client.delete_registration(&id).await,
            Err(WorkspaceError::Api(ApiError::OutcomeUnknown))
        ));
        assert_eq!(provider.writes.load(Ordering::SeqCst), 2);
        assert!(matches!(
            client
                .update(
                    &id,
                    Some(WorkspaceName::parse("Renamed").unwrap()),
                    None,
                    Vec::new()
                )
                .await,
            Err(WorkspaceError::Api(ApiError::OutcomeUnknown))
        ));
        assert_eq!(provider.writes.load(Ordering::SeqCst), 3);
        assert!(matches!(
            client.insert_before(&id, None).await,
            Err(WorkspaceError::Api(ApiError::OutcomeUnknown))
        ));
        assert_eq!(provider.writes.load(Ordering::SeqCst), 4);
        endpoint.close().await;
        registry.close().await;
    }
}

#[async_trait]
impl WorkspaceIngress for Provider {
    async fn admit_use(&self, _: &CallOrigin, _: &WorkspaceId) -> Result<Box<dyn Send + Sync>> {
        Err(WorkspaceError::Api(ApiError::Unauthorized))
    }

    async fn initialize_default(
        &self,
        _: CallOrigin,
        _: &dyn rsi_workspace_protocol::DefaultWorkspacePolicy,
    ) -> rsi_workspace_protocol::Result<Option<WorkspaceRecord>> {
        unreachable!("first use belongs to the default workspace operation")
    }
    async fn local_coordinates(
        &self,
        _: CallOrigin,
        _: &Path,
    ) -> Result<rsi_workspace_protocol::ExecutionCoordinates> {
        unreachable!("the Workspace wire API does not resolve application directories")
    }
    fn scoped(&self, _: CallOrigin) -> Arc<dyn WorkspaceRegistry> {
        Arc::new(self.clone())
    }
    async fn register_local(&self, _: CallOrigin, path: &Path) -> Result<(WorkspaceRecord, bool)> {
        self.get_or_create(path).await.map(|record| (record, true))
    }
}
