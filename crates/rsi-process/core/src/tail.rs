//! Bounded raw output shared by providers with different stream and capture owners.

use crate::{ProcessError, ProcessRead, Result};

/// A single stream's retained byte window. Providers own synchronization and Spill.
#[derive(Default)]
pub struct OutputTail {
    maximum: usize,
    bytes: Vec<u8>,
    end: usize,
    next: u64,
}

impl std::fmt::Debug for OutputTail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutputTail")
            .field("next", &self.next)
            .field("retained", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

impl OutputTail {
    /// Starts empty with an admitted byte limit. Zero advances offsets without retaining data.
    #[must_use]
    pub fn new(maximum: usize) -> Self {
        Self {
            maximum,
            ..Self::default()
        }
    }

    /// The provider's admitted limit, independent of allocated storage.
    #[must_use]
    pub fn maximum(&self) -> usize {
        self.maximum
    }

    /// The original contiguous prefix while no bytes have been lost.
    #[must_use]
    pub fn complete(&self) -> Option<&[u8]> {
        (self.next == self.bytes.len() as u64).then_some(&self.bytes)
    }

    /// Appends the next consecutive bytes.
    pub fn push(&mut self, chunk: &[u8]) -> Result<()> {
        self.push_at(self.next, chunk)
    }

    /// Applies a captured frame at a whole-stream offset. A gap expires the previous window.
    pub fn push_at(&mut self, offset: u64, mut chunk: &[u8]) -> Result<()> {
        if offset < self.next {
            return Err(ProcessError::InvalidInput(
                "overlapping process output".into(),
            ));
        }
        let next_offset = offset
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| ProcessError::Io("process output offset overflow".into()))?;
        let maximum = self.maximum;
        if offset != self.next || chunk.len() >= maximum {
            self.bytes.clear();
            self.end = 0;
            chunk = &chunk[chunk.len().saturating_sub(maximum)..];
        }
        self.next = next_offset;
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
        Ok(())
    }

    /// Reads a whole-stream suffix, reporting any loss before its oldest retained byte.
    pub fn read_from(&self, offset: u64) -> Result<ProcessRead> {
        if offset > self.next {
            return Err(ProcessError::InvalidInput(
                "process output offset exceeds the stream tail".into(),
            ));
        }
        let oldest = self.next - self.bytes.len() as u64;
        Ok(ProcessRead {
            bytes: self.suffix(self.next - offset.max(oldest)),
            oldest_offset: oldest,
            next_offset: self.next,
            lossy: offset < oldest,
            full_output: None,
        })
    }

    /// Copies the newest bytes within the Process peek bound.
    pub fn peek_tail(&self, maximum: usize) -> Result<ProcessRead> {
        if !(1..=32 * 1024).contains(&maximum) {
            return Err(ProcessError::InvalidInput(
                "invalid process peek bound".into(),
            ));
        }
        let length = self.bytes.len().min(maximum) as u64;
        Ok(ProcessRead {
            bytes: self.suffix(length),
            oldest_offset: self.next - length,
            next_offset: self.next,
            lossy: self.next > length,
            full_output: None,
        })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gap_expires_the_whole_prefix_even_without_a_payload() {
        let mut tail = OutputTail::new(5);
        tail.push(b"ab").unwrap();
        assert_eq!(tail.complete(), Some(&b"ab"[..]));
        tail.push_at(4, b"c").unwrap();
        assert_eq!(tail.complete(), None);
        let read = tail.read_from(2).unwrap();
        assert_eq!(
            (read.oldest_offset, read.next_offset, read.lossy),
            (4, 5, true)
        );
        assert_eq!(read.bytes, b"c");
        assert_eq!(tail.peek_tail(5).unwrap(), read);
        tail.push_at(9, &[]).unwrap();
        let empty = tail.read_from(5).unwrap();
        assert!(empty.bytes.is_empty());
        assert_eq!(
            (empty.oldest_offset, empty.next_offset, empty.lossy),
            (9, 9, true)
        );
        tail.push(b"defghij").unwrap();
        assert_eq!(tail.read_from(11).unwrap().bytes, b"fghij");
        assert_eq!(tail.peek_tail(3).unwrap().bytes, b"hij");
    }

    #[test]
    fn overlap_and_overflow_leave_the_previous_window_intact() {
        let mut tail = OutputTail::new(4);
        tail.push_at(5, b"abc").unwrap();
        let expected = tail.read_from(0).unwrap();
        assert!(tail.push_at(7, b"xy").is_err());
        assert!(tail.push_at(u64::MAX - 1, b"xy").is_err());
        assert_eq!(tail.read_from(0).unwrap(), expected);
        tail.push_at(u64::MAX - 1, b"z").unwrap();
        assert!(tail.push(b"x").is_err());
        assert_eq!(tail.read_from(u64::MAX - 1).unwrap().bytes, b"z");
    }

    #[test]
    fn tail_overflow_keeps_exact_storage_and_raw_offsets() {
        for maximum in [1, 7, 8192, 1_048_576] {
            let mut tail = OutputTail::new(maximum);
            assert!(tail.bytes.is_empty());
            let mut allocation = None;
            let mut all = Vec::new();
            for length in [0, 1, 2, 3, maximum - 1, maximum, maximum + 1, 8192, 3] {
                let chunk: Vec<_> = (0..length)
                    .map(|i| u8::try_from(i % 256).unwrap())
                    .collect();
                all.extend_from_slice(&chunk);
                tail.push(&chunk).unwrap();
                assert_eq!(tail.bytes.len(), all.len().min(maximum));
                assert!(tail.bytes.capacity() <= maximum);
                if all.len() == 1 {
                    assert_eq!(tail.bytes.capacity(), 1);
                }
                if all.len() >= maximum {
                    assert_eq!(
                        tail.bytes.as_ptr(),
                        *allocation.get_or_insert(tail.bytes.as_ptr())
                    );
                }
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
