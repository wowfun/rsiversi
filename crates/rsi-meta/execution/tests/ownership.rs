use futures_util::future::BoxFuture;
use rsi_meta_execution::{Backend, Execution};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[tokio::test]
async fn dropping_task_waiter_does_not_cancel_owned_work() {
    let execution = Execution::native(tokio::runtime::Handle::current());
    let release = Arc::new(tokio::sync::Notify::new());
    let (completed, completion) = tokio::sync::oneshot::channel();
    let task = execution.spawn({
        let release = release.clone();
        async move {
            release.notified().await;
            completed.send(17).unwrap();
        }
    });
    drop(task);
    release.notify_one();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), completion)
            .await
            .unwrap()
            .unwrap(),
        17
    );
}

#[test]
fn detached_work_runs_on_the_captured_backend_without_an_ambient_runtime() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (release, released) = tokio::sync::oneshot::channel();
    let (complete, completed) = tokio::sync::oneshot::channel();
    Execution::native(runtime.handle().clone()).spawn_detached(async move {
        released.await.unwrap();
        complete.send(19).unwrap();
    });
    release.send(()).unwrap();
    assert_eq!(runtime.block_on(completed).unwrap(), 19);
}

#[tokio::test]
async fn dropping_preparation_waiter_keeps_the_job_owned() {
    let execution = Execution::native(tokio::runtime::Handle::current());
    let (release, released) = std::sync::mpsc::sync_channel(1);
    let (completed, completion) = tokio::sync::oneshot::channel();
    let job = execution.prepare(move || {
        released.recv_timeout(Duration::from_secs(5)).unwrap();
        completed.send(23).unwrap();
    });
    drop(job);
    release.send(()).unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), completion)
            .await
            .unwrap()
            .unwrap(),
        23
    );
}

#[tokio::test(start_paused = true)]
async fn resetting_a_deadline_leaves_existing_timers_and_copies_alone() {
    let execution = Execution::native(tokio::runtime::Handle::current());
    let mut deadline = execution.deadline_after(Duration::from_secs(5));
    let original = deadline.clone();
    let timer = deadline.timer();
    tokio::time::advance(Duration::from_secs(3)).await;
    deadline.reset_after(Duration::from_secs(5));
    timer.await;
    assert!(original.has_elapsed());
    assert!(!deadline.has_elapsed());
    tokio::time::advance(Duration::from_secs(3)).await;
    assert!(deadline.has_elapsed());
}

#[tokio::test(start_paused = true)]
async fn expired_deadline_does_not_poll_a_ready_mutation() {
    let execution = Execution::native(tokio::runtime::Handle::current());
    let deadline = execution.deadline_after(Duration::from_secs(1));
    tokio::time::advance(Duration::from_secs(2)).await;
    let mut polled = false;
    assert!(
        deadline
            .timeout(async {
                polled = true;
            })
            .await
            .is_err()
    );
    assert!(!polled);
}

#[derive(Debug, Default)]
struct ManualClock {
    seconds: AtomicU64,
    alarms: AtomicU64,
}

impl Backend for ManualClock {
    fn spawn(&self, _: BoxFuture<'static, ()>) {
        panic!("this scenario does not schedule tasks");
    }

    fn prepare(&self, _: Box<dyn FnOnce() + Send>) {
        panic!("this scenario does not prepare tasks");
    }

    fn now(&self) -> Duration {
        Duration::from_secs(self.seconds.load(Ordering::SeqCst))
    }

    fn sleep_until(&self, _: Duration) -> BoxFuture<'static, ()> {
        self.alarms.fetch_add(1, Ordering::SeqCst);
        // No timer wake can interrupt a synchronous poll in a Worker.
        Box::pin(std::future::pending())
    }
}

#[tokio::test]
async fn timers_only_arm_for_polled_waits_and_pending_work() {
    let clock = Arc::new(ManualClock::default());
    let execution = Execution::new(clock.clone());
    let deadline = execution.deadline_after(Duration::from_secs(1));
    let wait = deadline.wait();
    assert_eq!(clock.alarms.load(Ordering::SeqCst), 0);
    assert_eq!(deadline.timeout(std::future::ready(7)).await, Ok(7));
    assert_eq!(clock.alarms.load(Ordering::SeqCst), 0);
    let mut wait = std::pin::pin!(wait);
    assert!(futures_util::poll!(&mut wait).is_pending());
    assert_eq!(clock.alarms.load(Ordering::SeqCst), 1);
    let mut work = std::pin::pin!(deadline.timeout(std::future::pending::<()>()));
    assert!(futures_util::poll!(&mut work).is_pending());
    assert!(futures_util::poll!(&mut work).is_pending());
    assert_eq!(clock.alarms.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn pending_deadline_wins_before_repolling_ready_work() {
    let execution = Execution::native(tokio::runtime::Handle::current());
    let deadline = execution.deadline_after(Duration::from_secs(1));
    let polls = AtomicU64::new(0);
    let mut result = std::pin::pin!(deadline.timeout(std::future::poll_fn(|_| {
        if polls.fetch_add(1, Ordering::SeqCst) == 0 {
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(7)
        }
    })));
    assert!(futures_util::poll!(&mut result).is_pending());
    tokio::time::advance(Duration::from_secs(2)).await;
    assert!(result.await.is_err());
    assert_eq!(polls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn synchronous_work_cannot_publish_after_its_deadline() {
    let clock = Arc::new(ManualClock::default());
    let execution = Execution::new(clock.clone());
    let deadline = execution.deadline_after(Duration::from_secs(1));
    let mut completed = false;
    let result = deadline
        .timeout(async {
            clock.seconds.store(2, Ordering::SeqCst);
            completed = true;
            17
        })
        .await;
    assert!(
        completed,
        "the deadline must initially allow the work to run"
    );
    assert!(result.is_err(), "the late result must not be published");
}

#[tokio::test]
async fn finished_waiter_is_released_before_result_publication() {
    struct AdvanceOnDrop<'a>(&'a ManualClock);
    impl Drop for AdvanceOnDrop<'_> {
        fn drop(&mut self) {
            self.0.seconds.store(2, Ordering::SeqCst);
        }
    }
    let clock = Arc::new(ManualClock::default());
    let execution = Execution::new(clock.clone());
    let deadline = execution.deadline_after(Duration::from_secs(1));
    let guard = AdvanceOnDrop(&clock);
    let waiter = std::future::poll_fn(move |_| {
        let _guard = &guard;
        std::task::Poll::Ready(())
    });
    assert!(deadline.timeout(waiter).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn delayed_timer_keeps_the_original_deadline_and_sleep_starts_on_first_poll() {
    let execution = Execution::native(tokio::runtime::Handle::current());
    let interval = Duration::from_secs(30);
    let deadline = execution.deadline_after(interval);
    let mut sleep = std::pin::pin!(execution.sleep(interval));
    tokio::time::advance(Duration::from_secs(29)).await;
    let mut timer = deadline.timer();
    assert!(futures_util::poll!(&mut timer).is_pending());
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(futures_util::poll!(&mut timer).is_ready());
    assert!(futures_util::poll!(&mut sleep).is_pending());
    tokio::time::advance(interval).await;
    assert!(futures_util::poll!(&mut sleep).is_ready());
}
