//! Closed metadata and binary frame codec for `/api/v2/mux`.

use crate::{ApiError, DeviceId, HostEpoch, Result};
use serde::{Deserialize, Serialize};

/// Fixed binary frame header length: `[1B kind][4B mux_id][4B json_len][4B bin_len]`.
pub const MUX_HEADER_BYTES: usize = 13;
/// Maximum subprotocol preface bytes.
pub const MUX_PREFACE_BYTES: usize = 256;
/// Initial per-stream pull credit window granted when opening a subscription.
pub const MUX_STREAM_INITIAL_CREDITS: u32 = 8;
/// Maximum accumulated per-stream pull credit window.
pub const MUX_MAX_STREAM_CREDITS: u32 = 64;
/// Maximum coalesced outbound Data/Subscription batch size before immediate flush.
pub const MUX_COALESCE_BYTES: usize = 64 * 1024;
/// Maximum single inbound client WebSocket message/frame size (`128 KiB`, within 256 KiB socket scratch).
pub const MUX_MAX_CLIENT_FRAME_BYTES: usize = 128 * 1024;
/// Maximum outbound Data/Subscription coalescing window in milliseconds.
pub const MUX_COALESCE_WINDOW_MS: u64 = 2;

/// Non-secret fences carried in the `rsi-mux-v1` WebSocket subprotocol.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MuxPreface {
    /// Expected authenticated cookie device identity.
    pub device: DeviceId,
    /// Negotiated running Host generation.
    pub epoch: HostEpoch,
}

impl MuxPreface {
    /// Encodes the canonical `rsi-mux-v1.<device>.<epoch>` subprotocol token.
    #[must_use]
    pub fn encode(&self) -> String {
        format!(
            "rsi-mux-v1.{}.{}",
            self.device.as_str(),
            self.epoch.as_str()
        )
    }

    /// Parses the closed subprotocol token; malformed inputs uniformly fail as unauthorized.
    pub fn parse(value: &str) -> Result<Self> {
        if value.len() > MUX_PREFACE_BYTES {
            return Err(ApiError::Unauthorized);
        }
        let mut parts = value.split('.');
        if parts.next() != Some("rsi-mux-v1") {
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

/// Discriminator byte in the 13-byte `/api/v2/mux` binary frame header.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum MuxFrameKind {
    /// Single-frame call or stream open (`json` = [`MuxCallHeader`], `binary` = request payload).
    OpenCall = 0x01,
    /// Multi-frame call open (`json` = [`MuxBeginHeader`], `binary` = initial payload slice).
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

    /// Successful finite reply (`json` = raw domain JSON bytes, `binary` = optional payload).
    ReplyOk = 0x81,
    /// Typed domain failure reply (`json` = raw domain error JSON bytes).
    ReplyDomainError = 0x82,
    /// Redacted common API failure reply (`json` = `{"code":"..."}`).
    ReplyApiError = 0x83,
    /// Subscription admitted and ready before producing items.
    StreamReady = 0x84,
    /// Subscription item (`json` = raw domain JSON bytes, `binary` = optional payload).
    StreamItem = 0x85,
    /// Subscription typed domain failure (`json` = raw domain error JSON bytes).
    StreamDomainError = 0x86,
    /// Subscription redacted API failure (`json` = `{"code":"..."}`).
    StreamApiError = 0x87,
    /// Explicit subscription termination frame.
    StreamEnd = 0x88,
    /// Confirms [`Self::AbortPending`] cancelled a call before `invoke` started.
    PendingAborted = 0x89,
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
            _ => return Err(ApiError::Invalid("unknown mux frame kind".into())),
        })
    }
}

/// JSON metadata carried by [`MuxFrameKind::OpenCall`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MuxCallHeader {
    /// Canonical `/api/v2/...` operation path decoded via [`crate::OperationCall::from_path`].
    pub path: String,
}

/// JSON metadata carried by [`MuxFrameKind::BeginCall`].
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

/// Borrowed view over one validated `/api/v2/mux` binary frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MuxRawFrame<'a> {
    /// Frame kind.
    pub kind: MuxFrameKind,
    /// Non-zero caller-selected logical call or stream identifier.
    pub mux_id: u32,
    /// Raw UTF-8 JSON slice, untouched by intermediate JSON re-encoders.
    pub json: &'a [u8],
    /// Raw binary slice.
    pub binary: &'a [u8],
}

/// Encodes one `/api/v2/mux` binary frame with big-endian length fields.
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

/// Decodes and bounds-checks one `/api/v2/mux` binary frame without copying payloads.
pub fn decode_mux_frame(bytes: &[u8]) -> Result<MuxRawFrame<'_>> {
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
    if std::str::from_utf8(json).is_err() {
        return Err(ApiError::Invalid(
            "mux JSON slice must be valid UTF-8".into(),
        ));
    }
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
    fn mux_preface_and_raw_frame_round_trip_exact_json_bytes() {
        let preface = MuxPreface {
            device: DeviceId::from_bytes([3; 16]),
            epoch: HostEpoch::from_bytes([9; 16]),
        };
        assert_eq!(MuxPreface::parse(&preface.encode()).unwrap(), preface);
        assert!(matches!(
            MuxPreface::parse("rsi-mux-v1.bad.00"),
            Err(ApiError::Unauthorized)
        ));

        let raw_json = br#"{"u64_max":18446744073709551615,"decimal":0.10000000000000000001}"#;
        let raw_bin = b"\x00\x01\xfe\xff";
        let encoded = encode_mux_frame(MuxFrameKind::ReplyOk, 42, raw_json, raw_bin).unwrap();
        let decoded = decode_mux_frame(&encoded).unwrap();
        assert_eq!(decoded.kind, MuxFrameKind::ReplyOk);
        assert_eq!(decoded.mux_id, 42);
        assert_eq!(decoded.json, raw_json);
        assert_eq!(decoded.binary, raw_bin);
    }
}
