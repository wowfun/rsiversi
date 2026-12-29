use crate::registry::{CallOwner, Entry};
use futures_util::{
    FutureExt,
    future::{BoxFuture, OptionFuture},
};
use rsi_api_protocol::{
    ApiAdmission, ApiContext, ApiError, ApiInvocation, ApiOutput, ApiResponseCapacity, ByteBudget,
    CallOrigin, OperationClass, OperationEffect, OperationSpec, Result, RetainedBytes,
};
use std::panic::AssertUnwindSafe;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub(crate) struct Invocation {
    pub owner: CallOwner,
    pub origin: CallOrigin,
    pub output: ApiResponseCapacity,
}

impl ApiInvocation for Invocation {
    fn spec(&self) -> &OperationSpec {
        &self.owner.entry.spec
    }
    fn input_budget(&self) -> ByteBudget {
        self.owner.shared.input[self.spec().class.lane()].clone()
    }
    fn retiring(&self) -> CancellationToken {
        self.owner.entry.retiring.clone()
    }
    fn retain_admission(&self) -> ApiAdmission {
        ApiAdmission::new(self.owner.quota.clone())
    }
    fn invoke(self: Box<Self>, input: RetainedBytes) -> BoxFuture<'static, Result<ApiOutput>> {
        if self.origin.is_revoked() {
            return Box::pin(async { Err(ApiError::Unauthorized) });
        }
        if input.len() > self.spec().maximum_request_bytes {
            return Box::pin(async {
                Err(ApiError::Invalid("request exceeds registered bound".into()))
            });
        }
        if self
            .owner
            .entry
            .retired
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Box::pin(async { Err(ApiError::ShuttingDown) });
        }
        let (mut sender, receiver) = oneshot::channel();
        let mutation = self.spec().effect == OperationEffect::Mutation;
        let execution = self.owner.shared.execution.clone();
        // Owned before the caller can discard an unpolled result waiter. Read jobs
        // additionally observe receiver closure; mutation jobs intentionally do not.
        let Self {
            owner,
            origin,
            output,
        } = *self;
        let work = async move {
            let entry = &owner.entry;
            let revoked = if mutation {
                None
            } else {
                origin.revoked_token().cloned()
            };
            let context = ApiContext {
                origin,
                retiring: entry.retiring.clone(),
            };
            let invoke = entry.handler.invoke(context, input, output);
            let result = if mutation {
                invoke.await
            } else {
                tokio::select! {
                    biased;
                    () = entry.retiring.cancelled() => Err(ApiError::ShuttingDown),
                    Some(()) = OptionFuture::from(revoked.as_ref().map(CancellationToken::cancelled)) => Err(ApiError::Unauthorized),
                    () = sender.closed() => return,
                    result = invoke => result,
                }
            };
            if let Some(driver) = entry.deliver(result, sender, revoked) {
                driver.await;
            }
            drop(owner);
        };
        execution.spawn_detached(AssertUnwindSafe(work).catch_unwind().map(drop));
        receiver
            .map(move |result| {
                result.unwrap_or_else(|_| {
                    Err(
                        ApiError::Backend("operation task stopped without a result".into())
                            .after_dispatch(mutation),
                    )
                })
            })
            .boxed()
    }
}

impl Entry {
    fn deliver(
        &self,
        result: Result<ApiOutput>,
        sender: oneshot::Sender<Result<ApiOutput>>,
        revoked: Option<CancellationToken>,
    ) -> Option<BoxFuture<'static, ()>> {
        let reply = match result {
            Ok(ApiOutput::Stream(stream)) if self.spec.class == OperationClass::Subscription => {
                let (stream, driver) = rsi_api_protocol::supervised_stream(
                    stream,
                    self.spec.maximum_response_bytes,
                    self.retiring.clone(),
                    revoked,
                );
                sender.send(Ok(ApiOutput::Stream(stream))).ok()?;
                return Some(driver);
            }
            Ok(ApiOutput::Stream(_)) => Err(response_failure(
                self.spec.effect,
                "finite operation returned a stream",
            )),
            Ok(ApiOutput::Reply(_)) if self.spec.class == OperationClass::Subscription => Err(
                ApiError::Backend("subscription returned a finite reply".into()),
            ),
            Ok(ApiOutput::Reply(message))
                if message.encoded_len() > self.spec.maximum_response_bytes =>
            {
                Err(response_failure(
                    self.spec.effect,
                    "response exceeds registered bound",
                ))
            }
            // EpochStale permits replay only before dispatch. A mutation may already have taken effect.
            Err(error @ (ApiError::Backend(_) | ApiError::EpochStale)) => {
                Err(error.after_dispatch(self.spec.effect == OperationEffect::Mutation))
            }
            result => result,
        };
        let _ = sender.send(reply);
        None
    }
}

fn response_failure(effect: OperationEffect, message: &str) -> ApiError {
    ApiError::Backend(message.into()).after_dispatch(effect == OperationEffect::Mutation)
}
