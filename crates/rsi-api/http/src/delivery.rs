use crate::server::Body;
use bytes::Bytes;
use futures_util::task::AtomicWaker;
use http_body_util::BodyExt;
use rsi_api_protocol::ApiAdmission;
use rsi_counters::Mutex;
use std::{
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::{Notify, OwnedSemaphorePermit, Semaphore},
    time::Instant,
};

pub(crate) fn reserve_slot(
    pool: &Arc<Semaphore>,
) -> rsi_api_protocol::Result<OwnedSemaphorePermit> {
    rsi_counters::observe!(Budgets);
    pool.clone()
        .try_acquire_owned()
        .map_err(|_| rsi_api_protocol::ApiError::Capacity)
}

// A delivery keeps its lease through the last codec slice. The connection then
// owns it until flush, or through socket close for an HTTP/1.1 upgrade.
enum Admission {
    Handshake(OwnedSemaphorePermit),
    Asset(OwnedSemaphorePermit),
    Operation(ApiAdmission),
    Mux,
}

pub(crate) struct Delivery {
    activity: Arc<Activity>,
    id: u64,
    admission: Option<Admission>,
}

impl Delivery {
    pub fn admit(&mut self, admission: ApiAdmission) {
        self.admission = Some(Admission::Operation(admission));
    }

    pub fn admit_asset(&mut self, pool: &Arc<Semaphore>) -> rsi_api_protocol::Result<()> {
        self.admission = Some(Admission::Asset(reserve_slot(pool)?));
        Ok(())
    }

    pub fn admit_mux(&mut self) {
        self.admission = Some(Admission::Mux);
    }

    pub fn upgraded(&self) {
        self.update(|stream| stream.upgraded = true);
    }

    fn update(&self, change: impl FnOnce(&mut StreamDelivery)) {
        let mut state = self.activity.lock();
        let stream = state
            .active
            .get_mut(&self.id)
            .expect("delivery owns its stream");
        let previous = stream.deadline;
        change(stream);
        if previous.is_none()
            && let Some(deadline) = stream.deadline
        {
            self.activity.schedule(state, deadline);
        }
    }

    pub fn response(self, response: http::Response<Body>) -> http::Response<Body> {
        let streaming = response
            .headers()
            .get(http::header::CONTENT_TYPE)
            .is_some_and(|value| value == "text/event-stream");
        self.update(|stream| stream.deadline = Some(delivery_deadline()));
        let delivery = Arc::new(self);
        response.map(|body| {
            body.map_frame(move |frame| {
                frame.map_data(|bytes| {
                    if streaming {
                        delivery.update(|stream| {
                            *stream.frames.get_or_insert(0) += 1;
                            stream.deadline.get_or_insert_with(delivery_deadline);
                        });
                    }
                    Bytes::from_owner(FrameOwner {
                        bytes,
                        delivery: delivery.clone(),
                        streaming,
                    })
                })
            })
            .boxed_unsync()
        })
    }
}

fn delivery_deadline() -> Instant {
    Instant::now() + std::time::Duration::from_secs(30)
}

impl Drop for Delivery {
    fn drop(&mut self) {
        let mut state = self.activity.lock();
        if state.phase == Phase::Closed {
            state.active.remove(&self.id);
        } else {
            state
                .active
                .get_mut(&self.id)
                .expect("delivery owns its stream")
                .finished = self.admission.take();
            self.activity.flush_pending.store(true, Ordering::Release);
            drop(state);
            self.activity.changed.wake();
        }
    }
}

struct FrameOwner {
    bytes: Bytes,
    delivery: Arc<Delivery>,
    streaming: bool,
}
impl Drop for FrameOwner {
    fn drop(&mut self) {
        if self.streaming {
            self.delivery.update(|stream| {
                let outstanding = stream.frames.as_mut().expect("queued frame");
                *outstanding -= 1;
                if *outstanding == 0 {
                    self.delivery
                        .activity
                        .flush_pending
                        .store(true, Ordering::Release);
                }
            });
        }
    }
}
impl AsRef<[u8]> for FrameOwner {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

pub(crate) struct FlushIo<T> {
    inner: T,
    flush: FlushOwner,
}

enum FlushOwner {
    Http(Arc<Activity>),
    Upgraded { _admission: Admission },
    Closed,
}

impl FlushOwner {
    fn release(&mut self, close: bool) {
        if let Self::Http(activity) = self
            && let Some(admission) = activity.release(close)
        {
            *self = Self::Upgraded {
                _admission: admission,
            };
        } else if close {
            *self = Self::Closed;
        }
    }
}

impl<T> FlushIo<T> {
    pub fn new(inner: T, activity: Arc<Activity>) -> Self {
        Self {
            inner,
            flush: FlushOwner::Http(activity),
        }
    }
}
impl<T> Drop for FlushIo<T> {
    fn drop(&mut self) {
        self.flush.release(true);
    }
}
impl<T: AsyncRead + Unpin> AsyncRead for FlushIo<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if let FlushOwner::Http(activity) = &self.flush {
            activity.changed.register(cx.waker());
        }
        Pin::new(&mut self.inner).poll_read(cx, buffer)
    }
}
impl<T: AsyncWrite + Unpin> AsyncWrite for FlushIo<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, bytes)
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffers: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, buffers)
    }
    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.inner).poll_flush(cx);
        if result.is_ready() {
            self.flush.release(matches!(result, Poll::Ready(Err(_))));
        }
        result
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.inner).poll_shutdown(cx);
        if result.is_ready() {
            self.flush.release(true);
        }
        result
    }
}

pub(crate) struct Activity {
    slots: Arc<Semaphore>,
    state: Mutex<ActivityState>,
    timeout: Notify,
    changed: AtomicWaker,
    flush_pending: AtomicBool,
}
struct ActivityState {
    active: std::collections::BTreeMap<u64, StreamDelivery>,
    next: u64,
    idle: Option<(OwnedSemaphorePermit, Instant)>,
    check_at: Option<Instant>,
    phase: Phase,
}
#[derive(Eq, PartialEq)]
enum Phase {
    Open,
    // Admission is exhausted, but outstanding frames still require a flush.
    Closing,
    Closed,
}
impl ActivityState {
    fn deadline(&self) -> Option<Instant> {
        self.idle
            .as_ref()
            .map(|(_, deadline)| *deadline)
            .or_else(|| {
                self.active
                    .values()
                    .filter_map(|stream| stream.deadline)
                    .min()
            })
    }
}
#[derive(Default)]
struct StreamDelivery {
    deadline: Option<Instant>,
    // None covers finite replies and subscriptions awaiting their first frame.
    frames: Option<usize>,
    finished: Option<Admission>,
    upgraded: bool,
}

fn idle_deadline() -> Instant {
    Instant::now() + std::time::Duration::from_secs(10)
}

impl Activity {
    pub fn new(slots: Arc<Semaphore>, permit: OwnedSemaphorePermit) -> Arc<Self> {
        let deadline = idle_deadline();
        Arc::new(Self {
            slots,
            state: Mutex::new(ActivityState {
                active: std::collections::BTreeMap::new(),
                next: 0,
                idle: Some((permit, deadline)),
                check_at: Some(deadline),
                phase: Phase::Open,
            }),
            timeout: Notify::new(),
            changed: AtomicWaker::new(),
            flush_pending: AtomicBool::new(false),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ActivityState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    // An earlier timer is still a valid time to check for expiry. Only interrupt
    // the waiter for a shorter deadline or when it has no timer at all.
    fn schedule(&self, mut state: std::sync::MutexGuard<'_, ActivityState>, deadline: Instant) {
        if state.check_at.is_none_or(|at| deadline < at) {
            state.check_at = Some(deadline);
            drop(state);
            self.timeout.notify_one();
        }
    }

    pub fn start(self: &Arc<Self>) -> Option<Delivery> {
        let mut state = self.lock();
        if state.phase != Phase::Open {
            return None;
        }
        let permit = state
            .idle
            .take()
            .map(|(permit, _)| permit)
            .or_else(|| reserve_slot(&self.slots).ok());
        let Some(permit) = permit else {
            state.phase = Phase::Closing;
            drop(state);
            self.timeout.notify_one();
            return None;
        };
        let id = state.next;
        state.next += 1;
        state.active.insert(id, StreamDelivery::default());
        Some(Delivery {
            activity: self.clone(),
            id,
            admission: Some(Admission::Handshake(permit)),
        })
    }

    fn release(&self, close: bool) -> Option<Admission> {
        if !close && !self.flush_pending.load(Ordering::Acquire) {
            return None;
        }
        // A lease may run application code on drop, outside the connection lock.
        let mut released = smallvec::SmallVec::<[ApiAdmission; 1]>::new();
        let mut state = self.lock();
        // Both producers set the flag under this lock. A later completion arms the next flush.
        self.flush_pending.store(false, Ordering::Relaxed);
        if close {
            state.phase = Phase::Closed;
            state.idle = None;
        }
        let mut permit = None;
        let mut upgrade = None;
        for (_, stream) in state.active.extract_if(.., |_, stream| {
            if stream.frames == Some(0) {
                stream.deadline = None;
            }
            stream.finished.is_some()
        }) {
            let admission = stream.finished.expect("extracted completed delivery");
            if stream.upgraded && !close {
                upgrade = Some(admission);
                continue;
            }
            match admission {
                Admission::Handshake(slot) => permit = Some(slot),
                Admission::Asset(slot) => drop(slot),
                Admission::Operation(lease) => released.push(lease),
                Admission::Mux => {}
            }
        }
        if upgrade.is_some() {
            // Only HTTP/1.1 switches the entire connection to a new protocol.
            debug_assert!(state.active.is_empty());
            return upgrade;
        }
        if state.phase == Phase::Open {
            if !state.active.is_empty() {
                return None;
            }
            if let Some(slot) = permit.or_else(|| reserve_slot(&self.slots).ok()) {
                let deadline = idle_deadline();
                state.idle = Some((slot, deadline));
                self.schedule(state, deadline);
                return None;
            }
            state.phase = Phase::Closing;
        }
        drop(state);
        self.timeout.notify_one();
        None
    }

    pub async fn expired(&self) {
        loop {
            let deadline = {
                let mut state = self.lock();
                if state.phase != Phase::Open {
                    return;
                }
                state.check_at = state.deadline();
                if state.check_at.is_some_and(|at| at <= Instant::now()) {
                    return;
                }
                state.check_at
            };
            if let Some(at) = deadline {
                tokio::select! {
                    () = self.timeout.notified() => {},
                    () = tokio::time::sleep_until(at) => {},
                }
            } else {
                self.timeout.notified().await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;
    use tokio::{io::AsyncWriteExt, sync::Semaphore};

    #[derive(Default)]
    struct Gate(Arc<AtomicBool>);
    impl AsyncWrite for Gate {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Ready(Ok(bytes.len()))
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            if self.0.load(Ordering::Acquire) {
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            }
        }
        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    struct WatchTimeout {
        activity: Arc<Activity>,
        wakes: std::sync::atomic::AtomicUsize,
        locked: AtomicBool,
    }

    impl std::task::Wake for WatchTimeout {
        fn wake(self: Arc<Self>) {
            if self.activity.state.try_lock().is_err() {
                self.locked.store(true, Ordering::Relaxed);
            }
            self.wakes.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn extending_idle_time_reuses_the_earlier_wake_and_checks_the_new_deadline() {
        let slots = Arc::new(Semaphore::new(1));
        let activity = Activity::new(slots.clone(), slots.clone().try_acquire_owned().unwrap());
        let monitor = Arc::new(WatchTimeout {
            activity: activity.clone(),
            wakes: 0.into(),
            locked: false.into(),
        });
        let waker = std::task::Waker::from(monitor.clone());
        let mut cx = Context::from_waker(&waker);
        let mut expiry = std::pin::pin!(activity.expired());
        assert!(expiry.as_mut().poll(&mut cx).is_pending());
        tokio::time::advance(std::time::Duration::from_secs(9)).await;
        for _ in 0..32 {
            drop(
                activity
                    .start()
                    .unwrap()
                    .response(http::Response::new(crate::server::full(Bytes::new()))),
            );
            activity.release(false);
        }
        assert_eq!(monitor.wakes.load(Ordering::Relaxed), 0);
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        assert!(expiry.as_mut().poll(&mut cx).is_pending());
        tokio::time::advance(std::time::Duration::from_secs(9)).await;
        assert!(expiry.as_mut().poll(&mut cx).is_ready());
    }

    #[tokio::test(start_paused = true)]
    async fn first_reply_earlier_idle_and_close_can_wake_a_parked_timeout_owner() {
        let slots = Arc::new(Semaphore::new(1));
        let activity = Activity::new(slots.clone(), slots.clone().try_acquire_owned().unwrap());
        let request = activity.start().unwrap();
        let monitor = Arc::new(WatchTimeout {
            activity: activity.clone(),
            wakes: 0.into(),
            locked: false.into(),
        });
        let waker = std::task::Waker::from(monitor.clone());
        let mut cx = Context::from_waker(&waker);
        let mut expiry = std::pin::pin!(activity.expired());
        assert!(expiry.as_mut().poll(&mut cx).is_pending());
        let response = request.response(http::Response::new(crate::server::full(Bytes::new())));
        assert_eq!(monitor.wakes.load(Ordering::Relaxed), 1);
        assert!(expiry.as_mut().poll(&mut cx).is_pending());
        drop(response);
        activity.release(false);
        assert_eq!(monitor.wakes.load(Ordering::Relaxed), 2);
        assert!(expiry.as_mut().poll(&mut cx).is_pending());
        activity.release(true);
        assert_eq!(monitor.wakes.load(Ordering::Relaxed), 3);
        assert!(
            !monitor.locked.load(Ordering::Relaxed),
            "deadline wake can inspect the connection"
        );
        assert!(expiry.as_mut().poll(&mut cx).is_ready());
    }

    #[tokio::test(start_paused = true)]
    async fn active_delivery_has_no_idle_deadline_and_flush_restarts_idle_ownership() {
        let slots = Arc::new(Semaphore::new(1));
        let activity = Activity::new(slots.clone(), slots.clone().try_acquire_owned().unwrap());
        let delivery = activity.start().unwrap();
        tokio::time::advance(std::time::Duration::from_secs(11)).await;
        assert!(activity.expired().now_or_never().is_none());
        drop(delivery);
        assert!(
            activity.expired().now_or_never().is_none(),
            "queued output remains active"
        );
        let gate = Gate::default();
        gate.0.store(true, Ordering::Release);
        let mut io = FlushIo::new(gate, activity.clone());
        io.flush().await.unwrap();
        assert_eq!(
            slots.available_permits(),
            0,
            "idle connection must retain admission"
        );
        assert!(activity.expired().now_or_never().is_none());
        tokio::time::advance(std::time::Duration::from_secs(10)).await;
        assert!(activity.expired().now_or_never().is_some());
        drop((io, activity));
        assert_eq!(slots.available_permits(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn one_flush_releases_completed_operations_without_renewing_the_other_stream() {
        let slots = Arc::new(Semaphore::new(3));
        let activity = Activity::new(slots.clone(), slots.clone().try_acquire_owned().unwrap());
        let slow = activity.start().unwrap();
        let bytes = http_body_util::Full::new(Bytes::from_static(b"stalled"))
            .map_err(|never| match never {})
            .boxed_unsync();
        let pending = slow.response(http::Response::new(bytes));
        tokio::time::advance(std::time::Duration::from_secs(29)).await;

        let calls = Arc::new(Semaphore::new(2));
        for _ in 0..2 {
            let mut other = activity.start().unwrap();
            other.admit(ApiAdmission::new(Arc::new(
                calls.clone().try_acquire_owned().unwrap(),
            )));
        }
        assert_eq!(calls.available_permits(), 0);
        activity.release(false);
        assert_eq!(calls.available_permits(), 2);
        assert!(activity.expired().now_or_never().is_none());
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        assert!(activity.expired().now_or_never().is_some());
        drop(pending);
        activity.release(true);
        assert_eq!(slots.available_permits(), 3);
    }

    #[tokio::test]
    async fn last_queued_frame_keeps_its_admission_until_transport_flush() {
        for asset in [false, true] {
            let slots = Arc::new(Semaphore::new(1));
            let connections = Arc::new(Semaphore::new(1));
            let flush = Activity::new(
                connections.clone(),
                connections.clone().try_acquire_owned().unwrap(),
            );
            let mut delivery = flush.start().unwrap();
            if asset {
                delivery.admit_asset(&slots).unwrap();
            } else {
                delivery.admit(ApiAdmission::new(Arc::new(
                    slots.clone().try_acquire_owned().unwrap(),
                )));
            }
            assert_eq!(connections.available_permits(), 1);
            let body = http_body_util::Full::new(Bytes::from_static(b"frame"))
                .map_err(|never| match never {})
                .boxed_unsync();
            let mut body = delivery.response(http::Response::new(body)).into_body();
            let bytes = body.frame().await.unwrap().unwrap().into_data().unwrap();
            let slice = bytes.slice(1..);
            drop(body);
            drop(bytes);
            assert_eq!(slots.available_permits(), 0);
            let gate = Gate::default();
            let ready = gate.0.clone();
            let mut io = FlushIo::new(gate, flush);
            // Even a flush cannot release authority while a codec frame is retained.
            ready.store(true, Ordering::Release);
            io.flush().await.unwrap();
            assert_eq!(slots.available_permits(), 0);
            ready.store(false, Ordering::Release);
            drop(slice);
            assert!(io.flush().now_or_never().is_none());
            assert_eq!(slots.available_permits(), 0);
            ready.store(true, Ordering::Release);
            io.flush().await.unwrap();
            assert_eq!(slots.available_permits(), 1);
            assert_eq!(connections.available_permits(), 0);
            drop(io);
            assert_eq!(connections.available_permits(), 1);
        }
    }

    #[test]
    fn closing_a_socket_keeps_the_classified_request_alive_until_the_handler_drops() {
        let slots = Arc::new(Semaphore::new(1));
        let activity = Activity::new(slots.clone(), slots.clone().try_acquire_owned().unwrap());
        let mut request = activity.start().unwrap();
        let lease = Arc::new(());
        request.admit(ApiAdmission::new(lease.clone()));
        assert_eq!(slots.available_permits(), 1);
        activity.release(true);
        assert_eq!(Arc::strong_count(&lease), 2);
        drop(request);
        assert_eq!(Arc::strong_count(&lease), 1);
        assert!(activity.lock().active.is_empty());
    }

    #[test]
    fn exhausted_downloads_leave_the_handshake_admitted_until_flush() {
        let slots = Arc::new(Semaphore::new(0));
        let connections = Arc::new(Semaphore::new(1));
        let activity = Activity::new(
            connections.clone(),
            connections.clone().try_acquire_owned().unwrap(),
        );
        let mut delivery = activity.start().unwrap();
        assert!(matches!(
            delivery.admit_asset(&slots),
            Err(rsi_api_protocol::ApiError::Capacity)
        ));
        assert_eq!(connections.available_permits(), 0);
        drop(delivery);
        activity.release(false);
        assert_eq!(connections.available_permits(), 0);
        activity.release(true);
        assert_eq!(connections.available_permits(), 1);
    }

    #[tokio::test]
    async fn unclassified_delivery_transfers_the_same_permit_back_on_flush() {
        let slots = Arc::new(Semaphore::new(1));
        let activity = Activity::new(slots.clone(), slots.clone().try_acquire_owned().unwrap());
        let delivery = activity.start().unwrap();
        let waiter = slots.acquire();
        tokio::pin!(waiter);
        assert!(waiter.as_mut().now_or_never().is_none());
        drop(delivery);
        activity.release(false);
        assert!(waiter.as_mut().now_or_never().is_none());
        assert!(activity.start().is_some());
        activity.release(true);
        assert!(waiter.now_or_never().unwrap().is_ok());
    }

    fn start_upgrade(activity: &Arc<Activity>) -> Arc<()> {
        let lease = Arc::new(());
        let mut delivery = activity.start().unwrap();
        delivery.admit(ApiAdmission::new(lease.clone()));
        delivery.upgraded();
        lease
    }

    #[tokio::test]
    async fn abandoning_the_protocol_switch_releases_the_lease_and_closes_admission() {
        let slots = Arc::new(Semaphore::new(1));
        let activity = Activity::new(slots.clone(), slots.clone().try_acquire_owned().unwrap());
        let lease = start_upgrade(&activity);
        let mut io = FlushIo::new(Gate::default(), activity.clone());
        assert!(io.flush().now_or_never().is_none());
        assert_eq!(Arc::strong_count(&lease), 2);
        drop(io);
        assert_eq!(Arc::strong_count(&lease), 1);
        assert!(activity.start().is_none());
    }

    #[tokio::test]
    async fn a_flushed_upgrade_keeps_only_its_lease_until_socket_close() {
        for shutdown in [false, true] {
            let slots = Arc::new(Semaphore::new(1));
            let activity = Activity::new(slots.clone(), slots.clone().try_acquire_owned().unwrap());
            let lease = start_upgrade(&activity);
            let registry = Arc::downgrade(&activity);
            let gate = Gate::default();
            let ready = gate.0.clone();
            let mut io = FlushIo::new(gate, activity);
            assert!(io.flush().now_or_never().is_none());
            assert!(registry.upgrade().is_some());
            ready.store(true, Ordering::Release);
            io.flush().await.unwrap();
            assert!(
                registry.upgrade().is_none(),
                "upgrade released HTTP delivery state"
            );
            assert_eq!(slots.available_permits(), 1);
            io.write_all(b"frame").await.unwrap();
            io.flush().await.unwrap();
            assert_eq!(Arc::strong_count(&lease), 2);
            if shutdown {
                io.shutdown().await.unwrap();
                assert_eq!(Arc::strong_count(&lease), 1);
            }
            drop(io);
            assert_eq!(Arc::strong_count(&lease), 1);
        }
    }

    #[test]
    fn close_retires_a_busy_stream_even_after_flush_with_no_completed_delivery() {
        let slots = Arc::new(Semaphore::new(1));
        let activity = Activity::new(slots.clone(), slots.clone().try_acquire_owned().unwrap());
        let stream = activity.start().unwrap();
        activity.release(false);
        assert_eq!(slots.available_permits(), 0);
        activity.release(true);
        assert!(activity.start().is_none());
        drop(stream);
        assert_eq!(slots.available_permits(), 1);
    }

    #[tokio::test]
    async fn socket_disposal_releases_queued_and_later_dropped_frames() {
        let slots = Arc::new(Semaphore::new(2));
        let flush = Activity::new(slots.clone(), slots.clone().try_acquire_owned().unwrap());
        let first = flush.start().unwrap();
        let second = flush.start().unwrap();
        drop(first);
        assert_eq!(slots.available_permits(), 0);
        drop(FlushIo::new(Gate::default(), flush));
        assert_eq!(slots.available_permits(), 1);
        drop(second);
        assert_eq!(slots.available_permits(), 2);
    }
    #[tokio::test(start_paused = true)]
    async fn unpublished_bytes_and_idle_subscriptions_have_distinct_deadlines() {
        let slots = Arc::new(Semaphore::new(2));
        let activity = Activity::new(slots.clone(), slots.clone().try_acquire_owned().unwrap());
        let delivery = activity.start().unwrap();
        let flush = activity.clone();
        let monitor = Arc::new(WatchTimeout {
            activity: activity.clone(),
            wakes: 0.into(),
            locked: false.into(),
        });
        let waker = std::task::Waker::from(monitor.clone());
        let mut cx = Context::from_waker(&waker);
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel::<Bytes>();
        let body = http_body_util::StreamBody::new(futures_util::stream::unfold(
            receiver,
            |mut receiver| async {
                receiver.recv().await.map(|bytes| {
                    (
                        Ok::<_, std::io::Error>(hyper::body::Frame::data(bytes)),
                        receiver,
                    )
                })
            },
        ))
        .boxed_unsync();
        let mut body = delivery
            .response(
                http::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(body)
                    .unwrap(),
            )
            .into_body();
        let gate = Gate::default();
        gate.0.store(true, Ordering::Release);
        let mut io = FlushIo::new(gate, flush);
        assert_eq!(activity.lock().deadline(), Some(delivery_deadline()));
        let mut expiry = Box::pin(activity.expired());
        assert!(expiry.as_mut().poll(&mut cx).is_pending());
        for _ in 0..32 {
            sender.send(Bytes::from_static(b"data: batch\n\n")).unwrap();
            let frame = body.frame().await.unwrap().unwrap();
            io.flush().await.unwrap();
            drop(frame);
        }
        assert_eq!(monitor.wakes.load(Ordering::Relaxed), 0);
        drop(expiry);
        drop(waker);
        drop(monitor);
        io.flush().await.unwrap();
        assert!(activity.lock().deadline().is_none());
        tokio::time::advance(std::time::Duration::from_secs(31)).await;
        assert!(
            activity.expired().now_or_never().is_none(),
            "idle subscription must survive"
        );
        sender.send(Bytes::from_static(b"data: live\n\n")).unwrap();
        let frame = body.frame().await.unwrap().unwrap();
        io.flush().await.unwrap();
        tokio::time::advance(std::time::Duration::from_secs(29)).await;
        assert!(activity.expired().now_or_never().is_none());
        // Other successful writes cannot renew a frame still held by the codec.
        io.flush().await.unwrap();
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        assert!(activity.expired().now_or_never().is_some());
        drop((frame, body, io, activity));
        assert_eq!(slots.available_permits(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn response_deadline_does_not_require_the_codec_to_poll_its_body() {
        for streaming in [false, true] {
            let slots = Arc::new(Semaphore::new(1));
            let activity = Activity::new(slots.clone(), slots.clone().try_acquire_owned().unwrap());
            let delivery = activity.start().unwrap();
            let body = http_body_util::Full::new(Bytes::from_static(b"data"))
                .map_err(|never| match never {})
                .boxed_unsync();
            let mime = if streaming {
                "text/event-stream"
            } else {
                "text/plain"
            };
            let _response = delivery.response(
                http::Response::builder()
                    .header("content-type", mime)
                    .body(body)
                    .unwrap(),
            );
            tokio::time::advance(std::time::Duration::from_secs(30)).await;
            assert!(activity.expired().now_or_never().is_some());
        }
    }
}
