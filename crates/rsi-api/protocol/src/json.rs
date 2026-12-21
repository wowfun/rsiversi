use crate::{
    ApiClient, ApiContext, ApiError, ApiHandler, ApiMessage, ApiOutput, ApiResponseCapacity,
    OperationEffect, OperationSpec, Result, RetainedBytes,
};
use async_trait::async_trait;
use serde::{Serialize, de::DeserializeOwned};
use std::{fmt, future::Future, marker::PhantomData, sync::Arc};

/// Parses a canonical unsigned decimal string carried by a JSON API.
#[must_use]
pub fn parse_decimal_u64(text: &str) -> Option<u64> {
    match text.as_bytes() {
        b"0" => Some(0),
        [b'1'..=b'9', ..] if rsi_counters::observe!(Budgets, text.len() <= 20) => text.parse().ok(),
        _ => None,
    }
}

/// Constructs a typed finite domain handler; the outer result carries API failures.
/// Domain request DTOs own field strictness and semantic validation. Object DTOs
/// must reject unknown fields (for Serde derives, use `deny_unknown_fields`);
/// this generic adapter only enforces bounded JSON decoding and cannot impose
/// that policy on a custom `Deserialize` implementation.
pub fn json_handler<I, O, E, F, Fut>(call: F) -> Arc<dyn ApiHandler>
where
    I: DeserializeOwned + Send + 'static,
    O: Serialize + Send + 'static,
    E: Serialize + Send + 'static,
    F: Fn(ApiContext, I) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<std::result::Result<O, E>>> + Send + 'static,
{
    finite_handler(
        |bytes| {
            rsi_counters::observe!(Serialization);
            serde_json::from_slice(bytes)
                .map_err(|_| ApiError::Invalid("invalid domain request".into()))
        },
        call,
    )
}

/// Decodes a bounded finite input with the domain's binary codec. Replies and
/// domain failures use the same typed JSON contract as [`json_handler`].
pub fn finite_handler<I, O, E, F, Fut, D>(decode: D, call: F) -> Arc<dyn ApiHandler>
where
    I: Send + 'static,
    D: Fn(&[u8]) -> Result<I> + Send + Sync + 'static,
    O: Serialize + Send + 'static,
    E: Serialize + Send + 'static,
    F: Fn(ApiContext, I) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<std::result::Result<O, E>>> + Send + 'static,
{
    Arc::new(JsonHandler {
        decode,
        call,
        types: PhantomData,
    })
}
struct JsonHandler<I, O, E, F, D> {
    decode: D,
    call: F,
    types: PhantomData<fn(I) -> (O, E)>,
}
impl<I, O, E, F, D> fmt::Debug for JsonHandler<I, O, E, F, D> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JsonHandler(..)")
    }
}
#[async_trait]
impl<I, O, E, F, Fut, D> ApiHandler for JsonHandler<I, O, E, F, D>
where
    I: Send + 'static,
    D: Fn(&[u8]) -> Result<I> + Send + Sync + 'static,
    O: Serialize + Send + 'static,
    E: Serialize + Send + 'static,
    F: Fn(ApiContext, I) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<std::result::Result<O, E>>> + Send + 'static,
{
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        let request = (self.decode)(input.as_bytes())?;
        drop(input);
        let reservation = output.into_finite()?;
        match (self.call)(context, request).await? {
            Ok(reply) => wrap_reply(reservation.encode(&reply)),
            Err(error) => wrap_domain_error(reservation.encode(&error)),
        }
    }
}
fn wrap_reply(encoded: Result<RetainedBytes>) -> Result<ApiOutput> {
    Ok(ApiOutput::Reply(ApiMessage {
        json: encoded.map_err(encoding_failed)?,
        binary: None,
    }))
}
fn wrap_domain_error(encoded: Result<RetainedBytes>) -> Result<ApiOutput> {
    Err(ApiError::Domain(encoded.map_err(encoding_failed)?))
}
fn encoding_failed(error: ApiError) -> ApiError {
    if error == ApiError::Capacity {
        error
    } else {
        ApiError::Backend("domain result encoding failed".into())
    }
}

/// Sends a typed finite request and preserves domain failures separately from API failures.
pub async fn call_json<I: Serialize + Sync, O: DeserializeOwned, E: DeserializeOwned>(
    client: &dyn ApiClient,
    operation: &OperationSpec,
    request: &I,
) -> Result<std::result::Result<O, E>> {
    let input = client
        .input_budget(operation.class)
        .encode(request, operation.maximum_request_bytes)?;
    call_with_bytes(client, operation, input).await
}

/// Calls a finite operation with a domain-encoded input in the client's budget.
/// Errors decoding a mutation response preserve dispatch uncertainty.
pub async fn call_with_bytes<O: DeserializeOwned, E: DeserializeOwned>(
    client: &dyn ApiClient,
    operation: &OperationSpec,
    input: RetainedBytes,
) -> Result<std::result::Result<O, E>> {
    let result = client.call(operation, input).await;
    let malformed = || {
        ApiError::Invalid("invalid domain response".into())
            .after_dispatch(operation.effect == OperationEffect::Mutation)
    };
    match result {
        Ok(ApiOutput::Reply(message)) if message.binary.is_none() => {
            rsi_counters::observe!(Serialization);
            serde_json::from_slice(message.json.as_bytes())
                .map(Ok)
                .map_err(|_| malformed())
        }
        Ok(_) => Err(malformed()),
        Err(ApiError::Domain(bytes)) => {
            rsi_counters::observe!(Serialization, serde_json::from_slice(bytes.as_bytes()))
                .map(Err)
                .map_err(|_| malformed())
        }
        Err(error) => Err(error),
    }
}
