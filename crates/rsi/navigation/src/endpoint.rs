use super::{
    ApiError, Arc, Deserialize, DirectoryChange, Navigation, NavigationCursor, NavigationFilter,
    Result, Serialize, SessionId, SessionMetadata, WorkspaceMoveOutcome,
};
use async_trait::async_trait;
use rsi_api_protocol::{ApiRegistrar, ApiRegistration, json_handler};
use rsi_navigation_api::{
    ArchiveWorkspaceRequest, NavigationObserveFrame, NavigationOperation, OrderScope,
    ReorderSessionOutcome, ReorderSessionRequest, SummaryRequest,
};
use tokio::sync::watch;

async fn directory_changed(
    changes: &mut watch::Receiver<DirectoryChange>,
    pending: bool,
) -> std::result::Result<(), watch::error::RecvError> {
    changes.changed().await?;
    if pending {
        return Ok(());
    }
    // Enrollment and the first durable Turn race. Combine them before taking a scan slot.
    let first = *changes.borrow_and_update();
    if first != DirectoryChange::Metadata
        && let Ok(result) = tokio::time::timeout(
            std::time::Duration::from_millis(16),
            changes.wait_for(|change| *change != first),
        )
        .await
    {
        result?;
    }
    Ok(())
}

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
                        result = directory_changed(&mut changes, pending) => {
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
    let deletion = owner.clone();
    let delete = registrar.register(
        NavigationOperation::DeleteSession.spec(),
        json_handler(
            move |context, request: rsi_navigation_api::DeleteSessionRequest| {
                let owner = deletion.clone();
                async move {
                    let origin = context.credential_origin();
                    owner.require_archive_owner(&origin)?;
                    owner
                        .run_mutation(move |owner| {
                            Box::pin(async move { owner.delete_session(origin, request).await })
                        })?
                        .await
                        .map(Ok::<_, Never>)
                }
            },
        ),
    )?;
    let status_owner = owner.clone();
    let delete_status = registrar.register(
        NavigationOperation::DeleteSessionStatus.spec(),
        json_handler(
            move |context, request: rsi_navigation_api::DeleteSessionRequest| {
                let owner = status_owner.clone();
                async move {
                    let origin = context.credential_origin();
                    owner.require_archive_owner(&origin)?;
                    owner
                        .run_read(move |owner| {
                            Box::pin(async move { owner.delete_status(origin, &request).await })
                        })?
                        .await
                        .map(Ok::<_, Never>)
                }
            },
        ),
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
        json_handler(move |context, request: ArchiveWorkspaceRequest| {
            let owner = archive_workspace_owner.clone();
            async move { owner.archive_workspace(context.origin, request)?.await }
        }),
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
        delete,
        delete_status,
        pin,
        reorder,
        observe,
    ])
}

#[cfg(test)]
mod tests {
    use super::{
        DirectoryChange::{Enrollment, FirstTurn, Metadata},
        directory_changed,
    };
    use futures_util::poll;
    use tokio::time::{Duration, advance};

    #[tokio::test(start_paused = true)]
    async fn first_turn_and_enrollment_wake_an_idle_sidebar_once() {
        let (tx, mut changes) = tokio::sync::watch::channel(Metadata);
        for (first, next) in [
            (Enrollment, FirstTurn),
            (FirstTurn, Enrollment),
            (FirstTurn, Metadata),
        ] {
            tx.send(first).unwrap();
            let ready = directory_changed(&mut changes, false);
            tokio::pin!(ready);
            assert!(poll!(&mut ready).is_pending());
            tx.send(next).unwrap();
            assert!(poll!(&mut ready).is_ready());
        }
        assert!(!changes.has_changed().unwrap());
        tx.send(Metadata).unwrap();
        assert!(poll!(Box::pin(directory_changed(&mut changes, false))).is_ready());
        tx.send(FirstTurn).unwrap();
        assert!(poll!(Box::pin(directory_changed(&mut changes, true))).is_ready());
    }

    #[tokio::test(start_paused = true)]
    async fn first_turns_without_enrollment_share_one_bounded_wait() {
        let (tx, mut changes) = tokio::sync::watch::channel(Metadata);
        tx.send(FirstTurn).unwrap();
        let ready = directory_changed(&mut changes, false);
        tokio::pin!(ready);
        assert!(poll!(&mut ready).is_pending());
        advance(Duration::from_millis(10)).await;
        tx.send(FirstTurn).unwrap();
        assert!(poll!(&mut ready).is_pending());
        advance(Duration::from_millis(6)).await;
        assert!(poll!(&mut ready).is_ready());
    }
}
