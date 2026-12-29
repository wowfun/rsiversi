//! Compact record sizes and optional shared bodies. Sequence and timestamp
//! belong to the destination's envelope.

use super::{
    AgentMessageContent, InputMessageSource, MAXIMUM_SESSION_FACT_BYTES, Result, SessionError,
    SessionFactBody, bounded_compact_json_len, json_escaped_str_len,
};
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

// Flattening adds two scalar fields inside the existing braces.
const fn envelope_len(seq: u64, timestamp_ms: u64) -> usize {
    br#""seq":,"timestamp_ms":,"#.len() + (seq.ilog10() + timestamp_ms.ilog10() + 2) as usize
}

fn claim_body_len(body: &SessionFactBody, maximum: usize) -> Result<usize> {
    use crate::{
        MAXIMUM_AGENT_IDENTIFIER_BYTES, MAXIMUM_AGENT_MESSAGE_CONTENT_BLOCKS,
        MAXIMUM_TURN_TEXT_BYTES,
    };
    const BASE: usize =
        br#"{"type":"input_message_claimed","turn_id":"","step_id":"","source":,"content":[]}"#
            .len();
    const HUMAN: usize = br#"{"type":"human","message_id":""}"#.len();
    const TEXT: usize = br#"{"type":"text","text":}"#.len();

    // Human text fits on admission even with every byte escaped, three
    // full-width ASCII IDs, two quotes and a separator per block.
    const {
        assert!(
            envelope_len(u64::MAX, u64::MAX)
                + BASE
                + HUMAN
                + 3 * MAXIMUM_AGENT_IDENTIFIER_BYTES
                + (TEXT + 3) * MAXIMUM_AGENT_MESSAGE_CONTENT_BLOCKS
                + 6 * MAXIMUM_TURN_TEXT_BYTES
                <= MAXIMUM_SESSION_FACT_BYTES
        );
    }

    let SessionFactBody::InputMessageClaimed {
        turn_id,
        step_id,
        source,
        content,
    } = body
    else {
        return bounded_compact_json_len(body, maximum);
    };
    rsi_counters::observe!(Counting);
    let mut fixed = BASE + turn_id.as_str().len() + step_id.as_str().len();
    let mut middle = content.as_slice();
    while let [AgentMessageContent::Text { text }, rest @ ..] = middle {
        fixed += TEXT + json_escaped_str_len(text) + usize::from(!rest.is_empty());
        middle = rest;
    }
    if !middle.is_empty() {
        while let [rest @ .., AgentMessageContent::Text { text }] = middle {
            fixed += TEXT + json_escaped_str_len(text) + 1;
            middle = rest;
        }
        // Measuring [source,[...]] supplies the array brackets in BASE
        // and three extra bytes for the outer tuple.
        fixed -= b"[]".len() + b"[,]".len();
        return Ok(
            fixed + bounded_compact_json_len(&(source, middle), maximum.saturating_sub(fixed))?
        );
    }
    let source_bytes = match source {
        InputMessageSource::Human {
            message_id,
            attribution: None,
        } => HUMAN + message_id.as_str().len(),
        _ => bounded_compact_json_len(source, maximum.saturating_sub(fixed))?,
    };
    Ok(fixed + source_bytes)
}

impl SessionFactBody {
    /// Checks an expanded claim against the exact space reserved by its index.
    pub fn matches_claim_body_len(&self, expected: usize) -> Result<bool> {
        Ok(claim_body_len(self, expected)? == expected)
    }
}

impl Encoded {
    pub(super) fn claim(body: &SessionFactBody, seq: u64, timestamp_ms: u64) -> Result<Self> {
        let extra = envelope_len(seq, timestamp_ms);
        if let Ok(len) = claim_body_len(body, MAXIMUM_SESSION_FACT_BYTES - extra) {
            return Ok(Self {
                len: len + extra,
                body: None,
            });
        }
        // The public admission error identifies the first overflowing write,
        // which may occur in a field after the measured source.
        Self::new(
            body,
            seq,
            timestamp_ms,
            "session Fact",
            MAXIMUM_SESSION_FACT_BYTES,
            None,
        )
    }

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
        rsi_counters::observe!(Budgets);
        let extra = envelope_len(seq, timestamp_ms);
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
    fn arithmetic_claimed_body_json_len_matches_serde_json() {
        use crate::{MessageAttribution, MessageId, StepId, TurnId};
        for attribution in [
            None,
            Some(MessageAttribution {
                id: "source-ownership".into(),
                source: serde_json::json!({"kind":"plugin:test","nested":["保留",true]}),
            }),
        ] {
            let attributed = attribution.is_some();
            let body = SessionFactBody::InputMessageClaimed {
                turn_id: TurnId::new("turn_01:xy-3.a").unwrap(),
                step_id: StepId::new("s".repeat(crate::MAXIMUM_AGENT_IDENTIFIER_BYTES)).unwrap(),
                source: InputMessageSource::Human {
                    message_id: MessageId::new("msg_01").unwrap(),
                    attribution,
                },
                content: vec![
                    AgentMessageContent::Text {
                        text: "Hello \"world\"\nline 2\t界\u{0007}".into(),
                    },
                    AgentMessageContent::Text {
                        text: "second segment".into(),
                    },
                ],
            };
            let expected = serde_json::to_string(&body).unwrap().len();
            assert!(body.matches_claim_body_len(expected).unwrap());
            assert!(!body.matches_claim_body_len(expected + 1).unwrap());
            if attributed {
                assert!(body.matches_claim_body_len(expected - 1).is_err());
            } else {
                assert!(!body.matches_claim_body_len(expected - 1).unwrap());
            }
        }
    }

    #[test]
    fn mixed_claim_lengths_match_serde_for_every_file_position() {
        use crate::{MessageId, StepId, TurnId};
        use rsi_media_protocol::{FileRef, MediaId};
        let file = AgentMessageContent::File {
            file: FileRef::new(MediaId::of_bytes(b"x"), "明細.txt", 1).unwrap(),
        };
        // Each set bit replaces a text block with a file.
        for files in 1..16 {
            let body = SessionFactBody::InputMessageClaimed {
                turn_id: TurnId::new("turn").unwrap(),
                step_id: StepId::new("step").unwrap(),
                source: InputMessageSource::Application {
                    message_id: MessageId::new("application").unwrap(),
                    attribution: None,
                },
                content: (0..4)
                    .map(|i| {
                        if files & (1 << i) == 0 {
                            AgentMessageContent::Text {
                                text: "界\n\u{7}\\\"".into(),
                            }
                        } else {
                            file.clone()
                        }
                    })
                    .collect(),
            };
            let expected = serde_json::to_vec(&body).unwrap().len();
            assert!(body.matches_claim_body_len(expected).unwrap());
            assert!(!body.matches_claim_body_len(expected + 1).unwrap());
            assert!(body.matches_claim_body_len(expected - 1).is_err());
        }
    }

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
