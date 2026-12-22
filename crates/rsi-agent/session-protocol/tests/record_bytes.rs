use rsi_agent_session_protocol::{AgentControlRecord, SessionFact};
#[cfg(feature = "schema")]
use rsi_agent_session_protocol::{AgentControlRecordBody, SessionFactBody};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::Serialize;
use std::collections::BTreeSet;
use std::io::Write as _;

#[cfg(feature = "schema")]
fn variants<B: JsonSchema>() -> BTreeSet<String> {
    let schema = schemars::schema_for!(B);
    schema.as_value()["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|case| {
            case["properties"]["type"]["const"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

fn check<R: Serialize, B: Serialize>(
    golden: &str,
    value: &R,
    body: &B,
    seq: u64,
    timestamp_ms: u64,
    bytes: &[u8],
    encoded_len: usize,
) -> String {
    assert_eq!(bytes, serde_json::to_vec(body).unwrap());
    let mut record = Vec::new();
    write!(record, r#"{{"seq":{seq},"timestamp_ms":{timestamp_ms},"#).unwrap();
    record.extend_from_slice(bytes.strip_prefix(b"{").unwrap());
    assert_eq!(record, serde_json::to_vec(value).unwrap());
    assert_eq!(encoded_len, record.len());
    assert_eq!(std::str::from_utf8(&record).unwrap(), golden);
    let json: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    json["type"].as_str().unwrap().to_owned()
}

#[test]
fn every_fact_body_matches_the_retained_compact_encoding() {
    let mut tags = BTreeSet::new();
    for line in include_str!("fixtures/compact-facts.jsonl").lines() {
        let value: SessionFact =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("{e} in {line}"));
        let body = value.encoded_body().unwrap();
        let copy = value.clone();
        assert_eq!(body.as_ptr(), copy.encoded_body().unwrap().as_ptr());
        tags.insert(check(
            line,
            &value,
            value.body(),
            value.seq(),
            value.timestamp_ms(),
            body,
            value.encoded_len(),
        ));
    }
    assert!(!tags.is_empty());
    #[cfg(feature = "schema")]
    assert_eq!(tags, variants::<SessionFactBody>());
}

#[test]
fn every_control_body_matches_the_retained_compact_encoding() {
    let mut tags = BTreeSet::new();
    for line in include_str!("fixtures/compact-controls.jsonl").lines() {
        let value: AgentControlRecord =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("{e} in {line}"));
        let copy = value.clone();
        assert_eq!(
            value.encoded_body().unwrap().as_ptr(),
            copy.encoded_body().unwrap().as_ptr()
        );
        tags.insert(check(
            line,
            &value,
            value.body(),
            value.seq(),
            value.timestamp_ms(),
            value.encoded_body().unwrap(),
            value.encoded_len(),
        ));
    }
    assert!(!tags.is_empty());
    #[cfg(feature = "schema")]
    assert_eq!(tags, variants::<AgentControlRecordBody>());
}
