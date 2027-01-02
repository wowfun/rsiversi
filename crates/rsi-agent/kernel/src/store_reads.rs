//! Payload admission follows preparation; dispatched work owns both guards.

use super::{
    Arc, KernelInner, MAXIMUM_SESSION_FACT_BYTES, SessionId, SessionStore, StoreError, observation,
};
use futures_util::{FutureExt, future::BoxFuture};
use rsi_agent_store_protocol::SessionValidationLease;
use tokio::sync::OwnedSemaphorePermit;

#[cfg(test)]
mod tests;

pub(super) type Materialized<T> = (T, OwnedSemaphorePermit, Option<SessionValidationLease>);
pub(super) const INITIAL_PAGE_BYTES: usize = 1024 * 1024;

/// Retry only a length-only first-record refusal, after the first worker has
/// dropped its permit. Tokio semaphore admission is FIFO, including this fallback.
pub(super) async fn page<T, F, Fut>(
    inner: &KernelInner,
    id: &SessionId,
    limit: usize,
    operation: F,
) -> std::result::Result<Materialized<(T, usize)>, StoreError>
where
    T: Send + 'static,
    F: Fn(Arc<dyn SessionStore>, SessionId, usize, usize) -> Fut + Clone + Send + 'static,
    Fut: std::future::Future<Output = std::result::Result<T, StoreError>> + Send + 'static,
{
    rsi_agent_store_protocol::validate_read_limit(limit)?;
    let lease = inner.store.prepare_session(id).await?;
    page_prepared(inner, id, limit, Some(lease), operation).await
}

pub(super) async fn page_prepared<T, F, Fut>(
    inner: &KernelInner,
    id: &SessionId,
    limit: usize,
    lease: Option<SessionValidationLease>,
    operation: F,
) -> std::result::Result<Materialized<(T, usize)>, StoreError>
where
    T: Send + 'static,
    F: Fn(Arc<dyn SessionStore>, SessionId, usize, usize) -> Fut + Clone + Send + 'static,
    Fut: std::future::Future<Output = std::result::Result<T, StoreError>> + Send + 'static,
{
    let mut bytes = INITIAL_PAGE_BYTES;
    for attempt in 0..2 {
        let operation = operation.clone();
        let count = if attempt == 0 { limit } else { 1 };
        let result = read_prepared(inner, id, bytes, lease.clone(), move |store, id| {
            operation(store, id, count, bytes)
        })
        .await;
        match result {
            Err(StoreError::ReadRequiresCapacity { minimum_bytes }) => {
                if attempt != 0
                    || minimum_bytes <= bytes
                    || minimum_bytes > MAXIMUM_SESSION_FACT_BYTES
                {
                    return Err(StoreError::Corrupt(
                        "invalid first-record capacity response".into(),
                    ));
                }
                bytes = minimum_bytes;
            }
            value => return value.map(|(page, permit, lease)| ((page, count), permit, lease)),
        }
    }
    unreachable!("the last bounded read attempt returns")
}

pub(super) async fn read<T, F, Fut>(
    inner: &KernelInner,
    id: &SessionId,
    bytes: usize,
    prepare: bool,
    operation: F,
) -> std::result::Result<Materialized<T>, StoreError>
where
    T: Send + 'static,
    F: FnOnce(Arc<dyn SessionStore>, SessionId) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = std::result::Result<T, StoreError>> + Send + 'static,
{
    let lease = if prepare {
        Some(inner.store.prepare_session(id).await?)
    } else {
        None
    };
    read_prepared(inner, id, bytes, lease, operation).await
}

pub(super) async fn read_prepared<T, F, Fut>(
    inner: &KernelInner,
    id: &SessionId,
    bytes: usize,
    lease: Option<SessionValidationLease>,
    operation: F,
) -> std::result::Result<Materialized<T>, StoreError>
where
    T: Send + 'static,
    F: FnOnce(Arc<dyn SessionStore>, SessionId) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = std::result::Result<T, StoreError>> + Send + 'static,
{
    let store = Arc::clone(&inner.store);
    let permit = observation::acquire_store_read_bytes(inner, bytes).await?;
    let id = id.clone();
    let mut pending = PendingRead {
        runtime: tokio::runtime::Handle::current(),
        work: Some(Box::pin(async move {
            let value = operation(store, id).await?;
            Ok((value, permit, lease))
        })),
    };
    let result = std::panic::AssertUnwindSafe(pending.work.as_mut().expect("new read"))
        .catch_unwind()
        .await;
    pending.work = None;
    result.map_err(|_| StoreError::Io("Store read panicked".into()))?
}

// A Store can already have dispatched blocking work when its caller is cancelled.
// Transfer the same pinned future and both guards only in that case.
struct PendingRead<T: Send + 'static> {
    runtime: tokio::runtime::Handle,
    work: Option<BoxFuture<'static, rsi_agent_store_protocol::Result<Materialized<T>>>>,
}

impl<T: Send + 'static> Drop for PendingRead<T> {
    fn drop(&mut self) {
        if let Some(read) = self.work.take() {
            self.runtime.spawn(read);
        }
    }
}
