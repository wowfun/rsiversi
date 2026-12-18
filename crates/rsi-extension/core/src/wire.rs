use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Largest encoded frame, excluding its newline delimiter.
pub const MAXIMUM_FRAME_BYTES: usize = 1024 * 1024;
/// Maximum business requests in each direction, including cancelled requests.
/// Body-transfer fragment pulls, ping, and close each have independent reserved capacity.
pub const MAXIMUM_PENDING_REQUESTS: usize = 64;
/// Dedicated per-direction slot pool reserved for already-admitted body fragment pulls.
pub const MAXIMUM_BODY_TRANSFER_REQUESTS: usize = 16;
pub(crate) const MAXIMUM_ID: u64 = (1_u64 << 53) - 1;

/// Returns whether `method` belongs to the dedicated body-transfer fragment-pull slot pool.
pub fn is_body_transfer_method(method: &str) -> bool {
    matches!(
        method,
        "body.read"
            | "plugin.body.read"
            | "agent.request-body.read"
            | "agent.operation-body.read"
            | "agent.fork.read"
            | "agent.step-decision.read"
            | "agent.history.read"
            | "application.language.read"
            | "application.submit.read"
    )
}

/// One exact process-generation frame decoded from the peer.
pub type Frame = Envelope<String, Message>;

/// A single wire shape for borrowed writes and owned reads.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope<G, M> {
    /// Opaque identity selected by the process owner.
    pub generation: G,
    /// Correlation and operation data.
    pub message: M,
}
/// Direction-local IDs correlate requests and replies independently.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Message {
    /// Invoke a bounded method under the recipient's own authority rules.
    Request {
        /// Monotonic direction-local identity.
        id: u64,
        /// Protocol method, not a capability by itself.
        method: String,
        /// Validated by the owning family adapter.
        payload: Value,
    },
    /// Settle a request exactly once, including cancellation.
    Reply {
        /// The peer's request identity.
        id: u64,
        /// Discriminated response, including a successful JSON null.
        result: Response,
    },
    /// Request cancellation; the recipient must still return a reply.
    Cancel {
        /// The sender's request identity.
        id: u64,
    },
}
/// A reply cannot ambiguously contain both success and failure.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "status",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Response {
    /// Successful family-owned payload.
    Ok(Value),
    /// Bounded peer diagnostic.
    Error(String),
}
pub(crate) fn validate_generation(generation: &str) -> Result<()> {
    if generation.is_empty()
        || generation.len() > 128
        || !generation
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        return Err(Error::Protocol);
    }
    Ok(())
}

pub(crate) fn validate_method(method: &str) -> Result<()> {
    if method.is_empty()
        || method.len() > 128
        || !method
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b))
    {
        return Err(Error::Protocol);
    }
    Ok(())
}

impl Frame {
    /// Checks shape and logical bounds after bounded decoding.
    pub fn validate(&self) -> Result<()> {
        validate_generation(&self.generation)?;
        let id = match &self.message {
            Message::Request { id, method, .. } => {
                validate_method(method)?;
                *id
            }
            Message::Reply { id, result } => {
                if matches!(result, Response::Error(s) if s.is_empty() || s.len() > 4096) {
                    return Err(Error::Protocol);
                }
                *id
            }
            Message::Cancel { id } => *id,
        };
        if id == 0 || id > MAXIMUM_ID {
            return Err(Error::Protocol);
        }
        Ok(())
    }
}

impl Message {
    pub(crate) fn encode(&self, generation: &str) -> Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec(&Envelope {
            generation,
            message: self,
        })
        .map_err(|_| Error::Protocol)?;
        if bytes.len() > MAXIMUM_FRAME_BYTES {
            return Err(Error::Capacity);
        }
        bytes.push(b'\n');
        Ok(bytes)
    }
}

pub(crate) struct Decoder(Vec<u8>);
impl Decoder {
    pub fn new() -> Self {
        Self(Vec::new())
    }
    pub fn push(&mut self, mut bytes: &[u8]) -> Result<Vec<Frame>> {
        let mut frames = Vec::new();
        while !bytes.is_empty() {
            let end = memchr::memchr(b'\n', bytes).unwrap_or(bytes.len());
            if end > MAXIMUM_FRAME_BYTES - self.0.len() {
                return Err(Error::Capacity);
            }
            let part = &bytes[..end];
            if end == bytes.len() {
                self.0.extend_from_slice(part);
                break;
            }
            let line = if self.0.is_empty() {
                part
            } else {
                self.0.extend_from_slice(part);
                &self.0
            };
            let frame: Frame = serde_json::from_slice(line).map_err(|_| Error::Protocol)?;
            frame.validate()?;
            frames.push(frame);
            self.0.clear();
            bytes = &bytes[end + 1..];
        }
        Ok(frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_utf8_and_batched_frames_are_lossless() {
        let frame = Frame {
            generation: "g1".into(),
            message: Message::Request {
                id: 1,
                method: "test".into(),
                payload: serde_json::json!({"text":"审阅"}),
            },
        };
        let bytes = frame.message.encode(&frame.generation).unwrap();
        let mut decoder = Decoder::new();
        let mut count = 0;
        for byte in bytes.repeat(2) {
            count += decoder.push(&[byte]).unwrap().len();
        }
        assert_eq!(count, 2);
    }
    #[test]
    fn complete_lines_need_no_reassembly_and_split_lines_keep_the_exact_limit() {
        let line = b"{\"generation\":\"g\",\"message\":{\"kind\":\"cancel\",\"id\":1}}\n";
        let mut decoder = Decoder::new();
        assert_eq!(decoder.push(&line.repeat(2)).unwrap().len(), 2);
        assert_eq!(decoder.0.capacity(), 0);

        let padding = vec![b' '; MAXIMUM_FRAME_BYTES - line.len() + 1];
        assert!(decoder.push(&padding).unwrap().is_empty());
        assert_eq!(decoder.push(&line.repeat(2)).unwrap().len(), 2);
        assert!(decoder.push(&padding).unwrap().is_empty());
        assert!(decoder.push(b" ").unwrap().is_empty());
        assert!(matches!(decoder.push(line), Err(Error::Capacity)));
        assert_eq!(decoder.0.len(), padding.len() + 1);
        assert!(matches!(Decoder::new().push(b"\n"), Err(Error::Protocol)));
    }
    #[test]
    fn rejects_oversize_before_parsing_and_ambiguous_replies() {
        let mut decoder = Decoder::new();
        assert!(
            decoder
                .push(&vec![b' '; MAXIMUM_FRAME_BYTES])
                .unwrap()
                .is_empty()
        );
        assert!(matches!(decoder.push(b"x"), Err(Error::Capacity)));
        let reply = Frame {
            generation: "g".into(),
            message: Message::Reply {
                id: 1,
                result: Response::Error(String::new()),
            },
        };
        assert_eq!(reply.validate(), Err(Error::Protocol));
        assert!(
            Decoder::new()
                .push(
                    br#"{"generation":"g","extra":1,"message":{"kind":"cancel","id":1}}
"#
                )
                .is_err()
        );
    }
}
