//! A record owns one immutable compact body. Sequence and timestamp belong
//! to the destination's envelope and are excluded from the shared bytes.

use super::{Result, SessionError};
use bytes::Bytes;
use serde::Serialize;
use std::{fmt, io};

#[derive(Clone, Copy)]
pub(super) struct BodyBudget {
    pub(super) maximum: usize,
    pub(super) reserve: usize,
}

struct BoundedVecWriter {
    bytes: Vec<u8>,
    maximum: usize,
    overflow: Option<usize>,
}

impl io::Write for BoundedVecWriter {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        let end = self.bytes.len() + input.len();
        if end > self.maximum {
            self.overflow = Some(end);
            return Err(io::Error::other("record exceeds compact JSON limit"));
        }
        if end > self.bytes.capacity() {
            // Leave room for closing fields after a long contiguous string.
            let capacity = (2 * self.bytes.capacity())
                .max(end.saturating_add(256))
                .min(self.maximum);
            self.bytes.reserve_exact(capacity - self.bytes.len());
        }
        self.bytes.extend_from_slice(input);
        Ok(input.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct Encoded {
    pub(super) len: usize,
    pub(super) body: Option<Bytes>,
}

impl Encoded {
    pub(super) fn check_length(kind: &'static str, len: usize, maximum: usize) -> Result<()> {
        if rsi_counters::observe!(Budgets, len == 0 || len > maximum) {
            return Err(SessionError::TooLarge {
                kind,
                maximum,
                actual: len,
            });
        }
        Ok(())
    }

    pub(super) fn new(
        body: &impl Serialize,
        seq: u64,
        timestamp_ms: u64,
        kind: &'static str,
        maximum: usize,
        body_limit: Option<BodyBudget>,
    ) -> Result<Self> {
        // Flattening adds two scalar fields inside the existing braces.
        rsi_counters::observe!(Budgets);
        let extra = br#""seq":,"timestamp_ms":,"#.len()
            + (seq.ilog10() + timestamp_ms.ilog10() + 2) as usize;
        let body_maximum =
            body_limit.map_or(maximum - extra, |limit| limit.maximum.min(maximum - extra));
        let mut writer = BoundedVecWriter {
            maximum: body_maximum,
            bytes: Vec::with_capacity(
                body_limit.map_or(0, |limit| limit.reserve.min(body_maximum)),
            ),
            overflow: None,
        };
        rsi_counters::observe!(Serialization);
        if let Err(error) = serde_json::to_writer(&mut writer, body) {
            if let Some(actual) = writer.overflow
                && body_limit.is_none()
            {
                return Err(SessionError::TooLarge {
                    kind,
                    maximum,
                    actual: actual + extra,
                });
            }
            return Err(SessionError::Encoding(error.to_string()));
        }
        Ok(Self {
            len: writer.bytes.len() + extra,
            body: Some(writer.bytes.into_boxed_slice().into()),
        })
    }
}

// Cache presence differs between an append and a verified indexed read.
impl PartialEq for Encoded {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len
    }
}
impl Eq for Encoded {}
impl fmt::Debug for Encoded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.len.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    #[test]
    fn initial_reservation_cannot_change_body_admission() {
        for reserve in [0, 1, usize::MAX] {
            let limit = Some(BodyBudget {
                maximum: 8,
                reserve,
            });
            let encoded = Encoded::new(&"abcdef", 1, 1, "test", 128, limit).unwrap();
            assert_eq!(encoded.body.as_deref().unwrap(), br#""abcdef""#);
            assert!(matches!(
                Encoded::new(&"abcdefg", 1, 1, "test", 128, limit),
                Err(SessionError::Encoding(_))
            ));
        }
    }

    #[test]
    fn over_limit_write_keeps_the_prefix_and_never_grows_past_the_limit() {
        let mut writer = BoundedVecWriter {
            bytes: Vec::new(),
            maximum: 257,
            overflow: None,
        };
        writer.write_all(&[b'a'; 256]).unwrap();
        writer.write_all(b"!").unwrap();
        assert_eq!(writer.bytes.capacity(), 257);
        assert!(writer.write_all(&[b'x'; 500]).is_err());
        assert_eq!(writer.overflow, Some(757));
        assert_eq!(writer.bytes.len(), 257);
        assert_eq!(writer.bytes.capacity(), 257);
    }
}
