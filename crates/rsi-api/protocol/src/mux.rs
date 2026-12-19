//! Closed metadata, WebSocket Text envelope, and binary chunk codec for `/api/v2/mux` (`rsi-mux-v2`).

use crate::{ApiError, DeviceId, HostEpoch, Result};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

/// Fixed binary frame header length for legacy/binary client frames: `[1B kind][4B mux_id][4B json_len][4B bin_len]`.
pub const MUX_HEADER_BYTES: usize = 13;
/// Fixed binary chunk header length for `rsi-mux-v2` outbound binary attachments: `[1B 0x8a][4B mux_id BE]`.
pub const MUX_BINARY_CHUNK_HEADER_BYTES: usize = 5;
/// Maximum subprotocol preface bytes.
pub const MUX_PREFACE_BYTES: usize = 256;
/// Initial per-stream pull credit window granted when opening a subscription.
pub const MUX_STREAM_INITIAL_CREDITS: u32 = 64;
/// Maximum accumulated per-stream pull credit window.
pub const MUX_MAX_STREAM_CREDITS: u32 = 128;
/// Maximum outbound single Text/Binary chunk payload size (`64 KiB`) so high-priority Control frames interleave.
pub const MUX_CHUNK_BYTES: usize = 64 * 1024;
/// Maximum coalesced ready outbound Data/Subscription batch size before flush.
pub const MUX_COALESCE_BYTES: usize = 64 * 1024;
/// Maximum single inbound client WebSocket message/frame size (`128 KiB`, within 256 KiB socket scratch).
pub const MUX_MAX_CLIENT_FRAME_BYTES: usize = 128 * 1024;

/// Non-secret fences carried in the `rsi-mux-v2` WebSocket subprotocol.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MuxPreface {
    /// Expected authenticated cookie device identity.
    pub device: DeviceId,
    /// Negotiated running Host generation.
    pub epoch: HostEpoch,
}

impl MuxPreface {
    /// Encodes the canonical `rsi-mux-v2.<device>.<epoch>` subprotocol token.
    #[must_use]
    pub fn encode(&self) -> String {
        format!(
            "rsi-mux-v2.{}.{}",
            self.device.as_str(),
            self.epoch.as_str()
        )
    }

    /// Parses the closed subprotocol token; malformed or legacy `rsi-mux-v1` inputs uniformly fail as unauthorized.
    pub fn parse(value: &str) -> Result<Self> {
        rsi_counters::observe!(Verification);
        rsi_counters::observe!(Budgets);
        if value.len() > MUX_PREFACE_BYTES {
            return Err(ApiError::Unauthorized);
        }
        let mut parts = value.split('.');
        if parts.next() != Some("rsi-mux-v2") {
            return Err(ApiError::Unauthorized);
        }
        let device = DeviceId::parse(parts.next().ok_or(ApiError::Unauthorized)?)
            .map_err(|_| ApiError::Unauthorized)?;
        let epoch = HostEpoch::parse(parts.next().ok_or(ApiError::Unauthorized)?)
            .map_err(|_| ApiError::Unauthorized)?;
        if parts.next().is_some() {
            return Err(ApiError::Unauthorized);
        }
        Ok(Self { device, epoch })
    }
}

/// Discriminator byte for `/api/v2/mux` Text and Binary frames.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum MuxFrameKind {
    /// Single-frame call or stream open.
    OpenCall = 0x01,
    /// Multi-frame call open.
    BeginCall = 0x02,
    /// Additional request body slice for an open [`Self::BeginCall`].
    CallData = 0x03,
    /// Finalizes request body reception and dispatches `ApiInvocation::invoke`.
    CallFinish = 0x04,
    /// Cancels an incomplete pre-dispatch call, or detaches the waiter after dispatch.
    AbortPending = 0x05,
    /// Grants additional pull credits to an active subscription (`json` = [`MuxCreditHeader`]).
    GrantCredit = 0x06,
    /// Cancels an active subscription stream and releases its server slot.
    CloseStream = 0x07,

    /// Successful finite reply (`json` = raw domain JSON, optional trailing `BinaryChunk` frames).
    ReplyOk = 0x81,
    /// Typed domain failure reply (`json` = raw domain error JSON).
    ReplyDomainError = 0x82,
    /// Redacted common API failure reply (`json` = `{"code":"..."}`).
    ReplyApiError = 0x83,
    /// Subscription admitted and ready before producing items.
    StreamReady = 0x84,
    /// Subscription item (`json` = raw domain JSON, optional trailing `BinaryChunk` frames).
    StreamItem = 0x85,
    /// Subscription typed domain failure (`json` = raw domain error JSON).
    StreamDomainError = 0x86,
    /// Subscription redacted API failure (`json` = `{"code":"..."}`).
    StreamApiError = 0x87,
    /// Explicit subscription termination frame.
    StreamEnd = 0x88,
    /// Confirms [`Self::AbortPending`] cancelled a call before `invoke` started.
    PendingAborted = 0x89,
    /// Bounded `<= 64 KiB` raw binary attachment slice (`[0x8a][4B mux_id BE][bytes]`).
    BinaryChunk = 0x8a,

    /// First `<= 64 KiB` UTF-8 chunk of a large server Text envelope.
    TextBegin = 0x90,
    /// Intermediate `<= 64 KiB` UTF-8 chunk of a large server Text envelope.
    TextMore = 0x91,
    /// Final `<= 64 KiB` UTF-8 chunk of a large server Text envelope.
    TextEnd = 0x92,
}

impl MuxFrameKind {
    /// Parses the 1-byte wire discriminator.
    pub fn from_byte(byte: u8) -> Result<Self> {
        Ok(match byte {
            0x01 => Self::OpenCall,
            0x02 => Self::BeginCall,
            0x03 => Self::CallData,
            0x04 => Self::CallFinish,
            0x05 => Self::AbortPending,
            0x06 => Self::GrantCredit,
            0x07 => Self::CloseStream,
            0x81 => Self::ReplyOk,
            0x82 => Self::ReplyDomainError,
            0x83 => Self::ReplyApiError,
            0x84 => Self::StreamReady,
            0x85 => Self::StreamItem,
            0x86 => Self::StreamDomainError,
            0x87 => Self::StreamApiError,
            0x88 => Self::StreamEnd,
            0x89 => Self::PendingAborted,
            0x8a => Self::BinaryChunk,
            0x90 => Self::TextBegin,
            0x91 => Self::TextMore,
            0x92 => Self::TextEnd,
            _ => return Err(ApiError::Invalid("unknown mux frame kind".into())),
        })
    }

    /// Parses a 2-character lowercase hexadecimal discriminator from a Text frame header.
    pub fn from_hex(hex: &str) -> Result<Self> {
        if hex.len() != 2 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ApiError::Invalid("invalid mux text frame kind".into()));
        }
        let byte = u8::from_str_radix(hex, 16)
            .map_err(|_| ApiError::Invalid("invalid mux text frame kind".into()))?;
        Self::from_byte(byte)
    }
}

/// JSON metadata carried by binary [`MuxFrameKind::OpenCall`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MuxCallHeader {
    /// Canonical `/api/v2/...` operation path decoded via [`crate::OperationCall::from_path`].
    pub path: String,
}

/// JSON metadata carried by binary [`MuxFrameKind::BeginCall`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MuxBeginHeader {
    /// Canonical `/api/v2/...` operation path decoded via [`crate::OperationCall::from_path`].
    pub path: String,
    /// Optional exact request byte count declared upfront.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_length: Option<u32>,
}

/// JSON metadata carried by [`MuxFrameKind::GrantCredit`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MuxCreditHeader {
    /// Positive number of items the client is ready to receive.
    pub credits: u32,
}

/// Borrowed view over one validated `/api/v2/mux` 13-byte binary frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MuxRawFrame<'a> {
    /// Frame kind.
    pub kind: MuxFrameKind,
    /// Non-zero caller-selected logical call or stream identifier.
    pub mux_id: u32,
    /// Raw UTF-8 JSON slice, untouched by intermediate JSON re-encoders.
    pub json: &'a str,
    /// Raw binary slice.
    pub binary: &'a [u8],
}

/// Borrowed view over one validated `rsi-mux-v2` client-to-server WebSocket Text frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MuxClientTextFrame<'a> {
    /// `"01:<mux_id>:<path>\n<json_body>"`
    OpenCall {
        /// Non-zero caller-selected logical call or stream identifier.
        mux_id: u32,
        /// Canonical `/api/v2/...` operation path.
        path: &'a str,
        /// Raw UTF-8 JSON request body.
        body: &'a str,
    },
    /// `"02:<mux_id>:<optional_content_length>:<path>\n<initial_body>"`
    BeginCall {
        /// Non-zero caller-selected logical call identifier.
        mux_id: u32,
        /// Optional declared byte count.
        content_length: Option<u32>,
        /// Canonical `/api/v2/...` operation path.
        path: &'a str,
        /// Initial UTF-8 request slice.
        body: &'a str,
    },
    /// `"04:<mux_id>\n"`
    CallFinish {
        /// Logical call identifier.
        mux_id: u32,
    },
    /// `"05:<mux_id>\n"`
    AbortPending {
        /// Logical call identifier.
        mux_id: u32,
    },
    /// `"06:<mux_id>\n{\"credits\":<n>}"`
    GrantCredit {
        /// Logical stream identifier.
        mux_id: u32,
        /// JSON credit header.
        json: &'a str,
    },
    /// `"07:<mux_id>\n"`
    CloseStream {
        /// Logical stream identifier.
        mux_id: u32,
    },
}

/// Borrowed view over one validated `rsi-mux-v2` server-to-client WebSocket Text frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MuxServerTextFrame<'a> {
    /// Complete unchunked Text envelope (`"<kind>:<mux_id>[:<binary_len>]\n<json>"`).
    Complete {
        /// Server frame kind (`ReplyOk`, `StreamItem`, `StreamReady`, `StreamEnd`, errors, etc.).
        kind: MuxFrameKind,
        /// Logical call or stream identifier.
        mux_id: u32,
        /// Expected trailing raw binary attachment bytes sent via `BinaryChunk` frames.
        binary_len: u32,
        /// Raw UTF-8 JSON payload.
        json: &'a str,
    },
    /// First `<= 64 KiB` chunk of a multi-chunk Text envelope (`"90:<orig_kind>:<mux_id>:<binary_len>\n<chunk>"`).
    TextBegin {
        /// Underlying server frame kind.
        orig_kind: MuxFrameKind,
        /// Logical call or stream identifier.
        mux_id: u32,
        /// Expected trailing raw binary attachment bytes sent after `TextEnd`.
        binary_len: u32,
        /// First UTF-8 slice.
        chunk: &'a str,
    },
    /// Middle `<= 64 KiB` chunk (`"91:<mux_id>\n<chunk>"`).
    TextMore {
        /// Logical call or stream identifier.
        mux_id: u32,
        /// Middle UTF-8 slice.
        chunk: &'a str,
    },
    /// Final `<= 64 KiB` chunk (`"92:<mux_id>\n<chunk>"`).
    TextEnd {
        /// Logical call or stream identifier.
        mux_id: u32,
        /// Final UTF-8 slice.
        chunk: &'a str,
    },
}

fn parse_mux_id(raw: &str) -> Result<u32> {
    rsi_counters::observe!(Verification);
    let mux_id = raw
        .parse::<u32>()
        .map_err(|_| ApiError::Invalid("invalid mux_id in text frame".into()))?;
    if mux_id == 0 {
        return Err(ApiError::Invalid("mux_id must be non-zero".into()));
    }
    Ok(mux_id)
}

/// Parses one `rsi-mux-v2` client-to-server WebSocket Text frame without copying payloads.
pub fn decode_mux_client_text_frame(text: &str) -> Result<MuxClientTextFrame<'_>> {
    rsi_counters::observe!(Verification);
    let (head, body) = text
        .split_once('\n')
        .ok_or_else(|| ApiError::Invalid("missing newline in mux text frame".into()))?;
    let (kind_hex, rest) = head
        .split_once(':')
        .ok_or_else(|| ApiError::Invalid("missing kind separator in mux text frame".into()))?;
    let kind = MuxFrameKind::from_hex(kind_hex)?;
    match kind {
        MuxFrameKind::OpenCall => {
            let (id_str, path) = rest.split_once(':').ok_or_else(|| {
                ApiError::Invalid("missing OpenCall path in mux text frame".into())
            })?;
            let mux_id = parse_mux_id(id_str)?;
            if path.is_empty() {
                return Err(ApiError::Invalid("empty OpenCall path".into()));
            }
            Ok(MuxClientTextFrame::OpenCall { mux_id, path, body })
        }
        MuxFrameKind::BeginCall => {
            let (id_str, tail) = rest
                .split_once(':')
                .ok_or_else(|| ApiError::Invalid("missing BeginCall header fields".into()))?;
            let (len_str, path) = tail
                .split_once(':')
                .ok_or_else(|| ApiError::Invalid("missing BeginCall path".into()))?;
            let mux_id = parse_mux_id(id_str)?;
            let content_length =
                if len_str.is_empty() {
                    None
                } else {
                    Some(len_str.parse::<u32>().map_err(|_| {
                        ApiError::Invalid("invalid BeginCall content_length".into())
                    })?)
                };
            if path.is_empty() {
                return Err(ApiError::Invalid("empty BeginCall path".into()));
            }
            Ok(MuxClientTextFrame::BeginCall {
                mux_id,
                content_length,
                path,
                body,
            })
        }
        MuxFrameKind::CallFinish => {
            if !body.is_empty() {
                return Err(ApiError::Invalid("CallFinish carries no payload".into()));
            }
            Ok(MuxClientTextFrame::CallFinish {
                mux_id: parse_mux_id(rest)?,
            })
        }
        MuxFrameKind::AbortPending => {
            if !body.is_empty() {
                return Err(ApiError::Invalid("AbortPending carries no payload".into()));
            }
            Ok(MuxClientTextFrame::AbortPending {
                mux_id: parse_mux_id(rest)?,
            })
        }
        MuxFrameKind::GrantCredit => Ok(MuxClientTextFrame::GrantCredit {
            mux_id: parse_mux_id(rest)?,
            json: body,
        }),
        MuxFrameKind::CloseStream => {
            if !body.is_empty() {
                return Err(ApiError::Invalid("CloseStream carries no payload".into()));
            }
            Ok(MuxClientTextFrame::CloseStream {
                mux_id: parse_mux_id(rest)?,
            })
        }
        _ => Err(ApiError::Invalid(
            "invalid client mux text frame kind".into(),
        )),
    }
}

/// One transport-ready WebSocket message from a server envelope.
#[derive(Debug, Eq, PartialEq)]
pub enum MuxServerFrame {
    /// Complete JSON envelope or one UTF-8 portion of a large envelope.
    Text(String),
    /// Binary attachment chunk including its mux header.
    Binary(Vec<u8>),
}

/// Encodes one envelope lazily, preserving the original JSON and attachment bytes.
pub fn encode_mux_server_frames<'a>(
    kind: MuxFrameKind,
    mux_id: u32,
    json: &'a str,
    binary: &'a [u8],
) -> Result<impl Iterator<Item = MuxServerFrame> + 'a> {
    if mux_id == 0 {
        return Err(ApiError::Invalid("mux_id must be non-zero".into()));
    }
    let binary_len = u32::try_from(binary.len())
        .map_err(|_| ApiError::Invalid("mux binary exceeds u32".into()))?;
    let kind = kind as u8;
    let mut remaining = Some(json);
    let text = std::iter::from_fn(move || {
        let rest = remaining?;
        let (chunk, tail) = rest.split_at(rest.floor_char_boundary(MUX_CHUNK_BYTES));
        remaining = (!tail.is_empty()).then_some(tail);
        // Longest header: 90:ff:4294967295:4294967295 plus the newline.
        let mut out = String::with_capacity(chunk.len() + 28);
        let _ = match (rest.len() == json.len(), tail.is_empty()) {
            (true, true) if binary_len == 0 => writeln!(out, "{kind:02x}:{mux_id}"),
            (true, true) => writeln!(out, "{kind:02x}:{mux_id}:{binary_len}"),
            (true, false) => writeln!(out, "90:{kind:02x}:{mux_id}:{binary_len}"),
            (false, false) => writeln!(out, "91:{mux_id}"),
            (false, true) => writeln!(out, "92:{mux_id}"),
        };
        out.push_str(chunk);
        Some(MuxServerFrame::Text(out))
    });
    let attachment = binary.chunks(MUX_CHUNK_BYTES).map(move |chunk| {
        let mut out = Vec::with_capacity(MUX_BINARY_CHUNK_HEADER_BYTES + chunk.len());
        out.push(MuxFrameKind::BinaryChunk as u8);
        out.extend_from_slice(&mux_id.to_be_bytes());
        out.extend_from_slice(chunk);
        MuxServerFrame::Binary(out)
    });
    Ok(text.chain(attachment))
}

/// Parses one `rsi-mux-v2` server-to-client WebSocket Text frame without copying payloads.
pub fn decode_mux_server_text_frame(text: &str) -> Result<MuxServerTextFrame<'_>> {
    rsi_counters::observe!(Verification);
    let (head, body) = text
        .split_once('\n')
        .ok_or_else(|| ApiError::Invalid("missing newline in server mux text frame".into()))?;
    let (kind_hex, rest) = head.split_once(':').ok_or_else(|| {
        ApiError::Invalid("missing kind separator in server mux text frame".into())
    })?;
    let kind = MuxFrameKind::from_hex(kind_hex)?;
    match kind {
        MuxFrameKind::TextBegin => {
            let mut parts = rest.split(':');
            let orig_hex = parts
                .next()
                .ok_or_else(|| ApiError::Invalid("missing TextBegin orig kind".into()))?;
            let id_str = parts
                .next()
                .ok_or_else(|| ApiError::Invalid("missing TextBegin mux_id".into()))?;
            let bin_str = parts
                .next()
                .ok_or_else(|| ApiError::Invalid("missing TextBegin binary_len".into()))?;
            if parts.next().is_some() {
                return Err(ApiError::Invalid(
                    "unexpected trailing TextBegin field".into(),
                ));
            }
            let orig_kind = MuxFrameKind::from_hex(orig_hex)?;
            let mux_id = parse_mux_id(id_str)?;
            let binary_len = bin_str
                .parse::<u32>()
                .map_err(|_| ApiError::Invalid("invalid TextBegin binary_len".into()))?;
            Ok(MuxServerTextFrame::TextBegin {
                orig_kind,
                mux_id,
                binary_len,
                chunk: body,
            })
        }
        MuxFrameKind::TextMore => Ok(MuxServerTextFrame::TextMore {
            mux_id: parse_mux_id(rest)?,
            chunk: body,
        }),
        MuxFrameKind::TextEnd => Ok(MuxServerTextFrame::TextEnd {
            mux_id: parse_mux_id(rest)?,
            chunk: body,
        }),
        MuxFrameKind::ReplyOk
        | MuxFrameKind::ReplyDomainError
        | MuxFrameKind::ReplyApiError
        | MuxFrameKind::StreamReady
        | MuxFrameKind::StreamItem
        | MuxFrameKind::StreamDomainError
        | MuxFrameKind::StreamApiError
        | MuxFrameKind::StreamEnd
        | MuxFrameKind::PendingAborted => {
            let (mux_id, binary_len) = match rest.split_once(':') {
                Some((id_str, bin_str)) => (
                    parse_mux_id(id_str)?,
                    bin_str
                        .parse::<u32>()
                        .map_err(|_| ApiError::Invalid("invalid mux binary_len".into()))?,
                ),
                None => (parse_mux_id(rest)?, 0),
            };
            Ok(MuxServerTextFrame::Complete {
                kind,
                mux_id,
                binary_len,
                json: body,
            })
        }
        _ => Err(ApiError::Invalid(
            "invalid server mux text frame kind".into(),
        )),
    }
}

/// Decodes one `rsi-mux-v2` outbound raw binary attachment chunk without copying.
pub fn decode_mux_binary_chunk(bytes: &[u8]) -> Result<(u32, &[u8])> {
    rsi_counters::observe!(Verification);
    rsi_counters::observe!(Budgets);
    if bytes.len() < MUX_BINARY_CHUNK_HEADER_BYTES {
        return Err(ApiError::Invalid(
            "truncated mux binary chunk header".into(),
        ));
    }
    if bytes[0] != MuxFrameKind::BinaryChunk as u8 {
        return Err(ApiError::Invalid("expected BinaryChunk frame kind".into()));
    }
    let mux_id = u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
    if mux_id == 0 {
        return Err(ApiError::Invalid("mux_id must be non-zero".into()));
    }
    Ok((mux_id, &bytes[MUX_BINARY_CHUNK_HEADER_BYTES..]))
}

/// Encodes one `/api/v2/mux` 13-byte binary frame with big-endian length fields.
pub fn encode_mux_frame(
    kind: MuxFrameKind,
    mux_id: u32,
    json: &[u8],
    binary: &[u8],
) -> Result<Vec<u8>> {
    if mux_id == 0 {
        return Err(ApiError::Invalid("mux_id must be non-zero".into()));
    }
    let json_len =
        u32::try_from(json.len()).map_err(|_| ApiError::Invalid("mux JSON exceeds u32".into()))?;
    let bin_len = u32::try_from(binary.len())
        .map_err(|_| ApiError::Invalid("mux binary exceeds u32".into()))?;
    let total = MUX_HEADER_BYTES
        .checked_add(json.len())
        .and_then(|n| n.checked_add(binary.len()))
        .ok_or_else(|| ApiError::Invalid("mux frame length overflow".into()))?;
    let mut out = Vec::with_capacity(total);
    out.push(kind as u8);
    out.extend_from_slice(&mux_id.to_be_bytes());
    out.extend_from_slice(&json_len.to_be_bytes());
    out.extend_from_slice(&bin_len.to_be_bytes());
    out.extend_from_slice(json);
    out.extend_from_slice(binary);
    Ok(out)
}

/// Decodes and bounds-checks one `/api/v2/mux` 13-byte binary frame without copying payloads.
pub fn decode_mux_frame(bytes: &[u8]) -> Result<MuxRawFrame<'_>> {
    rsi_counters::observe!(Verification);
    rsi_counters::observe!(Budgets);
    if bytes.len() < MUX_HEADER_BYTES {
        return Err(ApiError::Invalid("truncated mux frame header".into()));
    }
    let kind = MuxFrameKind::from_byte(bytes[0])?;
    let mux_id = u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
    if mux_id == 0 {
        return Err(ApiError::Invalid("mux_id must be non-zero".into()));
    }
    let json_len = u32::from_be_bytes([bytes[5], bytes[6], bytes[7], bytes[8]]) as usize;
    let bin_len = u32::from_be_bytes([bytes[9], bytes[10], bytes[11], bytes[12]]) as usize;
    let json_end = MUX_HEADER_BYTES
        .checked_add(json_len)
        .ok_or_else(|| ApiError::Invalid("mux JSON length overflow".into()))?;
    let total = json_end
        .checked_add(bin_len)
        .ok_or_else(|| ApiError::Invalid("mux frame length overflow".into()))?;
    if total != bytes.len() {
        return Err(ApiError::Invalid(
            "mux frame payload length mismatch".into(),
        ));
    }
    let json = &bytes[MUX_HEADER_BYTES..json_end];
    rsi_counters::observe!(Encoding);
    let json = std::str::from_utf8(json)
        .map_err(|_| ApiError::Invalid("mux JSON slice must be valid UTF-8".into()))?;
    Ok(MuxRawFrame {
        kind,
        mux_id,
        json,
        binary: &bytes[json_end..total],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_encoder_yields_one_empty_header_and_refuses_zero_id() {
        assert!(encode_mux_server_frames(MuxFrameKind::StreamEnd, 0, "", &[]).is_err());
        let mut frames = encode_mux_server_frames(MuxFrameKind::StreamEnd, 7, "", &[]).unwrap();
        let Some(MuxServerFrame::Text(text)) = frames.next() else {
            panic!("expected text")
        };
        assert_eq!(text, format!("{:02x}:7\n", MuxFrameKind::StreamEnd as u8));
        assert!(frames.next().is_none());
    }

    #[test]
    fn server_chunks_split_at_scalars_then_deliver_the_attachment() {
        let prefix = "a".repeat(MUX_CHUNK_BYTES - 1);
        let middle = format!("🦀{}", "界".repeat((MUX_CHUNK_BYTES - 4) / 3));
        let json = format!("{prefix}{middle}尾");
        let binary = vec![0xff; MUX_CHUNK_BYTES + 1];
        let mut frames =
            encode_mux_server_frames(MuxFrameKind::ReplyOk, 7, &json, &binary).unwrap();
        for expected in [
            MuxServerTextFrame::TextBegin {
                orig_kind: MuxFrameKind::ReplyOk,
                mux_id: 7,
                binary_len: 65_537,
                chunk: &prefix,
            },
            MuxServerTextFrame::TextMore {
                mux_id: 7,
                chunk: &middle,
            },
            MuxServerTextFrame::TextEnd {
                mux_id: 7,
                chunk: "尾",
            },
        ] {
            let Some(MuxServerFrame::Text(text)) = frames.next() else {
                panic!("expected text")
            };
            assert_eq!(decode_mux_server_text_frame(&text).unwrap(), expected);
        }
        for expected in binary.chunks(MUX_CHUNK_BYTES) {
            let Some(MuxServerFrame::Binary(chunk)) = frames.next() else {
                panic!("expected binary")
            };
            assert_eq!(decode_mux_binary_chunk(&chunk).unwrap(), (7, expected));
        }
        assert!(frames.next().is_none());
    }

    #[test]
    fn mux_preface_rejects_v1_and_round_trips_v2_and_text_frames() {
        let preface = MuxPreface {
            device: DeviceId::from_bytes([3; 16]),
            epoch: HostEpoch::from_bytes([9; 16]),
        };
        let encoded = preface.encode();
        assert!(encoded.starts_with("rsi-mux-v2."));
        assert_eq!(MuxPreface::parse(&encoded).unwrap(), preface);
        assert!(matches!(
            MuxPreface::parse(&encoded.replacen("rsi-mux-v2", "rsi-mux-v1", 1)),
            Err(ApiError::Unauthorized)
        ));
        assert!(matches!(
            MuxPreface::parse("rsi-mux-v2.bad.00"),
            Err(ApiError::Unauthorized)
        ));

        let raw_json = r#"{"u64_max":18446744073709551615,"decimal":0.10000000000000000001}"#;
        let raw_bin = b"\x00\x01\xfe\xff";
        let mut frames =
            encode_mux_server_frames(MuxFrameKind::ReplyOk, 42, raw_json, raw_bin).unwrap();
        let Some(MuxServerFrame::Text(text_frame)) = frames.next() else {
            panic!("expected text")
        };
        assert_eq!(
            decode_mux_server_text_frame(&text_frame).unwrap(),
            MuxServerTextFrame::Complete {
                kind: MuxFrameKind::ReplyOk,
                mux_id: 42,
                binary_len: 4,
                json: raw_json,
            }
        );

        let Some(MuxServerFrame::Binary(bin_chunk)) = frames.next() else {
            panic!("expected binary")
        };
        assert!(frames.next().is_none());
        assert_eq!(
            decode_mux_binary_chunk(&bin_chunk).unwrap(),
            (42, raw_bin.as_slice())
        );

        assert_eq!(
            decode_mux_client_text_frame("01:12:/api/v2/p/1/d/op/1/read\n{\"a\":1}").unwrap(),
            MuxClientTextFrame::OpenCall {
                mux_id: 12,
                path: "/api/v2/p/1/d/op/1/read",
                body: "{\"a\":1}",
            }
        );
        assert_eq!(
            decode_mux_client_text_frame("06:9\n{\"credits\":32}").unwrap(),
            MuxClientTextFrame::GrantCredit {
                mux_id: 9,
                json: "{\"credits\":32}",
            }
        );

        let encoded_bin =
            encode_mux_frame(MuxFrameKind::ReplyOk, 42, raw_json.as_bytes(), raw_bin).unwrap();
        let decoded_bin = decode_mux_frame(&encoded_bin).unwrap();
        assert_eq!(decoded_bin.kind, MuxFrameKind::ReplyOk);
        assert_eq!(decoded_bin.mux_id, 42);
        assert_eq!(decoded_bin.json, raw_json);
        let invalid = encode_mux_frame(MuxFrameKind::OpenCall, 1, &[0xff], &[]).unwrap();
        assert!(decode_mux_frame(&invalid).is_err());
        let opaque = encode_mux_frame(MuxFrameKind::OpenCall, 1, b"{}", &[0xff]).unwrap();
        assert_eq!(decode_mux_frame(&opaque).unwrap().binary, &[0xff]);
        assert_eq!(decoded_bin.binary, raw_bin);
    }
}
