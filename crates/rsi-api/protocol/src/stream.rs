use crate::{ApiError, ApiMessage, Result};
use futures_util::{
    Stream, StreamExt,
    future::{BoxFuture, OptionFuture},
    stream::{self, BoxStream},
};
use std::{
    pin::Pin,
    task::{Context, Poll},
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// Bounded domain messages with optional cancellation independent of item demand.
pub struct ApiStream {
    items: BoxStream<'static, Result<ApiMessage>>,
    cancelled: Option<BoxFuture<'static, ApiError>>,
}

impl std::fmt::Debug for ApiStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiStream")
            .field("guarded", &self.cancelled.is_some())
            .finish_non_exhaustive()
    }
}

impl ApiStream {
    /// A source whose lifetime follows the consumer and its registration.
    pub fn new(items: impl Stream<Item = Result<ApiMessage>> + Send + 'static) -> Self {
        Self {
            items: items.boxed(),
            cancelled: None,
        }
    }

    /// A source that must also release its owner on domain cancellation, even when backpressured.
    pub fn guarded(
        items: impl Stream<Item = Result<ApiMessage>> + Send + 'static,
        cancelled: impl Future<Output = ApiError> + Send + 'static,
    ) -> Self {
        Self {
            items: items.boxed(),
            cancelled: Some(Box::pin(cancelled)),
        }
    }
}

impl Stream for ApiStream {
    type Item = Result<ApiMessage>;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if let Some(cancelled) = &mut self.cancelled
            && let Poll::Ready(error) = cancelled.as_mut().poll(context)
        {
            *self = Self::new(stream::empty());
            return Poll::Ready(Some(Err(error)));
        }
        self.items.as_mut().poll_next(context)
    }
}

/// Creates a one-item stream handoff and its separately owned forwarding driver.
///
/// The owner must drive the returned future until settlement. Dropping the consumer
/// releases its producer; retirement and revocation release an unpolled producer.
/// Reserve precedes polling the source, and failure cannot become a clean EOF.
pub fn supervised_stream(
    source: ApiStream,
    maximum_response_bytes: usize,
    retiring: CancellationToken,
    revoked: Option<CancellationToken>,
) -> (ApiStream, BoxFuture<'static, ()>) {
    let (sender, receiver) = mpsc::channel(1);
    let (terminal, end) = oneshot::channel();
    let output = Forwarded {
        receiver: Some(receiver),
        terminal: end,
    };
    let driver = Box::pin(async move {
        let ApiStream {
            mut items,
            cancelled,
        } = source;
        let stopped = async {
            tokio::select! {
                biased;
                () = retiring.cancelled() => Err(ApiError::ShuttingDown),
                Some(()) = OptionFuture::from(revoked.as_ref().map(CancellationToken::cancelled)) => Err(ApiError::Unauthorized),
                Some(error) = OptionFuture::from(cancelled) => Err(error),
                () = sender.closed() => Ok(()),
            }
        };
        tokio::pin!(stopped);
        let end = loop {
            // Reserve the single channel slot before asking the domain to materialize
            // another item. No unbounded producer queue exists behind a slow consumer.
            let permit = tokio::select! {
                biased;
                end = &mut stopped => break end,
                permit = sender.reserve() => match permit { Ok(permit) => permit, Err(_) => return },
            };
            let item = tokio::select! {
                biased;
                end = &mut stopped => break end,
                item = items.next() => item,
            };
            match item {
                None => break Ok(()),
                Some(Err(error)) => break Err(error),
                Some(Ok(message)) if message.encoded_len() > maximum_response_bytes => {
                    break Err(ApiError::Backend(
                        "stream item exceeds registered bound".into(),
                    ));
                }
                Some(Ok(message)) => {
                    permit.send(message);
                }
            }
        };
        drop(items);
        let _ = terminal.send(end);
    });
    (ApiStream::new(output), driver)
}

struct Forwarded {
    receiver: Option<mpsc::Receiver<ApiMessage>>,
    terminal: oneshot::Receiver<Result<()>>,
}
impl Stream for Forwarded {
    type Item = Result<ApiMessage>;
    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let Self { receiver, terminal } = self.get_mut();
        let Some(messages) = receiver else {
            return Poll::Ready(None);
        };
        // Normal EOF requires a free slot. An error invalidates any undelivered item.
        if let Poll::Ready(result) = Pin::new(terminal).poll(context) {
            *receiver = None;
            return Poll::Ready(match result {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(Err(error)),
                Err(_) => Some(Err(ApiError::Backend(
                    "subscription task stopped without an end".into(),
                ))),
            });
        }
        match messages.poll_recv(context) {
            Poll::Ready(Some(item)) => Poll::Ready(Some(Ok(item))),
            // The terminal signal alone distinguishes completion from driver loss.
            Poll::Ready(None) | Poll::Pending => Poll::Pending,
        }
    }
}
