use crate::wire::{
    CheckFoldersRequest, FindRequest, IdRequest, InsertBeforeRequest, ListRequest, Operation,
    RegisterRequest, UpdateRequest, result,
};
use async_trait::async_trait;
use futures_util::StreamExt as _;
use rsi_api_protocol::{
    ApiContext, ApiError, ApiHandler, ApiMessage, ApiOutput, ApiRegistrar, ApiRegistrarContract,
    ApiRegistration, ApiResponseCapacity, ApiStream, Result, RetainedBytes, json_handler,
};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_workspace_protocol::{WorkspaceIngress, WorkspaceIngressContract};
use std::sync::Arc;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(serde::Serialize)]
struct Listing {
    #[serde(flatten)]
    page: rsi_workspace_protocol::WorkspacePage,
    #[serde(skip_serializing_if = "Option::is_none")]
    display_order: Option<Vec<rsi_workspace_protocol::WorkspaceId>>,
}

async fn list(
    registry: &dyn rsi_workspace_protocol::WorkspaceRegistry,
    request: ListRequest,
) -> rsi_workspace_protocol::Result<Listing> {
    let page = registry.list(request.after, request.limit).await?;
    let display_order = if request.include_order
        && request.after.is_none()
        && (page.records.len() > 1 || page.next.is_some())
    {
        Some(registry.display_order().await?.ids)
    } else {
        None
    };
    Ok(Listing {
        page,
        display_order,
    })
}

#[derive(serde::Serialize)]
struct InventoryPage {
    first: bool,
    #[serde(flatten)]
    listing: Listing,
}

#[derive(Debug)]
struct Observe(Arc<dyn WorkspaceIngress>);

#[async_trait]
impl ApiHandler for Observe {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        serde_json::from_slice::<Empty>(input.as_bytes())
            .map_err(|error| ApiError::Invalid(error.to_string()))?;
        let ApiResponseCapacity::Subscription { budget, maximum } = output else {
            return Err(ApiError::Invalid(
                "Expected a Workspace subscription".into(),
            ));
        };
        let mut directory = self.0.directory_changes().ok_or(ApiError::Unavailable)?;
        let mut visibility = self.0.visibility_changes(&context.origin);
        let registry = self.0.scoped(context.origin);
        Ok(ApiOutput::Stream(ApiStream::new(
            async_stream::try_stream! {
                let start = ListRequest {
                    after: None,
                    limit: rsi_workspace_protocol::MAXIMUM_WORKSPACES_PER_PAGE,
                    include_order: true,
                };
                let mut request = Some(start);
                loop {
                    // A new first page replaces even an incomplete inventory.
                    let listing = tokio::select! {
                        biased;
                        () = context.retiring.cancelled() => break,
                        changed = directory.changed() => {
                            if changed.is_err() { break; }
                            request = Some(start);
                            continue;
                        }
                        update = visibility.next() => {
                            if update.is_none() { break; }
                            request = Some(start);
                            continue;
                        }
                        page = async { list(registry.as_ref(), request.expect("pending inventory page")).await },
                            if request.is_some() => page,
                    };
                    let listing = match result(listing)? {
                        Ok(page) => page,
                        Err(error) => Err(ApiError::Domain(budget.encode(&error, maximum)?))?,
                    };
                    let first = request.is_some_and(|page| page.after.is_none());
                    request = listing.page.next.map(|after| ListRequest { after: Some(after), ..start });
                    let json = budget.encode(&InventoryPage { first, listing }, maximum)?;
                    yield ApiMessage { json, binary: None };
                }
            },
        )))
    }
}

/// Owns exactly this domain generation's API registrations and admitted work.
#[derive(Debug)]
pub struct WorkspaceApi {
    registrations: Vec<ApiRegistration>,
}
impl WorkspaceApi {
    /// Registers domain operations without involving a transport or Session implementation.
    pub fn register(
        registrar: &dyn ApiRegistrar,
        workspace: Arc<dyn WorkspaceIngress>,
    ) -> Result<Self> {
        let mut registrations = Vec::new();
        let service = workspace.clone();
        registrations.push(registrar.register(
            Operation::Find.spec(),
            json_handler(move |context, input: FindRequest| {
                let service = service.scoped(context.origin);
                async move { result(service.find(&input.key).await) }
            }),
        )?);
        let service = workspace.clone();
        registrations.push(registrar.register(
            Operation::DisplayOrder.spec(),
            json_handler(move |context, _: Empty| {
                let service = service.scoped(context.origin);
                async move { result(service.display_order().await) }
            }),
        )?);
        let service = workspace.clone();
        registrations.push(registrar.register(
            Operation::InsertBefore.spec(),
            json_handler(move |context, input: InsertBeforeRequest| {
                let service = service.scoped(context.origin);
                async move {
                    result(
                        service
                            .insert_before(&input.id, input.before.as_ref())
                            .await,
                    )
                }
            }),
        )?);
        let service = workspace.clone();
        registrations.push(registrar.register(
            Operation::OrderSeed.spec(),
            json_handler(move |context, _: Empty| {
                let service = service.scoped(context.origin);
                async move { result(service.order_seed().await) }
            }),
        )?);
        let service = workspace.clone();
        registrations.push(registrar.register(
            Operation::Get.spec(),
            json_handler(move |context, input: IdRequest| {
                let service = service.scoped(context.origin);
                async move { result(service.get(&input.id).await) }
            }),
        )?);
        let service = workspace.clone();
        registrations.push(registrar.register(
            Operation::List.spec(),
            json_handler(move |context, input: ListRequest| {
                let service = service.scoped(context.origin);
                async move { result(list(service.as_ref(), input).await) }
            }),
        )?);
        registrations.push(registrar.register(
            Operation::Observe.spec(),
            Arc::new(Observe(workspace.clone())),
        )?);
        let service = workspace.clone();
        registrations.push(registrar.register(
            Operation::Register.spec(),
            json_handler(move |context, input: RegisterRequest| {
                let service = service.scoped(context.origin);
                async move {
                    result(
                        service
                            .register_at(
                                &input.location,
                                &input.path,
                                input.accepted_installation_paths,
                            )
                            .await,
                    )
                }
            }),
        )?);
        let service = workspace.clone();
        registrations.push(registrar.register(
            Operation::Status.spec(),
            json_handler(move |context, input: IdRequest| {
                let service = service.scoped(context.origin);
                async move { result(service.status(&input.id).await) }
            }),
        )?);
        let service = workspace.clone();
        registrations.push(registrar.register(
            Operation::Update.spec(),
            json_handler(move |context, input: UpdateRequest| {
                let service = service.scoped(context.origin);
                async move {
                    result(
                        service
                            .update(
                                &input.id,
                                input.name,
                                input.folders,
                                input.accepted_installation_paths,
                            )
                            .await,
                    )
                }
            }),
        )?);
        let service = workspace.clone();
        registrations.push(registrar.register(
            Operation::CheckFolders.spec(),
            json_handler(move |context, input: CheckFoldersRequest| {
                let service = service.scoped(context.origin);
                async move { result(service.check_folders(&input.id, input.folders).await) }
            }),
        )?);
        registrations.push(registrar.register(
            Operation::Delete.spec(),
            json_handler(move |context, input: IdRequest| {
                let service = workspace.scoped(context.origin);
                async move { result(service.delete_registration(&input.id).await) }
            }),
        )?);
        Ok(Self { registrations })
    }
    /// Retires all domain operations and drains their owned mutations.
    pub async fn close(self) {
        futures_util::future::join_all(self.registrations.into_iter().map(ApiRegistration::close))
            .await;
    }
}

/// Ordinary Meta endpoint owner requiring only Workspace and the generic registrar.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceApiFactory;
#[async_trait]
impl PluginFactory for WorkspaceApiFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        crate::empty(config)?;
        Ok(PreparedActivation::new(ConfigValue::Null)
            .requiring_local::<WorkspaceIngressContract>()
            .requiring_local::<ApiRegistrarContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let registrar = plan.local::<ApiRegistrarContract>()?;
        let api = WorkspaceApi::register(
            registrar.as_ref(),
            plan.local::<WorkspaceIngressContract>()?,
        )
        .map_err(|error| MetaError::Activation(error.to_string()))?;
        plan.defer(
            "retire Workspace API",
            Box::new(move || {
                Box::pin(async move {
                    api.close().await;
                    Ok(())
                })
            }),
        )
    }
}
