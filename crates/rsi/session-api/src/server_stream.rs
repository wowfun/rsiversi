use crate::{
    server::handle,
    wire::{self, HandleReply, HandleRequest, Operation},
};
use async_trait::async_trait;
use futures_util::StreamExt as _;
use rsi_api_protocol::{
    ApiContext, ApiError, ApiHandler, ApiMessage, ApiOutput, ApiResponseCapacity, RetainedBytes,
};
use rsi_session_protocol::SessionService;
use std::sync::Arc;

#[derive(Debug)]
pub(super) struct Handler {
    pub service: Arc<dyn rsi_session_protocol::SessionIngress>,
    pub operation: Operation,
}
#[async_trait]
#[allow(clippy::too_many_lines)]
impl ApiHandler for Handler {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> rsi_api_protocol::Result<ApiOutput> {
        let ApiResponseCapacity::Subscription { budget, maximum } = output else {
            return Err(ApiError::Backend(
                "Session subscription admission required".into(),
            ));
        };
        let service = self.service.scoped(context.origin);
        match self.operation {
            Operation::SurfaceObserve => {
                crate::surface::serve(service.as_ref(), input, budget).await
            }
            Operation::ScheduledTasksObserve => {
                scheduled_tasks(service.as_ref(), input, budget, maximum).await
            }
            Operation::Export => export(service.as_ref(), input, budget, maximum).await,
            Operation::TerminalOutput => {
                terminal_output(service.as_ref(), input, budget, maximum).await
            }
            Operation::ObserveBackgroundOutput => {
                let request: HandleRequest<rsi_session_protocol::BackgroundJobId> =
                    serde_json::from_slice(input.as_bytes()).map_err(|_| {
                        ApiError::Invalid("invalid background output request".into())
                    })?;
                let result = async {
                    handle(service.as_ref(), &request.target)
                        .await?
                        .observe_background_output(request.input)
                        .await
                }
                .await;
                let mut source = match wire::domain(result)? {
                    Ok(source) => source,
                    Err(failure) => {
                        return Err(ApiError::Domain(budget.encode(&failure, maximum)?));
                    }
                };
                Ok(ApiOutput::Stream(Box::pin(async_stream::try_stream! {
                    while let Some(update) = source.next().await {
                        let body = match wire::domain(update)? {
                            Ok(body) => body,
                            Err(failure) => Err(ApiError::Domain(budget.encode(&failure, maximum)?))?,
                        };
                        let json = budget.encode(&HandleReply { target: request.target.clone(), body }, maximum)?;
                        yield ApiMessage { json, binary: None };
                    }
                })))
            }
            Operation::GoalObserve => goal(service.as_ref(), input, budget, maximum).await,
            Operation::DraftObserve => draft(service.as_ref(), input, budget, maximum).await,
            Operation::Projections => projections(service.as_ref(), input, budget, maximum).await,
            Operation::ModelObserve => models(service.as_ref(), input, budget, maximum).await,
            Operation::Observe => {
                let request: wire::Observe = serde_json::from_slice(input.as_bytes())
                    .map_err(|_| ApiError::Invalid("invalid Session observation request".into()))?;
                let result = async {
                    handle(service.as_ref(), &request.target)
                        .await?
                        .observe(request.input)
                        .await
                }
                .await;
                let mut source = match wire::domain(result)? {
                    Ok(source) => source,
                    Err(failure) => {
                        return Err(ApiError::Domain(budget.encode(&failure, maximum)?));
                    }
                };
                Ok(ApiOutput::Stream(Box::pin(async_stream::try_stream! {
                    while let Some(update) = source.next().await {
                        let update = match wire::domain(update)? { Ok(update) => update, Err(failure) => Err(ApiError::Domain(budget.encode(&failure, maximum)?))? };
                        let body = crate::surface::history_body(&update);
                        let json = budget.encode(&HandleReply { target: request.target.clone(), body }, maximum)?;
                        yield ApiMessage { json, binary: None };
                    }
                })))
            }
            Operation::Interactions => {
                let request: HandleRequest<()> = serde_json::from_slice(input.as_bytes())
                    .map_err(|_| ApiError::Invalid("invalid Session interaction request".into()))?;
                let result = async {
                    handle(service.as_ref(), &request.target)
                        .await?
                        .observe_interactions()
                        .await
                }
                .await;
                let mut source = match wire::domain(result)? {
                    Ok(source) => source,
                    Err(failure) => {
                        return Err(ApiError::Domain(budget.encode(&failure, maximum)?));
                    }
                };
                Ok(ApiOutput::Stream(Box::pin(async_stream::try_stream! {
                    while let Some(snapshot) = source.next().await {
                        let snapshot = match wire::domain(snapshot)? { Ok(snapshot) => snapshot, Err(failure) => Err(ApiError::Domain(budget.encode(&failure, maximum)?))? };
                        let json = budget.encode(&HandleReply { target: request.target.clone(), body: snapshot }, maximum)?;
                        yield ApiMessage { json, binary: None };
                    }
                })))
            }
            _ => Err(ApiError::Backend(
                "invalid Session subscription metadata".into(),
            )),
        }
    }
}
async fn export(
    service: &dyn SessionService,
    input: RetainedBytes,
    budget: rsi_api_protocol::ByteBudget,
    maximum: usize,
) -> rsi_api_protocol::Result<ApiOutput> {
    let request: HandleRequest<rsi_session_protocol::export::ExportOptions> =
        serde_json::from_slice(input.as_bytes())
            .map_err(|_| ApiError::Invalid("invalid Session export request".into()))?;
    request
        .input
        .validate()
        .map_err(|_| ApiError::Invalid("invalid export options".into()))?;
    let result = async {
        handle(service, &request.target)
            .await?
            .export(request.input)
            .await
    }
    .await;
    let mut source = match wire::domain(result)? {
        Ok(source) => source,
        Err(failure) => {
            return Err(ApiError::Domain(budget.encode(&failure, maximum)?));
        }
    };
    Ok(ApiOutput::Stream(Box::pin(async_stream::try_stream! {
        while let Some(event) = source.next().await {
            let body = match wire::domain(event)? { Ok(body) => body, Err(failure) => Err(ApiError::Domain(budget.encode(&failure, maximum)?))? };
            let json = budget.encode(&HandleReply { target:request.target.clone(), body }, maximum)?;
            yield ApiMessage { json, binary:None };
        }
    })))
}

async fn scheduled_tasks(
    service: &dyn SessionService,
    input: RetainedBytes,
    budget: rsi_api_protocol::ByteBudget,
    maximum: usize,
) -> rsi_api_protocol::Result<ApiOutput> {
    serde_json::from_slice::<()>(input.as_bytes())
        .map_err(|_| ApiError::Invalid("invalid Schedule catalog observation".into()))?;
    let mut source = match wire::domain(service.observe_scheduled_tasks().await)? {
        Ok(stream) => stream,
        Err(failure) => {
            return Err(ApiError::Domain(budget.encode(&failure, maximum)?));
        }
    };
    Ok(ApiOutput::Stream(Box::pin(async_stream::try_stream! {
        while let Some(update) = source.next().await {
            let update = match wire::domain(update)? {
                Ok(update) => update,
                Err(failure) => Err(ApiError::Domain(budget.encode(&failure, maximum)?))?,
            };
            yield ApiMessage { json: budget.encode(&update, maximum)?, binary: None };
        }
    })))
}

async fn terminal_output(
    service: &dyn SessionService,
    input: RetainedBytes,
    budget: rsi_api_protocol::ByteBudget,
    maximum: usize,
) -> rsi_api_protocol::Result<ApiOutput> {
    let request: HandleRequest<rsi_session_protocol::terminal::Request> =
        serde_json::from_slice(input.as_bytes())
            .map_err(|_| ApiError::Invalid("invalid terminal output request".into()))?;
    let result = async {
        request.input.validate()?;
        if !request.input.is_output() {
            return Err(rsi_session_protocol::SessionError::Invalid(
                "terminal output accepts only reads".into(),
            ));
        }
        handle(service, &request.target)
            .await?
            .terminal(request.input)
            .await
    }
    .await;
    let body = match wire::domain(result)? {
        Ok(body) => body,
        Err(failure) => return Err(ApiError::Domain(budget.encode(&failure, maximum)?)),
    };
    let json = budget.encode(
        &HandleReply {
            target: request.target,
            body,
        },
        maximum,
    )?;
    Ok(ApiOutput::Stream(Box::pin(futures_util::stream::once(
        async move { Ok(ApiMessage { json, binary: None }) },
    ))))
}
async fn goal(
    service: &dyn SessionService,
    input: RetainedBytes,
    budget: rsi_api_protocol::ByteBudget,
    maximum: usize,
) -> rsi_api_protocol::Result<ApiOutput> {
    let request: HandleRequest<()> = serde_json::from_slice(input.as_bytes())
        .map_err(|_| ApiError::Invalid("invalid Session Goal observation request".into()))?;
    let result = async { handle(service, &request.target).await?.observe_goal().await }.await;
    let mut source = match wire::domain(result)? {
        Ok(source) => source,
        Err(failure) => return Err(ApiError::Domain(budget.encode(&failure, maximum)?)),
    };
    Ok(ApiOutput::Stream(Box::pin(async_stream::try_stream! {
        while let Some(snapshot) = source.next().await {
            let snapshot = match wire::domain(snapshot)? {
                Ok(snapshot) => snapshot,
                Err(failure) => Err(ApiError::Domain(budget.encode(&failure, maximum)?))?,
            };
            snapshot.validate().map_err(|_| ApiError::Backend("invalid Goal snapshot".into()))?;
            let json = budget.encode(&HandleReply { target: request.target.clone(), body: snapshot }, maximum)?;
            yield ApiMessage { json, binary: None };
        }
    })))
}
async fn draft(
    service: &dyn SessionService,
    input: RetainedBytes,
    budget: rsi_api_protocol::ByteBudget,
    maximum: usize,
) -> rsi_api_protocol::Result<ApiOutput> {
    let request: HandleRequest<()> = serde_json::from_slice(input.as_bytes())
        .map_err(|_| ApiError::Invalid("invalid Session draft observation request".into()))?;
    let result = async {
        handle(service, &request.target)
            .await?
            .observe_draft()
            .await
    }
    .await;
    let mut source = match wire::domain(result)? {
        Ok(source) => source,
        Err(failure) => return Err(ApiError::Domain(budget.encode(&failure, maximum)?)),
    };
    Ok(ApiOutput::Stream(Box::pin(async_stream::try_stream! {
        while let Some(revision) = source.next().await {
            let revision = match wire::domain(revision)? {
                Ok(revision) => revision,
                Err(failure) => Err(ApiError::Domain(budget.encode(&failure, maximum)?))?,
            };
            let json = budget.encode(&HandleReply { target: request.target.clone(), body: revision }, maximum)?;
            yield ApiMessage { json, binary: None };
        }
    })))
}

async fn projections(
    service: &dyn SessionService,
    input: RetainedBytes,
    budget: rsi_api_protocol::ByteBudget,
    maximum: usize,
) -> rsi_api_protocol::Result<ApiOutput> {
    let request: HandleRequest<()> = serde_json::from_slice(input.as_bytes())
        .map_err(|_| ApiError::Invalid("invalid Session projection request".into()))?;
    let result = async {
        handle(service, &request.target)
            .await?
            .observe_projections()
            .await
    }
    .await;
    let mut source = match wire::domain(result)? {
        Ok(source) => source,
        Err(failure) => return Err(ApiError::Domain(budget.encode(&failure, maximum)?)),
    };
    Ok(ApiOutput::Stream(Box::pin(async_stream::try_stream! {
        while let Some(snapshot) = source.next().await {
            let snapshot = match wire::domain(snapshot)? {
                Ok(snapshot) => snapshot,
                Err(failure) => Err(ApiError::Domain(budget.encode(&failure, maximum)?))?,
            };
            if snapshot.snapshot().session_id() != &request.target.session_id
                || snapshot.snapshot().header_sha256() != request.target.header_key {
                Err(ApiError::Backend("Session projection binding changed".into()))?;
            }
            let json = budget.encode(&HandleReply { target: request.target.clone(), body: snapshot }, maximum)?;
            yield ApiMessage { json, binary: None };
        }
    })))
}

async fn models(
    service: &dyn SessionService,
    input: RetainedBytes,
    budget: rsi_api_protocol::ByteBudget,
    maximum: usize,
) -> rsi_api_protocol::Result<ApiOutput> {
    let request: HandleRequest<()> = serde_json::from_slice(input.as_bytes())
        .map_err(|_| ApiError::Invalid("invalid model observation request".into()))?;
    let result = async {
        handle(service, &request.target)
            .await?
            .observe_models()
            .await
    }
    .await;
    let mut source = match wire::domain(result)? {
        Ok(source) => source,
        Err(failure) => {
            return Err(ApiError::Domain(budget.encode(&failure, maximum)?));
        }
    };
    Ok(ApiOutput::Stream(Box::pin(async_stream::try_stream! {
        let mut encoder = rsi_agent_turn_protocol::ModelLiveEncoder::default();
        while let Some(snapshot) = source.next().await {
            let snapshot = match wire::domain(snapshot)? { Ok(body) => body, Err(failure) => Err(ApiError::Domain(budget.encode(&failure, maximum)?))? };
            for (body, bytes) in encoder.pages(&snapshot) {
                let json = budget.encode(&HandleReply { target: request.target.clone(), body }, maximum)?;
                let binary = (!bytes.is_empty()).then(|| budget.copy(bytes)).transpose()?;
                yield ApiMessage { json, binary };
            }
        }
    })))
}
