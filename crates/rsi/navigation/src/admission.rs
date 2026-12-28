use futures_util::future::BoxFuture;
use rsi_api_protocol::{ApiError, Result};
use rsi_meta::Execution;
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError, oneshot};
use tokio_util::task::task_tracker::TaskTrackerToken;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[derive(Debug)]
pub(super) struct Admission {
    pub(super) slots: Arc<Semaphore>,
    pub(super) tasks: TaskTracker,
    read_stop: CancellationToken,
    execution: Execution,
}

impl Admission {
    pub(super) fn new(slots: usize, execution: Execution) -> Arc<Self> {
        Arc::new(Self {
            slots: Arc::new(Semaphore::new(slots)),
            tasks: TaskTracker::new(),
            read_stop: CancellationToken::new(),
            execution,
        })
    }

    fn admit(&self) -> Result<(OwnedSemaphorePermit, TaskTrackerToken)> {
        // Register first. Closing the semaphore either refuses this request
        // or finds its drain token already held through the end of the work.
        let drain = self.tasks.token();
        rsi_counters::observe!(Budgets);
        let permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|error| match error {
                TryAcquireError::Closed => ApiError::ShuttingDown,
                TryAcquireError::NoPermits => ApiError::Capacity,
            })?;
        Ok((permit, drain))
    }

    pub(super) fn run_mutation<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> BoxFuture<'static, Result<T>>,
    ) -> Result<BoxFuture<'static, Result<T>>> {
        let admission = self.admit()?;
        let future = work();
        let task = self.execution.spawn(async move {
            let _admission = admission;
            future.await
        });
        Ok(Box::pin(async move {
            task.await.map_err(|_| ApiError::OutcomeUnknown)?
        }))
    }

    pub(super) fn run_read<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce() -> BoxFuture<'static, Result<T>> + Send + 'static,
    ) -> Result<BoxFuture<'static, Result<T>>> {
        if self.slots.is_closed() {
            return Err(ApiError::ShuttingDown);
        }
        let owner = self.clone();
        Ok(Box::pin(async move {
            let admission = owner.admit()?;
            let (mut reply, response) = oneshot::channel();
            let stop = owner.read_stop.clone();
            owner.execution.spawn_detached(async move {
                let result = tokio::select! {
                    biased;
                    () = reply.closed() => return,
                    () = stop.cancelled() => Err(ApiError::ShuttingDown),
                    result = async move { work().await } => result,
                };
                drop(admission);
                let _ = reply.send(result);
            });
            response.await.map_err(|_| ApiError::Unavailable)?
        }))
    }

    // A single publication can wake more clients than there are read slots.
    // Wait in the subscription's existing task, releasing admission before delivery.
    pub(super) async fn stream_read<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        let _drain = self.tasks.token();
        rsi_counters::observe!(Budgets);
        let _slot = self
            .slots
            .acquire()
            .await
            .map_err(|_| ApiError::ShuttingDown)?;
        tokio::select! {
            biased;
            () = self.read_stop.cancelled() => Err(ApiError::ShuttingDown),
            result = work => result,
        }
    }

    pub(super) async fn close(&self) {
        self.slots.close();
        self.read_stop.cancel();
        self.tasks.close();
        self.tasks.wait().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stream_fanout_waits_for_capacity_and_releases_it_before_delivery() {
        let admission = Admission::new(1, Execution::native(tokio::runtime::Handle::current()));
        let blocker = admission.slots.acquire().await.unwrap();
        let mut first = Box::pin(admission.stream_read(async { Ok(1) }));
        let mut second = Box::pin(admission.stream_read(async { Ok(2) }));
        assert!(futures_util::poll!(&mut first).is_pending());
        assert!(futures_util::poll!(&mut second).is_pending());
        drop(blocker);
        assert_eq!(first.await.unwrap(), 1);
        assert_eq!(second.await.unwrap(), 2);
        assert!(admission.tasks.is_empty());
        let mut stalled = Box::pin(admission.stream_read(std::future::pending::<Result<()>>()));
        assert!(futures_util::poll!(&mut stalled).is_pending());
        let mut queued = Box::pin(admission.stream_read(async { Ok(()) }));
        assert!(futures_util::poll!(&mut queued).is_pending());
        let ((), stalled, queued) = tokio::join!(admission.close(), stalled, queued);
        assert_eq!(stalled, Err(ApiError::ShuttingDown));
        assert_eq!(queued, Err(ApiError::ShuttingDown));
    }
    #[tokio::test]
    async fn retired_admission_rejects_both_entry_points_without_constructing_work() {
        let admission = Admission::new(1, Execution::native(tokio::runtime::Handle::current()));
        admission.close().await;
        assert!(matches!(
            admission.run_read::<()>(|| unreachable!()),
            Err(ApiError::ShuttingDown)
        ));
        assert!(matches!(
            admission.run_mutation::<()>(|| unreachable!()),
            Err(ApiError::ShuttingDown)
        ));
        assert!(admission.tasks.is_empty());
    }

    #[tokio::test]
    async fn retirement_settles_a_polled_read_even_while_its_waiter_is_parked() {
        let admission = Admission::new(1, Execution::native(tokio::runtime::Handle::current()));
        let mut read = admission
            .run_read(|| Box::pin(std::future::pending::<Result<()>>()))
            .unwrap();
        assert!(futures_util::poll!(&mut read).is_pending());
        tokio::time::timeout(std::time::Duration::from_millis(100), admission.close())
            .await
            .expect("retirement must not require the caller to resume polling");
        assert_eq!(admission.slots.available_permits(), 1);
        assert_eq!(read.await, Err(ApiError::ShuttingDown));
    }
    #[tokio::test]
    async fn unpolled_reads_do_not_construct_work_or_reserve_request_capacity() {
        let admission = Admission::new(1, Execution::native(tokio::runtime::Handle::current()));
        let constructed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let captured = constructed.clone();
        let lazy = admission
            .run_read(move || {
                captured.store(true, std::sync::atomic::Ordering::SeqCst);
                Box::pin(async { Ok(()) })
            })
            .unwrap();
        assert!(!constructed.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(admission.slots.available_permits(), 1);
        admission
            .run_read(|| Box::pin(async { Ok(()) }))
            .unwrap()
            .await
            .unwrap();
        admission.close().await;
        assert_eq!(lazy.await, Err(ApiError::ShuttingDown));
        assert!(!constructed.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn retirement_drains_an_accepted_mutation_after_its_waiter_is_dropped() {
        let admission = Admission::new(2, Execution::native(tokio::runtime::Handle::current()));
        let (release, wait) = tokio::sync::oneshot::channel();
        let (published, receipt) = tokio::sync::oneshot::channel();
        let waiter = admission
            .run_mutation(|| {
                Box::pin(async move {
                    wait.await.unwrap();
                    published.send(()).unwrap();
                    Ok(())
                })
            })
            .unwrap();
        drop(waiter);
        let mut close = Box::pin(admission.close());
        assert!(futures_util::poll!(&mut close).is_pending());
        assert_eq!(admission.slots.available_permits(), 1);
        release.send(()).unwrap();
        close.await;
        receipt.await.unwrap();
        assert_eq!(admission.slots.available_permits(), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_first_poll_and_two_closes_settle_without_leaking_admission() {
        let admission = Admission::new(2, Execution::native(tokio::runtime::Handle::current()));
        let start = Arc::new(tokio::sync::Barrier::new(3));
        let read = admission
            .run_read(|| Box::pin(std::future::pending::<Result<()>>()))
            .unwrap();
        let reading = {
            let start = start.clone();
            tokio::spawn(async move {
                start.wait().await;
                read.await
            })
        };
        let mut closing = Vec::new();
        for _ in 0..2 {
            let admission = admission.clone();
            let start = start.clone();
            closing.push(tokio::spawn(async move {
                start.wait().await;
                admission.close().await;
            }));
        }
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            assert_eq!(reading.await.unwrap(), Err(ApiError::ShuttingDown));
            for close in closing {
                close.await.unwrap();
            }
        })
        .await
        .unwrap();
        assert!(admission.tasks.is_empty());
        assert_eq!(admission.slots.available_permits(), 2);
    }

    #[tokio::test]
    async fn first_poll_and_two_retirements_share_one_registration_boundary() {
        for poll_first in [false, true] {
            let admission = Admission::new(2, Execution::native(tokio::runtime::Handle::current()));
            let mut read = admission
                .run_read(|| Box::pin(std::future::pending::<Result<()>>()))
                .unwrap();
            if poll_first {
                assert!(futures_util::poll!(&mut read).is_pending());
            }
            let mut first = Box::pin(admission.close());
            let mut second = Box::pin(admission.close());
            if poll_first {
                assert!(futures_util::poll!(&mut first).is_pending());
                assert!(futures_util::poll!(&mut second).is_pending());
            } else {
                assert!(futures_util::poll!(&mut first).is_ready());
                assert!(futures_util::poll!(&mut second).is_ready());
            }
            assert_eq!(read.await, Err(ApiError::ShuttingDown));
            if poll_first {
                first.await;
                second.await;
            }
            assert!(admission.tasks.is_empty());
            assert_eq!(admission.slots.available_permits(), 2);
        }
    }
}
