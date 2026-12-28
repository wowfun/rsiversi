//! Owner-only task management. Observing the calendar creates no Session.
use super::{
    ActivationPlan, ConfigValue, DomainRequestId, MetaError, PluginFactory, PreparedActivation,
    ScheduleController, ScheduleService, WorkspaceScheduleContract, workspace::Change,
};
use rsi_api_protocol::{
    ApiContext, ApiError, ApiHandler, ApiMessage, ApiOutput, ApiRegistrarContract, ApiRegistration,
    ApiResponseCapacity, ApiStream, CallOrigin, OperationAccess, OperationClass, OperationEffect,
    OperationId, OperationSpec, RequestEncoding, Result, RetainedBytes, json_handler,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Workspace schedule owner API.
#[derive(Clone, Debug, Default)]
pub struct ScheduleApiFactory;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    id: DomainRequestId,
}

struct SavedHistory(Arc<super::workspace::Task>);
impl Serialize for SavedHistory {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.0.history().serialize(serializer)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observe {}

#[derive(Serialize)]
enum Never {}

/// Typed owner operations for Session-independent scheduling.
#[derive(Debug, Clone, Copy)]
pub enum WorkspaceScheduleOperation {
    /// Subscribe to the complete catalog.
    Observe,
    /// Read stored instructions and receipts.
    History,
    /// Create, edit, run or remove a task.
    Change,
}

impl WorkspaceScheduleOperation {
    /// Registered wire limits and identity for an operation.
    ///
    /// # Panics
    /// Panics if a built-in operation identifier is invalid.
    #[must_use]
    pub fn spec(self) -> OperationSpec {
        let (name, version) = match self {
            Self::Observe => ("observe", 2),
            Self::History => ("history", 1),
            Self::Change => ("change", 1),
        };
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new("schedule", name, version).expect("static schedule operation"),
            access: OperationAccess::Authenticated,
            class: if matches!(self, Self::Observe) {
                OperationClass::Subscription
            } else {
                OperationClass::Data
            },
            effect: if matches!(self, Self::Change) {
                OperationEffect::Mutation
            } else {
                OperationEffect::Read
            },
            encoding: RequestEncoding::Json,
            maximum_request_bytes: 32768,
            maximum_response_bytes: 4 * 1024 * 1024,
        }
    }
}

fn meta(e: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(e.to_string())
}

impl ScheduleService {
    fn authorize(&self, context: &ApiContext) -> Result<()> {
        let origin = context.credential_origin();
        if matches!(origin, CallOrigin::Local) {
            return Ok(());
        }
        self.inner
            .context
            .lookup_local::<rsi_navigation::NavigationContract>()
            .ok_or(ApiError::Unauthorized)?
            .require_archive_owner(&origin)
    }
}

#[derive(Debug)]
struct Observer(Arc<ScheduleService>);

#[async_trait::async_trait]
impl ApiHandler for Observer {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        self.0.authorize(&context)?;
        serde_json::from_slice::<Observe>(input.as_bytes())
            .map_err(|e| ApiError::Invalid(e.to_string()))?;
        let ApiResponseCapacity::Subscription { budget, maximum } = output else {
            return Err(ApiError::Invalid("Expected a task subscription".into()));
        };
        let owner = self.0.clone();
        let mut holds = owner.delivery_holds();
        let stream = async_stream::try_stream! {
            let mut last_revision = None;
            let mut live = Vec::new();
            loop {
                // A list replaces all earlier changes, including every row of one bulk delete.
                let (encoded, mut changes, mut archives_changed) = {
                    let (table, revision, changes) = owner.inner.workspace.table.snapshot_and_subscribe()
                        .map_err(|_| ApiError::Unavailable)?;
                    let mut archives = None;
                    let mut publish = last_revision.replace(revision) != Some(revision);
                    let mut linked = 0;
                    let tasks: Vec<_> = {
                        let active = holds.borrow_and_update();
                        table.entries().map(|(_, task)| {
                            let row = task.entry(&active, |session| {
                                archives.get_or_insert_with(|| owner.archive_view())
                                    .as_ref().is_some_and(|(_, view)| view.contains(session))
                            });
                            // At the same revision the delivered rows and their order
                            // are fixed. Holds and archives also wake us for other Sessions.
                            if row.last_delivery.is_some() {
                                let status = (row.running, row.archived);
                                if let Some(previous) = live.get_mut(linked) {
                                    publish |= *previous != status;
                                    *previous = status;
                                } else {
                                    live.push(status);
                                }
                                linked += 1;
                            }
                            row
                        }).collect()
                    };
                    live.truncate(linked);
                    let watch = archives.flatten().map(|(rx, _)| rx);
                    (publish.then(|| budget.encode(&tasks, maximum)).transpose()?, changes, watch)
                };
                if let Some(json) = encoded {
                    owner.authorize(&context)?;
                    yield ApiMessage { json, binary: None };
                }
                tokio::select! {
                    () = context.retiring.cancelled() => break,
                    () = owner.inner.stop.cancelled() => break,
                    result = changes.recv() => if matches!(result, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        break;
                    },
                    result = holds.changed(), if !live.is_empty() => if result.is_err() { break; },
                    _ = async { archives_changed.as_mut().expect("watching linked Sessions").changed().await },
                        if archives_changed.is_some() => {},
                }
            }
        };
        Ok(ApiOutput::Stream(ApiStream::new(stream)))
    }
}

#[async_trait::async_trait]
impl PluginFactory for ScheduleApiFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(meta("Schedule API config must be null"));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<WorkspaceScheduleContract>()
            .requiring_local::<ApiRegistrarContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let registrar = plan.local::<ApiRegistrarContract>()?;
        let owner = plan.local::<WorkspaceScheduleContract>()?;
        let history = owner.clone();
        let edit = owner.clone();
        let registrations = [
            registrar
                .register(
                    WorkspaceScheduleOperation::Observe.spec(),
                    Arc::new(Observer(owner)),
                )
                .map_err(meta)?,
            registrar
                .register(
                    WorkspaceScheduleOperation::History.spec(),
                    json_handler(move |context, request: History| {
                        let history = history.clone();
                        async move {
                            history.authorize(&context)?;
                            let task = history
                                .inner
                                .workspace
                                .get(&request.id)
                                .map_err(ApiError::Invalid)?;
                            Ok(Ok::<_, Never>(SavedHistory(task)))
                        }
                    }),
                )
                .map_err(meta)?,
            registrar
                .register(
                    WorkspaceScheduleOperation::Change.spec(),
                    json_handler(move |context, request: Change| {
                        let edit = edit.clone();
                        async move {
                            edit.authorize(&context)?;
                            edit.change(request)
                                .await
                                .map(Ok::<_, Never>)
                                .map_err(ApiError::Invalid)
                        }
                    }),
                )
                .map_err(meta)?,
        ];
        plan.defer(
            "withdraw Workspace Schedule API",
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
