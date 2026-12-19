use crate::wire::HandleRequest;
use rsi_agent_session_protocol::{MAXIMUM_AGENT_IDENTIFIER_BYTES, SessionId};
use rsi_api_protocol::{ApiError, ByteBudget, Result, RetainedBytes};
use rsi_session_protocol::terminal::{MAXIMUM_INPUT_BYTES, Operation, Request};

pub(super) const NAME: &str = "terminal-input";
const HEADER: usize = 20;
pub(super) const MAX_BYTES: usize =
    HEADER + MAXIMUM_AGENT_IDENTIFIER_BYTES + 64 * 2 + MAXIMUM_INPUT_BYTES;

fn invalid() -> ApiError {
    ApiError::Invalid("invalid terminal input frame".into())
}

pub(super) fn target(input: &[u8]) -> Result<SessionId> {
    let [first, second, ..] = input else {
        return Err(invalid());
    };
    let len = usize::from(u16::from_be_bytes([*first, *second]));
    if len > MAXIMUM_AGENT_IDENTIFIER_BYTES {
        return Err(invalid());
    }
    let id = input.get(HEADER..HEADER + len).ok_or_else(invalid)?;
    SessionId::new(str::from_utf8(id).map_err(|_| invalid())?).map_err(|_| invalid())
}

pub(super) fn decode(input: &[u8]) -> Result<HandleRequest<Request>> {
    rsi_counters::observe!(Encoding);
    let target = target(input)?;
    let prefix = &input[..HEADER];
    let ids = &input[HEADER + target.as_str().len()..];
    let (terminal, ids) = ids
        .split_at_checked(usize::from(prefix[2]))
        .ok_or_else(invalid)?;
    let (attachment, bytes) = ids
        .split_at_checked(usize::from(prefix[3]))
        .ok_or_else(invalid)?;
    if rsi_counters::observe!(Budgets, bytes.len() > MAXIMUM_INPUT_BYTES) {
        return Err(invalid());
    }
    let operation = Operation::Input {
        terminal: str::from_utf8(terminal).map_err(|_| invalid())?.into(),
        attachment: str::from_utf8(attachment).map_err(|_| invalid())?.into(),
        epoch: u64::from_be_bytes(prefix[4..12].try_into().expect("fixed epoch")),
        sequence: u64::from_be_bytes(prefix[12..].try_into().expect("fixed sequence")),
        bytes: bytes.to_vec(),
    };
    let input = Request::Operate { operation };
    input.validate().map_err(|_| invalid())?;
    Ok(HandleRequest { target, input })
}

// The Session client validates the PTY operation before selecting this codec.
pub(super) fn encode(
    budget: &ByteBudget,
    target: &SessionId,
    request: &Request,
) -> Result<RetainedBytes> {
    let Request::Operate {
        operation:
            Operation::Input {
                terminal,
                attachment,
                epoch,
                sequence,
                bytes,
            },
    } = request
    else {
        return Err(invalid());
    };
    let id = target.as_str();
    let size = HEADER + id.len() + terminal.len() + attachment.len() + bytes.len();
    let admission = budget.reserve(size)?;
    rsi_counters::observe!(Encoding);
    let mut frame = Vec::with_capacity(size);
    frame.extend_from_slice(
        &u16::try_from(id.len())
            .expect("bounded session ID")
            .to_be_bytes(),
    );
    frame.push(u8::try_from(terminal.len()).expect("bounded terminal ID"));
    frame.push(u8::try_from(attachment.len()).expect("bounded attachment ID"));
    frame.extend_from_slice(&epoch.to_be_bytes());
    frame.extend_from_slice(&sequence.to_be_bytes());
    frame.extend_from_slice(id.as_bytes());
    frame.extend_from_slice(terminal.as_bytes());
    frame.extend_from_slice(attachment.as_bytes());
    frame.extend_from_slice(bytes);
    admission.retain_vec(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(len: usize, bytes: Vec<u8>) -> Request {
        Request::Operate {
            operation: Operation::Input {
                terminal: "t".repeat(len),
                attachment: "a".repeat(len),
                epoch: 3,
                sequence: 258,
                bytes,
            },
        }
    }

    #[test]
    fn exact_frame_crosses_the_full_budget_and_keeps_arbitrary_bytes() {
        let budget = ByteBudget::new(MAX_BYTES).unwrap();
        for (target, request) in [
            ("s".into(), request(1, vec![0, 0xff, b'\r'])),
            (
                "x".repeat(256),
                request(64, vec![0x85; MAXIMUM_INPUT_BYTES]),
            ),
        ] {
            let target = SessionId::new(target).unwrap();
            let data = encode(&budget, &target, &request).unwrap();
            if target.as_str() == "s" {
                assert_eq!(
                    data.as_bytes(),
                    b"\x00\x01\x01\x01\0\0\0\0\0\0\0\x03\0\0\0\0\0\0\x01\x02sta\0\xff\r"
                );
            } else {
                assert_eq!(data.len(), MAX_BYTES);
            }
            let decoded = decode(data.as_bytes()).unwrap();
            assert_eq!(decoded.target, target);
            assert_eq!(decoded.input, request);
        }
        assert_eq!(budget.used(), 0);
    }

    #[test]
    fn invalid_lengths_coordinates_or_identifiers_cannot_write() {
        let data = encode(
            &ByteBudget::default(),
            &SessionId::new("s").unwrap(),
            &request(1, vec![1]),
        )
        .unwrap();
        let frame = data.as_bytes();
        for end in 0..frame.len() {
            assert!(
                decode(&frame[..end]).is_err(),
                "accepted truncation at {end}"
            );
        }
        for (index, value) in [
            (0, 1),
            (1, 0),
            (2, 64),
            (3, 255),
            (11, 0),
            (20, b'/'),
            (21, 0xff),
            (22, b' '),
        ] {
            let mut invalid = frame.to_vec();
            invalid[index] = value;
            assert!(decode(&invalid).is_err());
        }
        let mut forged = frame[..22].to_vec();
        forged[3] = 5;
        forged.extend_from_slice(b"agent\r");
        assert!(decode(&forged).is_err());
        let mut oversized = frame.to_vec();
        oversized.resize(frame.len() + MAXIMUM_INPUT_BYTES, 0);
        assert!(decode(&oversized).is_err());
        assert!(decode(br#"{"target":"s","input":{}}"#).is_err());
    }
}
