//! Local capture reservations, stream notifications and Spill continuation.

use rsi_process::{OutputChanges, OutputTail, ProcessCapture, ProcessOutput, ProcessRead, Result};
use rsi_spill::{MAXIMUM_SPILL_READ_BYTES, SpillCapture, SpillRef};
use std::fmt::Debug;
use std::sync::{Arc, Mutex};

#[derive(Debug)]
pub(crate) struct Tail<R> {
    changes: OutputChanges,
    inner: Mutex<Captured>,
    pub(crate) reservation: Arc<R>,
}

#[derive(Debug, Default)]
struct Captured {
    tail: OutputTail,
    capture: Capture,
}

#[derive(Debug, Default)]
enum Capture {
    #[default]
    None,
    Waiting(ProcessCapture),
    Writing(Arc<dyn SpillCapture>),
    Complete(SpillRef),
}

impl Capture {
    // Before the first overflow the prefix lies contiguously in the ring.
    fn start(plan: &ProcessCapture, prefix: &[u8]) -> Option<Arc<dyn SpillCapture>> {
        let spill = plan.sink.capture()?;
        for chunk in prefix.chunks(MAXIMUM_SPILL_READ_BYTES) {
            if !spill.push(chunk) {
                return None;
            }
        }
        Some(spill)
    }

    fn reference(&self) -> Option<SpillRef> {
        match self {
            Self::Complete(reference) => Some(reference.clone()),
            _ => None,
        }
    }
}

impl Captured {
    fn capture(&mut self, chunk: &[u8]) {
        if let Capture::Waiting(plan) = &self.capture {
            let prefix = self
                .tail
                .complete()
                .expect("capture begins before truncation");
            if plan.inline.is_some() && prefix.len() + chunk.len() <= self.tail.maximum() {
                return;
            }
            self.capture = Capture::start(plan, prefix).map_or(Capture::None, Capture::Writing);
        }
        if let Capture::Writing(spill) = &self.capture
            && !spill.push(chunk)
        {
            self.capture = Capture::None;
        }
    }
}

impl<R> Tail<R> {
    #[cfg_attr(all(not(unix), not(test)), allow(dead_code))]
    pub(crate) fn new(maximum: usize, reservation: Arc<R>) -> Self {
        Self::with_capture(maximum, reservation, None)
    }

    pub(crate) fn with_capture(
        maximum: usize,
        reservation: Arc<R>,
        capture: Option<ProcessCapture>,
    ) -> Self {
        assert!(maximum > 0, "capture tail requires a nonzero bound");
        Self {
            changes: OutputChanges::default(),
            inner: Mutex::new(Captured {
                tail: OutputTail::new(maximum),
                capture: capture.map_or(Capture::None, Capture::Waiting),
            }),
            reservation,
        }
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn disabled(reservation: Arc<R>) -> Self {
        Self {
            changes: OutputChanges::default(),
            inner: Mutex::default(),
            reservation,
        }
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn reservation(&self) -> &Arc<R> {
        &self.reservation
    }

    #[cfg(windows)]
    pub(crate) fn maximum(&self) -> usize {
        self.lock().tail.maximum()
    }

    pub(crate) fn push(&self, chunk: &[u8]) -> Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        let mut inner = self.lock();
        inner.capture(chunk);
        inner.tail.push(chunk)?;
        drop(inner);
        self.changes.notify();
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Captured> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn settle(&self, drained: bool) -> Option<Arc<dyn SpillCapture>> {
        let mut inner = self.lock();
        match std::mem::take(&mut inner.capture) {
            Capture::Writing(spill) if drained => Some(spill),
            Capture::Writing(spill) => {
                spill.abandon();
                None
            }
            Capture::Waiting(plan) if drained => {
                let bytes = inner
                    .tail
                    .complete()
                    .expect("capture begins before truncation");
                if bytes.is_empty() {
                    return None;
                }
                if plan.inline.is_some_and(|inline| inline(bytes)) {
                    return None;
                }
                Capture::start(&plan, bytes)
            }
            _ => None,
        }
    }

    async fn publish(&self, spill: Arc<dyn SpillCapture>) {
        if let Some(reference) = spill.finish().await {
            self.lock().capture = Capture::Complete(reference);
        }
    }

    // Publication has its own deadline, independent of pipe-drain grace.
    pub(crate) async fn settle_pair(stdout: &Self, stderr: &Self, drained: bool) {
        match (stdout.settle(drained), stderr.settle(drained)) {
            (Some(out), Some(err)) => {
                tokio::join!(stdout.publish(out), stderr.publish(err));
            }
            (Some(out), None) => stdout.publish(out).await,
            (None, Some(err)) => stderr.publish(err).await,
            (None, None) => {}
        }
    }
}

impl<R: Debug + Send + Sync + 'static> ProcessOutput for Tail<R> {
    fn changes(&self) -> Option<tokio::sync::watch::Receiver<()>> {
        Some(self.changes.subscribe())
    }

    fn peek_tail(&self, maximum: usize) -> Result<ProcessRead> {
        let inner = self.lock();
        let mut read = inner.tail.peek_tail(maximum)?;
        read.full_output = inner.capture.reference();
        Ok(read)
    }

    fn read_from(&self, offset: u64) -> Result<ProcessRead> {
        let inner = self.lock();
        let mut read = inner.tail.read_from(offset)?;
        read.full_output = inner.capture.reference();
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_process::ProcessError;

    #[test]
    #[should_panic(expected = "capture tail requires a nonzero bound")]
    fn zero_capture_tail_is_rejected_at_construction() {
        let _tail = Tail::new(0, Arc::new(()));
    }

    #[test]
    fn disabled_tail_retains_zero_bytes_while_advancing_offsets() {
        let tail = Tail::disabled(Arc::new(()));
        assert_eq!(tail.lock().tail.maximum(), 0);
        tail.push(b"abc").unwrap();
        let read = tail.read_from(0).unwrap();
        assert!(read.bytes.is_empty());
        assert_eq!(read.oldest_offset, 3);
        assert_eq!(read.next_offset, 3);
        assert!(read.lossy);
        let peek = tail.peek_tail(4).unwrap();
        assert!(peek.bytes.is_empty());
        assert_eq!(peek.oldest_offset, 3);
        assert_eq!(peek.next_offset, 3);
        assert!(peek.lossy);
    }

    #[test]
    fn wrapped_tail_reads_requested_suffixes_and_preserves_offsets() {
        let tail = Tail::new(7, Arc::new(()));
        assert!(tail.read_from(0).unwrap().bytes.is_empty());
        tail.push(b"0123456").unwrap();
        tail.push(b"78").unwrap();
        let expired = tail.read_from(0).unwrap();
        assert_eq!(expired.bytes, b"2345678");
        assert_eq!(expired.oldest_offset, 2);
        assert_eq!(expired.next_offset, 9);
        assert!(expired.lossy);
        for (offset, bytes) in [(4, b"45678".as_slice()), (7, b"78"), (9, b"")] {
            let read = tail.read_from(offset).unwrap();
            assert_eq!(read.bytes, bytes);
            assert!(!read.lossy);
        }
        let peek = tail.peek_tail(4).unwrap();
        assert_eq!(peek.bytes, b"5678");
        assert_eq!(peek.oldest_offset, 5);
        assert_eq!(peek.next_offset, 9);
        assert!(peek.lossy);
    }

    #[test]
    fn lossy_tail_reads_translate_absolute_offsets_before_copying_retained_bytes() {
        let stream: Vec<u8> = (0..127).collect();
        for maximum in [1, 7, 32] {
            let tail = Tail::new(maximum, Arc::new(()));
            for chunk in [
                &stream[..5],
                &stream[5..7],
                &[],
                &stream[7..52],
                &stream[52..],
            ] {
                tail.push(chunk).unwrap();
            }
            let oldest = stream.len() - maximum;
            for offset in 0..=stream.len() {
                let read = tail.read_from(offset as u64).unwrap();
                assert_eq!(read.bytes, stream[offset.max(oldest)..]);
                assert_eq!(read.oldest_offset, oldest as u64);
                assert_eq!(read.next_offset, stream.len() as u64);
                assert_eq!(read.lossy, offset < oldest);
            }
            assert!(matches!(
                tail.read_from(stream.len() as u64 + 1),
                Err(ProcessError::InvalidInput(_))
            ));
        }
    }
}
