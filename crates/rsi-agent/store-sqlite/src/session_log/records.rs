use super::{ChunkEntry, ControlEntryMeta, FactEntryMeta, ReferencedFact};
use crate::{AgentControlRecord, Result, SessionFact, SessionFactBody, StoreError};
use std::io::Write as _;

pub(crate) struct RawLogRecord {
    pub(super) entry: ChunkEntry,
    pub(super) line: Vec<u8>,
}

impl RawLogRecord {
    pub(crate) fn fact(seq: u64, meta: FactEntryMeta, line: Vec<u8>) -> Self {
        Self {
            entry: ChunkEntry::Fact(seq, meta),
            line,
        }
    }

    pub(crate) fn control(record: &AgentControlRecord, fact_seq: u64) -> Result<Self> {
        let seq = record.seq();
        let mut line = start_line(
            seq,
            Some(fact_seq),
            record.timestamp_ms(),
            record.encoded_len(),
        );
        append_body(&mut line, record.encoded_body(), record.body())?;
        let meta = ControlEntryMeta(
            fact_seq,
            u32::try_from(record.encoded_len()).expect("bounded control"),
        );
        Ok(Self {
            entry: ChunkEntry::Control(seq, meta),
            line,
        })
    }
}

fn start_line(seq: u64, fact_seq: Option<u64>, ms: u64, reserve: usize) -> Vec<u8> {
    rsi_counters::observe!(Serialization);
    let mut line = Vec::with_capacity(reserve + 32);
    if let Some(fs) = fact_seq {
        write!(line, r#"{{"k":"c","s":{seq},"fs":{fs},"ms":{ms},"d":"#)
    } else {
        write!(line, r#"{{"k":"f","s":{seq},"ms":{ms},"d":"#)
    }
    .expect("writing into a Vec");
    line
}

fn append_body(
    line: &mut Vec<u8>,
    bytes: Option<&[u8]>,
    body: &impl serde::Serialize,
) -> Result<()> {
    if let Some(bytes) = bytes {
        line.extend_from_slice(bytes);
        line.extend_from_slice(b"}\n");
        Ok(())
    } else {
        write_body(line, body)
    }
}

fn write_body(line: &mut Vec<u8>, body: &impl serde::Serialize) -> Result<()> {
    rsi_counters::observe!(Serialization);
    serde_json::to_writer(&mut *line, body)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    line.extend_from_slice(b"}\n");
    Ok(())
}

pub(crate) fn fact_line(fact: &SessionFact, acceptance: Option<u64>) -> Result<Vec<u8>> {
    if let Some(accepted_control_seq) = acceptance {
        let SessionFactBody::InputMessageClaimed {
            turn_id, step_id, ..
        } = fact.body()
        else {
            return Err(StoreError::Invalid(
                "only mailbox claims can reference acceptance".into(),
            ));
        };
        let mut line = start_line(
            fact.seq(),
            None,
            fact.timestamp_ms(),
            turn_id.as_str().len() + step_id.as_str().len() + 96,
        );
        write_body(
            &mut line,
            &ReferencedFact::InputMessageClaimed {
                turn_id,
                step_id,
                accepted_control_seq,
            },
        )?;
        Ok(line)
    } else {
        let mut line = start_line(fact.seq(), None, fact.timestamp_ms(), fact.encoded_len());
        append_body(&mut line, fact.encoded_body(), fact.body())?;
        Ok(line)
    }
}

const CONTROL_PREFIX: &[u8] = br#"{"k":"c","s":"#;

#[derive(Clone, Copy)]
pub(super) struct FrameRecord<'a> {
    pub(super) seq: u64,
    pub(super) fact_watermark: Option<u64>,
    pub(super) ms: u64,
    pub(super) line_bytes: usize,
    pub(super) body: &'a [u8],
}

fn decimal_prefix(input: &[u8]) -> Option<(u64, &[u8])> {
    let (&first, mut rest) = input.split_first()?;
    if !first.is_ascii_digit() {
        return None;
    }
    let mut value = u64::from(first - b'0');
    // Zero is a complete field. The caller requires its delimiter immediately.
    if value != 0 {
        while let Some((&byte, tail)) = rest.split_first() {
            if !byte.is_ascii_digit() {
                break;
            }
            value = value.checked_mul(10)?.checked_add(u64::from(byte - b'0'))?;
            rest = tail;
        }
    }
    Some((value, rest))
}

pub(super) fn decimal(digits: &[u8]) -> Option<u64> {
    let (value, rest) = decimal_prefix(digits)?;
    rest.is_empty().then_some(value)
}

// Both envelopes retain the same digits. The compact keys and LF account
// for the exact difference from the flattened protocol Fact.
pub(super) const FACT_LINE_OVERHEAD: usize =
    br#"{"k":"f","s":,"ms":,"d":}"#.len() + 1 - br#""seq":,"timestamp_ms":,"#.len();

impl<'a> FrameRecord<'a> {
    pub(super) fn check_direct_length(self, logical: usize) -> Result<()> {
        rsi_counters::observe!(Verification);
        if self.line_bytes != logical + FACT_LINE_OVERHEAD {
            return Err(StoreError::Corrupt(
                "indexed Fact length differs from its frame".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn expected_claim_bytes(self, logical: usize) -> Result<usize> {
        rsi_counters::observe!(Verification);
        let envelope = self.line_bytes - self.body.len() - FACT_LINE_OVERHEAD;
        logical
            .checked_sub(envelope)
            .ok_or_else(|| StoreError::Corrupt("indexed claim is shorter than its envelope".into()))
    }

    fn parse(line: &'a [u8]) -> Option<Self> {
        rsi_counters::observe!(Serialization);
        rsi_counters::observe!(Verification);
        let (rest, control) = if let Some(rest) = line.strip_prefix(br#"{"k":"f","s":"#) {
            (rest, false)
        } else {
            (line.strip_prefix(CONTROL_PREFIX)?, true)
        };
        let (seq, mut rest) = decimal_prefix(rest)?;
        let fact_watermark = if control {
            let (watermark, next) = decimal_prefix(rest.strip_prefix(br#","fs":"#)?)?;
            rest = next;
            Some(watermark)
        } else {
            None
        };
        let (ms, rest) = decimal_prefix(rest.strip_prefix(br#","ms":"#)?)?;
        let body = rest.strip_prefix(br#","d":"#)?.strip_suffix(b"}")?;
        Some(Self {
            seq,
            fact_watermark,
            ms,
            body,
            line_bytes: line.len() + 1,
        })
    }
}

pub(super) fn frame_records(
    raw: &[u8],
) -> Result<impl Iterator<Item = Result<(usize, FrameRecord<'_>)>>> {
    frame_records_after(raw, 0, None)
}

pub(super) fn frame_records_after(
    raw: &[u8],
    skip: usize,
    // No cutoff for a full scan. Zero means this Fact interval needs no more controls.
    mut controls_through: Option<u64>,
) -> Result<impl Iterator<Item = Result<(usize, FrameRecord<'_>)>>> {
    if !raw.is_empty() && raw.last() != Some(&b'\n') {
        return Err(StoreError::Corrupt(
            "unterminated compact session record".into(),
        ));
    }
    let cancel = crate::cold_validation::private_cancel();
    let mut lines = memchr::memchr_iter(b'\n', raw);
    let mut start = if skip == 0 {
        0
    } else {
        rsi_counters::observe!(Counting);
        lines
            .nth(skip - 1)
            .ok_or_else(|| StoreError::Corrupt("missing indexed record in session tail".into()))?
            + 1
    };
    Ok(lines.filter_map(move |newline| {
        let line = &raw[start..newline];
        start = newline + 1;
        if let Some(stop) = cancel.as_ref()
            && let Err(error) = crate::cold_validation::check_token(stop)
        {
            return Some(Err(error));
        }
        if controls_through == Some(0) && line.starts_with(CONTROL_PREFIX) {
            return None;
        }
        let Some(record) = FrameRecord::parse(line) else {
            return Some(Err(StoreError::Corrupt(
                "invalid compact session record".into(),
            )));
        };
        if record.fact_watermark.is_some() && controls_through == Some(record.seq) {
            controls_through = Some(0);
        }
        Some(Ok((start, record)))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_envelopes_reuse_the_compact_body_and_preserve_every_byte() {
        use rsi_agent_session_protocol::{AgentControlRecordBody, TurnId};
        let control =
            AgentControlRecord::new(u64::MAX, 11, AgentControlRecordBody::InboxPaused).unwrap();
        let mut expected = start_line(u64::MAX, Some(7), 11, 0);
        write_body(&mut expected, control.body()).unwrap();
        assert_eq!(RawLogRecord::control(&control, 7).unwrap().line, expected);
        let replay = AgentControlRecord::from_durable_parts(
            control.seq(),
            control.timestamp_ms(),
            control.body().clone(),
            control.encoded_len(),
        )
        .unwrap();
        assert!(replay.encoded_body().is_none());
        assert_eq!(control, replay);
        assert_eq!(RawLogRecord::control(&replay, 7).unwrap().line, expected);

        let fact = SessionFact::new(
            9,
            u64::MAX,
            SessionFactBody::CancelRequested {
                turn_id: TurnId::new("turn").unwrap(),
                reason: None,
            },
        )
        .unwrap();
        let mut expected = start_line(9, None, u64::MAX, 0);
        write_body(&mut expected, fact.body()).unwrap();
        assert_eq!(fact_line(&fact, None).unwrap(), expected);
        let length = fact.encoded_len();
        let record = FrameRecord::parse(expected.strip_suffix(b"\n").unwrap()).unwrap();
        record.check_direct_length(length).unwrap();
        assert_eq!(
            record.expected_claim_bytes(length).unwrap(),
            record.body.len()
        );
        assert!(record.expected_claim_bytes(1).is_err());
        let size = fact.indexed_length();
        let replay = SessionFact::from_durable_parts(9, u64::MAX, fact.into_body(), size).unwrap();
        assert_eq!(fact_line(&replay, None).unwrap(), expected);
    }

    #[test]
    fn parity_observer_equivalence() {
        use crate::session_log::{compress, decompress_frame, session_digest_hex};
        use rsi_agent_session_protocol::SessionId;
        use rsi_api_protocol::mux::{
            MuxFrameKind, MuxServerFrame, MuxServerTextFrame, decode_mux_binary_chunk,
            decode_mux_server_text_frame, encode_mux_server_frames,
        };
        #[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
        struct Reply {
            text: String,
        }
        let reply = Reply {
            text: "line\n界".into(),
        };
        let mut line = start_line(7, None, 123, 32);
        write_body(&mut line, &reply).unwrap();
        let home = tempfile::tempdir().unwrap();
        let digest = session_digest_hex(&SessionId::new("example").unwrap());
        let path = home.path().join(format!("{digest}.log.zst"));
        std::fs::write(&path, compress(&line, false).unwrap()).unwrap();
        let saved = std::fs::read(path).unwrap();
        let raw = decompress_frame(&saved, line.len()).unwrap();
        assert_eq!(raw, line);
        let record = FrameRecord::parse(raw.strip_suffix(b"\n").unwrap()).unwrap();
        let json = std::str::from_utf8(record.body).unwrap();
        assert_eq!(
            crate::cas::decode_json::<Reply>("reply", json).unwrap(),
            reply
        );
        let mut frames = encode_mux_server_frames(MuxFrameKind::ReplyOk, 7, json, &saved).unwrap();
        let Some(MuxServerFrame::Text(head)) = frames.next() else {
            panic!("missing head")
        };
        let Some(MuxServerFrame::Binary(body)) = frames.next() else {
            panic!("missing body")
        };
        assert!(frames.next().is_none());
        assert!(matches!(
            decode_mux_server_text_frame(&head).unwrap(),
            MuxServerTextFrame::Complete { mux_id: 7, json: data, .. } if data == json
        ));
        assert_eq!(
            decode_mux_binary_chunk(&body).unwrap(),
            (7, saved.as_slice())
        );
        #[cfg(feature = "parity-counters")]
        {
            let [_, _, hashes, codecs, encodings, checks, _, _] = rsi_counters::snapshot(false);
            assert!(hashes >= 1 && codecs >= 2 && encodings >= 2 && checks >= 2);
        }
        println!(
            "parity-bytes {} {} {} {}",
            hex::encode(&saved),
            hex::encode(json),
            hex::encode(&head),
            hex::encode(&body)
        );
    }

    #[cfg(feature = "parity-counters")]
    #[test]
    fn malformed_envelope_counts_as_an_attempt_without_a_body() {
        use rsi_counters::Category::{Serialization, Verification};
        let start = rsi_counters::snapshot(false);
        assert!(FrameRecord::parse(br#"{"k":"f","s":00,"ms":8,"d":{}}"#).is_none());
        let end = rsi_counters::snapshot(false);
        for category in [Serialization, Verification] {
            assert!(end[category as usize] > start[category as usize]);
        }
    }

    #[test]
    fn decimal_checks_canonical_digits_at_the_u64_boundary() {
        for value in [0, 9, 10, u64::MAX / 10, 10_u64.pow(19), u64::MAX] {
            assert_eq!(decimal(value.to_string().as_bytes()), Some(value));
        }
        for invalid in [
            "",
            "-1",
            "00",
            "999999999999999999x",
            "18446744073709551616",
            "184467440737095516150",
        ] {
            assert_eq!(decimal(invalid.as_bytes()), None, "{invalid}");
        }
    }

    #[test]
    fn frame_coordinates_are_decimal_and_bodies_are_borrowed_verbatim() {
        let mut raw = start_line(u64::MAX, Some(0), u64::MAX, 0);
        write_body(&mut raw, &serde_json::json!({"text": "上一行\n下一行"})).unwrap();
        let line = std::str::from_utf8(&raw).unwrap();
        assert_eq!(
            line,
            "{\"k\":\"c\",\"s\":18446744073709551615,\"fs\":0,\"ms\":18446744073709551615,\"d\":{\"text\":\"上一行\\n下一行\"}}\n"
        );
        let mut records = frame_records(&raw).unwrap();
        let (end, record) = records.next().unwrap().unwrap();
        assert_eq!(end - record.line_bytes..end, 0..line.len());
        assert_eq!(record.seq, u64::MAX);
        assert_eq!(record.fact_watermark, Some(0));
        assert_eq!(record.ms, u64::MAX);
        assert_eq!(record.body, r#"{"text":"上一行\n下一行"}"#.as_bytes());
        assert!(records.next().is_none());
        for invalid in [
            line.trim_end().to_owned(),
            format!("{line}{}", line.trim_end()),
            line.replace("\"s\":1", "\"s\":01"),
            line.replace(",\"fs\"", "0,\"fs\""),
            line.replace("\"fs\":0", "\"fs\":00"),
            line.replace("\"fs\":0", "\"fs\":+1"),
            line.replace("\"fs\":0", "\"fs\":18446744073709551616"),
            line.replace(",\"ms\"", " \"ms\""),
            line.replace(",\"d\"", "x,\"d\""),
            line.replace("\"ms\"", "\"timestamp_ms\""),
        ] {
            assert!(
                frame_records(invalid.as_bytes())
                    .and_then(|mut records| records.next().transpose())
                    .is_err()
            );
        }
    }
}
