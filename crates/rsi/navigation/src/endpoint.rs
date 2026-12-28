use super::{
    ApiError, Arc, Deserialize, Navigation, NavigationCursor, NavigationFilter, Result, Serialize,
    SessionId, SessionMetadata, WorkspaceMoveOutcome,
};
use async_trait::async_trait;
use rsi_api_protocol::{ApiRegistrar, ApiRegistration, json_handler};
use rsi_navigation_api::{
    ArchiveWorkspaceRequest, NavigationObserveFrame, NavigationOperation, OrderScope,
    ReorderSessionOutcome, ReorderSessionRequest, SummaryRequest,
};
#[derive(Serialize)]
enum Never {}
#[derive(Debug)]
struct ObserveHandler {
    owner: Arc<Navigation>,
}
#[async_trait]
impl rsi_api_protocol::ApiHandler for ObserveHandler {
    async fn invoke(
        &self,
        context: rsi_api_protocol::ApiContext,
        input: rsi_api_protocol::RetainedBytes,
        output: rsi_api_protocol::ApiResponseCapacity,
    ) -> Result<rsi_api_protocol::ApiOutput> {
        use futures_util::StreamExt as _;
        use rsi_api_protocol::{ApiMessage, ApiOutput, ApiResponseCapacity, ApiStream};
        rsi_counters::observe!(Serialization);
        serde_json::from_slice::<()>(input.as_bytes())
            .map_err(|_| ApiError::Invalid("invalid navigation observe subscription".into()))?;
        let ApiResponseCapacity::Subscription { budget, maximum } = output else {
            return Err(ApiError::Backend(
                "navigation observe subscription admission required".into(),
            ));
        };
        let owner = self.owner.clone();
        let mut changes = owner.directory_changes();
        let mut visibility = owner.resolver.visibility_changes(&context.origin);
        Ok(ApiOutput::Stream(ApiStream::new(
            async_stream::try_stream! {
                let mut pending = true;
                loop {
                    let page = tokio::select! {
                        biased;
                        () = context.retiring.cancelled() => break,
                        result = changes.changed() => {
                            if result.is_err() { break; }
                            pending = true;
                            continue;
                        }
                        update = visibility.next() => {
                            if update.is_none() { break; }
                            pending = true;
                            continue;
                        }
                        page = owner.admission.stream_read(async {
                            owner.scan(
                                owner.resolver.visibility(&context.origin)?,
                                context.origin.clone(),
                                owner.can_archive(&context.credential_origin())?,
                                NavigationFilter::default(),
                                None,
                                usize::from(super::DEFAULT_PAGE_SIZE),
                            ).await
                        }), if pending => page,
                    };
                    pending = false;
                    let json = budget.encode(&NavigationObserveFrame {
                        host_epoch: owner.epoch.clone(),
                        page: page?,
                    }, maximum)?;
                    yield ApiMessage { json, binary: None };
                }
            },
        )))
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    filter: NavigationFilter,
    after: Option<NavigationCursor>,
    #[serde(default)]
    limit: Option<u16>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replace {
    session: SessionId,
    expected_revision: String,
    metadata: SessionMetadata,
    #[serde(default)]
    stop_activity: bool,
}
#[expect(
    clippy::too_many_lines,
    reason = "Registers the closed navigation endpoint family in one table."
)]
pub(super) fn register(
    registrar: &dyn ApiRegistrar,
    owner: Arc<Navigation>,
) -> Result<Vec<ApiRegistration>> {
    let service = owner.clone();
    let query = registrar.register(
        NavigationOperation::Query.spec(),
        json_handler(move |context, input: Query| {
            let service = service.clone();
            async move {
                service
                    .query_for_with_limit(
                        &context.origin,
                        service.can_archive(&context.credential_origin())?,
                        input.filter,
                        input.after,
                        input.limit,
                    )?
                    .await
                    .map(Ok::<_, Never>)
            }
        }),
    )?;
    let seed_owner = owner.clone();
    let seed = registrar.register(
        NavigationOperation::OrderSeed.spec(),
        json_handler(move |context, scope: OrderScope| {
            let owner = seed_owner.clone();
            async move {
                owner
                    .order_seed(&context.origin, scope)?
                    .await
                    .map(Ok::<_, Never>)
            }
        }),
    )?;
    let summaries_owner = owner.clone();
    let summaries = registrar.register(
        NavigationOperation::Summaries.spec(),
        json_handler(move |context, request: SummaryRequest| {
            let owner = summaries_owner.clone();
            async move {
                owner
                    .summaries(&context.origin, request)?
                    .await
                    .map(Ok::<_, Never>)
            }
        }),
    )?;
    let archive_owner = owner.clone();
    let rename_owner = owner.clone();
    let rename = registrar.register(
        NavigationOperation::Rename.spec(),
        json_handler(move |context, request: rsi_navigation_api::RenameRequest| {
            let owner = rename_owner.clone();
            async move {
                owner
                    .rename(context.origin, request)?
                    .await
                    .map(Ok::<_, Never>)
            }
        }),
    )?;
    let pin_owner = owner.clone();
    let pin = registrar.register(
        NavigationOperation::Pin.spec(),
        json_handler(move |context, request: rsi_navigation_api::PinRequest| {
            let owner = pin_owner.clone();
            async move {
                owner
                    .set_pin(context.origin, request.session, request.pinned)?
                    .await
                    .map(Ok::<_, Never>)
            }
        }),
    )?;
    let archive = registrar.register(
        NavigationOperation::Archive.spec(),
        json_handler(
            move |context, request: rsi_navigation_api::ArchiveRequest| {
                let owner = archive_owner.clone();
                async move { owner.archive_record(context.origin, request)?.await }
            },
        ),
    )?;
    let archive_workspace_owner = owner.clone();
    let archive_workspace = registrar.register(
        NavigationOperation::ArchiveWorkspace.spec(),
        json_handler(
            move |context, request: ArchiveWorkspaceRequest| {
                let owner = archive_workspace_owner.clone();
                async move { owner.archive_workspace(context.origin, request)?.await }
            },
        ),
    )?;
    let reorder_owner = owner.clone();
    let reorder = registrar.register(
        NavigationOperation::ReorderSession.spec(),
        json_handler(move |context, request: ReorderSessionRequest| {
            let owner = reorder_owner.clone();
            async move {
                let outcome = owner
                    .insert_workspace_session_before(
                        context.origin,
                        request.workspace,
                        request.session,
                        request.before,
                    )?
                    .await?;
                Ok::<_, ApiError>(Ok::<_, Never>(match outcome {
                    WorkspaceMoveOutcome::Applied(_) => ReorderSessionOutcome::Applied,
                    WorkspaceMoveOutcome::UnknownWorkspace => {
                        ReorderSessionOutcome::UnknownWorkspace
                    }
                    WorkspaceMoveOutcome::InvalidMember => ReorderSessionOutcome::InvalidMember,
                }))
            }
        }),
    )?;
    let observe = registrar.register(
        NavigationOperation::Observe.spec(),
        Arc::new(ObserveHandler {
            owner: owner.clone(),
        }),
    )?;
    let replace = registrar.register(
        NavigationOperation::Replace.spec(),
        json_handler(move |context, input: Replace| {
            let service = owner.clone();
            async move {
                let credential = context.credential_origin();
                service
                    .edit(
                        context.origin,
                        credential,
                        input.session,
                        &input.expected_revision,
                        input.metadata,
                        input.stop_activity,
                    )?
                    .await
            }
        }),
    )?;
    Ok(vec![
        query,
        seed,
        summaries,
        replace,
        rename,
        archive,
        archive_workspace,
        pin,
        reorder,
        observe,
    ])
}
