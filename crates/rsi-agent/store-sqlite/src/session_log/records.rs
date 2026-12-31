use super::{ControlEntryMeta, FactEntryMeta, ReferencedFact, TailMeta};
use crate::{AgentControlRecord, Result, SessionFact, SessionFactBody, StoreError};
use std::io::Write as _;

pub(crate) enum LogRecord<'a> {
    Fact(&'a SessionFact, FactEntryMeta),
    Control(&'a AgentControlRecord, u64),
    // A compact reference outlives its materialized mailbox message.
    Claim(FactEntryMeta, Vec<u8>),
}

impl<'a> LogRecord<'a> {
    pub(crate) fn fact(fact: &'a SessionFact, meta: FactEntryMeta) -> Result<Self> {
        Ok(match meta.acceptance_control_seq() {
            Some(acceptance) => Self::Claim(meta, claim_line(fact, acceptance)?),
            None => Self::Fact(fact, meta),
        })
    }

    pub(super) fn line_len(&self) -> usize {
        match self {
            Self::Fact(fact, _) => fact.encoded_len() + FACT_LINE_OVERHEAD,
            Self::Control(record, watermark) => {
                record.encoded_len() + super::control_line_overhead(*watermark)
            }
            Self::Claim(_, line) => line.len(),
        }
    }

    pub(super) fn append_to(self, raw: &mut Vec<u8>, tail: &mut TailMeta) -> Result<()> {
        match self {
            Self::Fact(fact, meta) => {
                start_line(raw, fact.seq(), None, fact.timestamp_ms());
                append_body(raw, fact.encoded_body(), fact.body())?;
                tail.facts.push(meta);
            }
            Self::Control(record, watermark) => {
                start_line(raw, record.seq(), Some(watermark), record.timestamp_ms());
                append_body(raw, record.encoded_body(), record.body())?;
                let meta = ControlEntryMeta(
                    watermark,
                    u32::try_from(record.encoded_len()).expect("bounded control"),
                );
                tail.controls.push(meta);
            }
            Self::Claim(meta, line) => {
                raw.extend_from_slice(&line);
                tail.facts.push(meta);
            }
        }
        Ok(())
    }
}

fn start_line(line: &mut Vec<u8>, seq: u64, fact_seq: Option<u64>, ms: u64) {
    rsi_counters::observe!(Serialization);
    if let Some(fs) = fact_seq {
        write!(line, r#"{{"k":"c","s":{seq},"fs":{fs},"ms":{ms},"d":"#)
    } else {
        write!(line, r#"{{"k":"f","s":{seq},"ms":{ms},"d":"#)
    }
    .expect("writing into a Vec");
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

pub(crate) fn claim_line(fact: &SessionFact, accepted_control_seq: u64) -> Result<Vec<u8>> {
    let SessionFactBody::InputMessageClaimed {
        turn_id, step_id, ..
    } = fact.body()
    else {
        return Err(StoreError::Invalid(
            "only mailbox claims can reference acceptance".into(),
        ));
    };
    let mut line = Vec::with_capacity(turn_id.as_str().len() + step_id.as_str().len() + 128);
    start_line(&mut line, fact.seq(), None, fact.timestamp_ms());
    write_body(
        &mut line,
        &ReferencedFact::InputMessageClaimed {
            turn_id,
            step_id,
            accepted_control_seq,
        },
    )?;
    Ok(line)
}

const FACT_PREFIX: &[u8] = br#"{"k":"f","s":"#;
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

#[cfg(test)]
std::thread_local! {
    pub(crate) static PARSED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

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
        #[cfg(test)]
        PARSED.set(PARSED.get() + 1);
        rsi_counters::observe!(Serialization);
        rsi_counters::observe!(Verification);
        let (rest, control) = if let Some(rest) = line.strip_prefix(FACT_PREFIX) {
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

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Selection {
    All,
    Controls,
    // Zero means this Fact interval needs no more controls.
    FactsWithControlsThrough(u64),
}

// A single point read needs no line table. For repeated selections extend
// the same frame's offsets just far enough to reach the requested row.
pub(super) fn record_at<'a>(
    mut raw: &'a [u8],
    mut skip: usize,
    offsets: Option<&mut Vec<usize>>,
) -> Result<FrameRecord<'a>> {
    if skip > 0
        && let Some(offsets) = offsets
    {
        if skip > offsets.len() {
            rsi_counters::observe!(Counting);
            let base = offsets.last().copied().unwrap_or(0);
            offsets.extend(
                memchr::memchr_iter(b'\n', &raw[base..])
                    .take(skip - offsets.len())
                    .map(|end| base + end + 1),
            );
        }
        let start = *offsets
            .get(skip - 1)
            .ok_or_else(|| StoreError::Corrupt("missing indexed record in session frame".into()))?;
        raw = &raw[start..];
        skip = 0;
    }
    let (_, record) = frame_records_after(raw, skip, Selection::All)?
        .next()
        .ok_or_else(|| StoreError::Corrupt("missing control in frame".into()))??;
    Ok(record)
}

pub(super) fn frame_records(
    raw: &[u8],
) -> Result<impl Iterator<Item = Result<(usize, FrameRecord<'_>)>>> {
    frame_records_after(raw, 0, Selection::All)
}

pub(super) fn frame_records_after(
    raw: &[u8],
    skip: usize,
    mut selection: Selection,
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
            .ok_or_else(|| StoreError::Corrupt("missing indexed record in session frame".into()))?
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
        match selection {
            Selection::Controls if line.starts_with(FACT_PREFIX) => return None,
            Selection::FactsWithControlsThrough(0) if line.starts_with(CONTROL_PREFIX) => {
                return None;
            }
            _ => {}
        }
        let Some(record) = FrameRecord::parse(line) else {
            return Some(Err(StoreError::Corrupt(
                "invalid compact session record".into(),
            )));
        };
        if record.fact_watermark.is_some()
            && selection == Selection::FactsWithControlsThrough(record.seq)
        {
            selection = Selection::FactsWithControlsThrough(0);
        }
        Some(Ok((start, record)))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(record: LogRecord<'_>) -> Vec<u8> {
        let len = record.line_len();
        let mut out = Vec::new();
        record
            .append_to(&mut out, &mut TailMeta::default())
            .unwrap();
        assert_eq!(out.len(), len);
        out
    }

    #[test]
    fn log_envelopes_reuse_the_compact_body_and_preserve_every_byte() {
        use rsi_agent_session_protocol::{AgentControlRecordBody, TurnId};
        let control =
            AgentControlRecord::new(u64::MAX, 11, AgentControlRecordBody::InboxPaused).unwrap();
        let mut expected = Vec::new();
        start_line(&mut expected, u64::MAX, Some(7), 11);
        write_body(&mut expected, control.body()).unwrap();
        assert_eq!(encoded(LogRecord::Control(&control, 7)), expected);
        let replay = AgentControlRecord::from_durable_parts(
            control.seq(),
            control.timestamp_ms(),
            control.body().clone(),
            control.encoded_len(),
        )
        .unwrap();
        assert!(replay.encoded_body().is_none());
        assert_eq!(control, replay);
        assert_eq!(encoded(LogRecord::Control(&replay, 7)), expected);

        let fact = SessionFact::new(
            9,
            u64::MAX,
            SessionFactBody::CancelRequested {
                turn_id: TurnId::new("turn").unwrap(),
                reason: None,
            },
        )
        .unwrap();
        let mut expected = Vec::new();
        start_line(&mut expected, 9, None, u64::MAX);
        let meta = FactEntryMeta(fact.indexed_length(), 0, 0);
        write_body(&mut expected, fact.body()).unwrap();
        assert_eq!(encoded(LogRecord::Fact(&fact, meta)), expected);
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
        assert_eq!(encoded(LogRecord::Fact(&replay, meta)), expected);
    }

    #[test]
    fn parity_observer_equivalence() {
        use crate::session_log::{compress_frame, decompress_frame, session_digest_hex};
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
        let mut line = Vec::new();
        start_line(&mut line, 7, None, 123);
        write_body(&mut line, &reply).unwrap();
        let home = tempfile::tempdir().unwrap();
        let digest = session_digest_hex(&SessionId::new("example").unwrap());
        let path = home.path().join(format!("{digest}.log.zst"));
        std::fs::write(&path, compress_frame(&line).unwrap()).unwrap();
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
        let mut raw = Vec::new();
        start_line(&mut raw, u64::MAX, Some(0), u64::MAX);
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
