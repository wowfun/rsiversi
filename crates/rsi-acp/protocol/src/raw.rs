use crate::{Error, MAX_FRAME_BYTES};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{borrow::Cow, fmt};

/// Exact correlation identity. Fractional and null request IDs are rejected.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(untagged)]
pub enum RequestId {
    /// Integral ID within the signed 64-bit range.
    Integer(i64),
    /// Peer-defined nonempty ID with at most 128 UTF-8 bytes.
    String(String),
}

/// Validated envelope, retaining params until method-specific admission.
pub enum Message {
    /// Peer call requiring one response with the same ID.
    Request {
        /// Exact peer correlation identity.
        id: RequestId,
        /// Bounded stable method name.
        method: String,
        /// Object requiring method-specific validation.
        params: Value,
    },
    /// Peer call without a response.
    Notification {
        /// Bounded stable method name.
        method: String,
        /// Object requiring method-specific validation.
        params: Value,
    },
    /// Correlated result or JSON-RPC error object.
    Response {
        /// Exact original request identity.
        id: RequestId,
        /// Successful value or complete error object.
        result: Result<Value, Value>,
    },
}

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct(match self {
            Self::Request { .. } => "Request",
            Self::Notification { .. } => "Notification",
            Self::Response { .. } => "Response",
        })
        .finish_non_exhaustive()
    }
}

/// Decodes one finite JSON-RPC envelope with strict duplicate-key validation.
///
/// # Errors
/// Rejects bounds, duplicate keys, malformed JSON and ambiguous envelopes.
pub fn decode(bytes: &[u8]) -> Result<Message, Error> {
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(Error::Limit);
    }
    let Value::Object(mut object) =
        rsi_meta_contract::decode_unique_json(bytes, 32, 65_536, |_| Ok(()))
            .map_err(|_| Error::Frame)?
    else {
        return Err(Error::Frame);
    };
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(Error::Frame);
    }
    let id = match object.remove("id") {
        None => None,
        Some(Value::Number(id)) => Some(RequestId::Integer(id.as_i64().ok_or(Error::Frame)?)),
        Some(id) => Some(RequestId::String(envelope_name(id)?)),
    };
    if let Some(method) = object.remove("method") {
        let method = envelope_name(method)?;
        if object.contains_key("result") || object.contains_key("error") {
            return Err(Error::Frame);
        }
        let params = object
            .remove("params")
            .unwrap_or_else(|| serde_json::json!({}));
        if !params.is_object() {
            return Err(Error::Frame);
        }
        return Ok(match id {
            Some(id) => Message::Request { id, method, params },
            None => Message::Notification { method, params },
        });
    }
    let id = id.ok_or(Error::Frame)?;
    if object.contains_key("params") {
        return Err(Error::Frame);
    }
    let result = match (object.remove("result"), object.remove("error")) {
        (Some(result), None) => Ok(result),
        (None, Some(error))
            if error.get("code").and_then(Value::as_i64).is_some()
                && error.get("message").and_then(Value::as_str).is_some() =>
        {
            Err(error)
        }
        _ => return Err(Error::Frame),
    };
    Ok(Message::Response { id, result })
}

fn envelope_name(value: Value) -> Result<String, Error> {
    match value {
        Value::String(name) if !name.is_empty() && name.len() <= 128 => Ok(name),
        _ => Err(Error::Frame),
    }
}

/// Incremental NDJSON framing. Input chunks are bounded independently of records.
#[derive(Debug, Default)]
pub struct FrameDecoder {
    pending: Vec<u8>,
}
impl FrameDecoder {
    /// Accepts at most 64 KiB and emits complete records excluding LF.
    ///
    /// # Errors
    /// Rejects oversize records/chunks and empty lines; discard the decoder on error.
    pub fn push<'a>(&mut self, input: &'a [u8]) -> Result<Vec<Cow<'a, [u8]>>, Error> {
        if input.len() > crate::MAX_CHUNK_BYTES {
            return Err(Error::Limit);
        }
        let mut records = Vec::new();
        for segment in input.split_inclusive(|byte| *byte == b'\n') {
            let complete = segment.last() == Some(&b'\n');
            let payload = if complete {
                &segment[..segment.len() - 1]
            } else {
                segment
            };
            if self.pending.len() + payload.len() > MAX_FRAME_BYTES {
                return Err(Error::Limit);
            }
            if !complete {
                self.pending.extend_from_slice(payload);
            } else if self.pending.is_empty() {
                if payload.is_empty() {
                    return Err(Error::Frame);
                }
                records.push(Cow::Borrowed(payload));
            } else {
                self.pending.extend_from_slice(payload);
                records.push(Cow::Owned(std::mem::take(&mut self.pending)));
            }
        }
        Ok(records)
    }
    /// Confirms EOF occurred between records, never silently accepting a suffix.
    ///
    /// # Errors
    /// Returns an error when a final record lacked its LF delimiter.
    pub fn finish(&self) -> Result<(), Error> {
        if self.pending.is_empty() {
            Ok(())
        } else {
            Err(Error::Frame)
        }
    }
}
