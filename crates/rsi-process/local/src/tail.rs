//! Shared bounded byte-tail ring buffer and spill continuation for subprocess output.

use rsi_process::{ProcessError, ProcessOutput, ProcessRead, Result};
use std::fmt::Debug;
use std::sync::{Arc, Mutex};

#[derive(Debug)]
pub(crate) struct Tail<R> {
    changes: rsi_process::OutputChanges,
    pub(crate) capture: Option<Arc<dyn rsi_spill::SpillCapture>>,
    pub(crate) maximum: usize,
    inner: Mutex<ByteTail>,
    pub(crate) reservation: Arc<R>,
}

#[derive(Debug)]
struct ByteTail {
    bytes: Box<[u8]>,
    head: usize,
    length: usize,
    total: u64,
}

impl ByteTail {
    fn copy_from(&self, offset: usize) -> Vec<u8> {
        let length = self.length - offset;
        if length == 0 || self.bytes.is_empty() {
            return Vec::new();
        }
        let start = (self.head + offset) % self.bytes.len();
        let first = length.min(self.bytes.len() - start);
        let mut bytes = Vec::with_capacity(length);
        bytes.extend_from_slice(&self.bytes[start..start + first]);
        bytes.extend_from_slice(&self.bytes[..length - first]);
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
        capture: Option<Arc<dyn rsi_spill::SpillCapture>>,
    ) -> Self {
        assert!(maximum > 0, "capture tail requires a nonzero bound");
        Self {
            changes: Default::default(),
            capture,
            maximum,
            inner: Mutex::new(ByteTail {
                bytes: vec![0; maximum].into_boxed_slice(),
                head: 0,
                length: 0,
                total: 0,
            }),
            reservation,
        }
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn disabled(reservation: Arc<R>) -> Self {
        Self {
            changes: Default::default(),
            capture: None,
            maximum: 0,
            inner: Mutex::new(ByteTail {
                bytes: Box::new([]),
                head: 0,
                length: 0,
                total: 0,
            }),
            reservation,
        }
    }

    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) fn set_capture(&mut self, capture: Option<Arc<dyn rsi_spill::SpillCapture>>) {
        self.capture = capture;
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn maximum(&self) -> usize {
        self.maximum
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn reservation(&self) -> &Arc<R> {
        &self.reservation
    }

    pub(crate) fn push(&self, chunk: &[u8]) -> Result<()> {
        if let Some(capture) = &self.capture {
            capture.push(chunk);
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.total = inner
            .total
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| ProcessError::Io("process output offset overflow".into()))?;
        if self.maximum > 0 {
            let suffix = &chunk[chunk.len().saturating_sub(self.maximum)..];
            let excess = inner
                .length
                .saturating_add(suffix.len())
                .saturating_sub(self.maximum);
            inner.head = (inner.head + excess) % self.maximum;
            inner.length -= excess;
            let start = (inner.head + inner.length) % self.maximum;
            let first = suffix.len().min(self.maximum - start);
            inner.bytes[start..start + first].copy_from_slice(&suffix[..first]);
            inner.bytes[..suffix.len() - first].copy_from_slice(&suffix[first..]);
            inner.length += suffix.len();
        }
        drop(inner);
        self.changes.notify();
        Ok(())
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
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let length = inner.length.min(maximum);
        Ok(ProcessRead {
            bytes: inner.copy_from(inner.length - length),
            oldest_offset: inner.total - length as u64,
            next_offset: inner.total,
            lossy: inner.total > length as u64,
            full_output: self
                .capture
                .as_ref()
                .and_then(|capture| capture.reference()),
        })
    }

    fn read_from(&self, offset: u64) -> Result<ProcessRead> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if offset > inner.total {
            return Err(ProcessError::InvalidInput(
                "process output offset exceeds the stream tail".into(),
            ));
        }
        let retained = inner.length as u64;
        let oldest_offset = inner.total.saturating_sub(retained);
        let lossy = offset < oldest_offset;
        let start = usize::try_from(offset.max(oldest_offset).saturating_sub(oldest_offset))
            .map_err(|_| ProcessError::InvalidInput("process output offset is too large".into()))?;
        Ok(ProcessRead {
            bytes: inner.copy_from(start),
            oldest_offset,
            next_offset: inner.total,
            lossy,
            full_output: self
                .capture
                .as_ref()
                .and_then(|capture| capture.reference()),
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
            let allocation = tail.inner.lock().unwrap().bytes.as_ptr();
            let mut all = Vec::new();
            for length in [maximum - 1, maximum, maximum + 1, 8192, 3] {
                let chunk: Vec<_> = (0..length)
                    .map(|i| u8::try_from(i % 256).unwrap())
                    .collect();
                all.extend_from_slice(&chunk);
                tail.push(&chunk).unwrap();
                let inner = tail.inner.lock().unwrap();
                assert_eq!(inner.bytes.len(), maximum);
                assert_eq!(inner.bytes.as_ptr(), allocation);
                drop(inner);
                let read = tail.read_from(0).unwrap();
                assert_eq!(read.bytes, all[all.len().saturating_sub(maximum)..]);
                assert_eq!(read.next_offset, all.len() as u64);
                assert_eq!(read.oldest_offset, all.len().saturating_sub(maximum) as u64);
            }
        }
    }
}
