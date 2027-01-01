//! Shared bounded byte-tail ring buffer and spill continuation for subprocess output.

use rsi_process::{
    OutputChanges, ProcessCapture, ProcessError, ProcessOutput, ProcessRead, Result,
};
use rsi_spill::{MAXIMUM_SPILL_READ_BYTES, SpillCapture, SpillRef};
use std::fmt::Debug;
use std::sync::{Arc, Mutex};

#[derive(Debug)]
pub(crate) struct Tail<R> {
    changes: OutputChanges,
    pub(crate) maximum: usize,
    inner: Mutex<ByteTail>,
    pub(crate) reservation: Arc<R>,
}

#[derive(Debug, Default)]
struct ByteTail {
    bytes: Vec<u8>,
    end: usize,
    total: u64,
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

impl ByteTail {
    fn capture(&mut self, chunk: &[u8], maximum: usize) {
        if let Capture::Waiting(plan) = &self.capture {
            if plan.inline.is_some() && self.end + chunk.len() <= maximum {
                return;
            }
            self.capture = Capture::start(plan, &self.bytes[..self.end])
                .map_or(Capture::None, Capture::Writing);
        }
        if let Capture::Writing(spill) = &self.capture
            && !spill.push(chunk)
        {
            self.capture = Capture::None;
        }
    }

    fn append(&mut self, mut chunk: &[u8], maximum: usize) {
        self.capture(chunk, maximum);
        if chunk.len() >= maximum {
            self.bytes.clear();
            self.end = 0;
            chunk = &chunk[chunk.len() - maximum..];
        }
        let (first, rest) = chunk.split_at(chunk.len().min(maximum - self.end));
        let next = self.end + first.len();
        if self.bytes.len() < maximum {
            // Before the first wrap the retained range is a single prefix.
            let capacity = self.bytes.capacity();
            if next > capacity {
                self.bytes
                    .reserve_exact(next.max(capacity * 2).min(maximum) - self.end);
            }
            self.bytes.extend_from_slice(first);
        } else {
            self.bytes[self.end..next].copy_from_slice(first);
        }
        if rest.is_empty() {
            self.end = next;
        } else {
            self.bytes[..rest.len()].copy_from_slice(rest);
            self.end = rest.len();
        }
    }

    fn suffix(&self, count: u64) -> Vec<u8> {
        let count = usize::try_from(count).expect("suffix fits the retained buffer");
        if count <= self.end {
            return self.bytes[self.end - count..self.end].to_vec();
        }
        let start = self.bytes.len() - (count - self.end);
        let mut bytes = Vec::with_capacity(count);
        bytes.extend_from_slice(&self.bytes[start..]);
        bytes.extend_from_slice(&self.bytes[..self.end]);
        bytes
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
            maximum,
            inner: Mutex::new(ByteTail {
                capture: capture.map_or(Capture::None, Capture::Waiting),
                ..ByteTail::default()
            }),
            reservation,
        }
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn disabled(reservation: Arc<R>) -> Self {
        Self {
            changes: OutputChanges::default(),
            maximum: 0,
            inner: Mutex::default(),
            reservation,
        }
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn reservation(&self) -> &Arc<R> {
        &self.reservation
    }

    pub(crate) fn push(&self, chunk: &[u8]) -> Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        let mut inner = self.lock();
        inner.total = inner
            .total
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| ProcessError::Io("process output offset overflow".into()))?;
        inner.append(chunk, self.maximum);
        drop(inner);
        self.changes.notify();
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ByteTail> {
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
            Capture::Waiting(plan) if drained && inner.end != 0 => {
                let bytes = &inner.bytes[..inner.end];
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
        if !(1..=32 * 1024).contains(&maximum) {
            return Err(ProcessError::InvalidInput(
                "invalid process peek bound".into(),
            ));
        }
        let inner = self.lock();
        let length = inner.total.min(maximum.min(self.maximum) as u64);
        Ok(ProcessRead {
            bytes: inner.suffix(length),
            oldest_offset: inner.total - length,
            next_offset: inner.total,
            lossy: inner.total > length,
            full_output: inner.capture.reference(),
        })
    }

    fn read_from(&self, offset: u64) -> Result<ProcessRead> {
        let inner = self.lock();
        if offset > inner.total {
            return Err(ProcessError::InvalidInput(
                "process output offset exceeds the stream tail".into(),
            ));
        }
        let oldest_offset = inner.total.saturating_sub(self.maximum as u64);
        Ok(ProcessRead {
            bytes: inner.suffix(inner.total - offset.max(oldest_offset)),
            oldest_offset,
            next_offset: inner.total,
            lossy: offset < oldest_offset,
            full_output: inner.capture.reference(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "capture tail requires a nonzero bound")]
    fn zero_capture_tail_is_rejected_at_construction() {
        let _tail = Tail::new(0, Arc::new(()));
    }

    #[test]
    fn disabled_tail_retains_zero_bytes_while_advancing_offsets() {
        let tail = Tail::disabled(Arc::new(()));
        assert_eq!(tail.inner.lock().unwrap().bytes.len(), 0);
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

    #[test]
    fn tail_overflow_keeps_exact_storage_and_raw_offsets() {
        for maximum in [1, 7, 8192, 1_048_576] {
            let tail = Tail::new(maximum, Arc::new(()));
            assert!(tail.inner.lock().unwrap().bytes.is_empty());
            let mut allocation = None;
            let mut all = Vec::new();
            for length in [0, 1, 2, 3, maximum - 1, maximum, maximum + 1, 8192, 3] {
                let chunk: Vec<_> = (0..length)
                    .map(|i| u8::try_from(i % 256).unwrap())
                    .collect();
                all.extend_from_slice(&chunk);
                tail.push(&chunk).unwrap();
                let inner = tail.inner.lock().unwrap();
                assert_eq!(inner.bytes.len(), all.len().min(maximum));
                assert!(inner.bytes.capacity() <= maximum);
                if all.len() == 1 {
                    assert_eq!(inner.bytes.capacity(), 1);
                }
                if all.len() >= maximum {
                    assert_eq!(
                        inner.bytes.as_ptr(),
                        *allocation.get_or_insert(inner.bytes.as_ptr())
                    );
                }
                drop(inner);
                let read = tail.read_from(0).unwrap();
                assert_eq!(read.bytes, all[all.len().saturating_sub(maximum)..]);
                for limit in [1, 11, 32 * 1024] {
                    let recent = tail.peek_tail(limit).unwrap();
                    let start = all.len().saturating_sub(limit.min(maximum));
                    assert_eq!(recent.bytes, all[start..]);
                    assert_eq!(recent.oldest_offset, start as u64);
                    assert_eq!(recent.next_offset, all.len() as u64);
                    assert_eq!(recent.lossy, start != 0);
                }
                assert_eq!(read.next_offset, all.len() as u64);
                assert_eq!(read.oldest_offset, all.len().saturating_sub(maximum) as u64);
            }
        }
    }
}
