//! Independent JSONL reader and fault-injection writer for the persistence fixtures.

use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct RawFactRow {
    pub seq: u64,
    pub turn_ord: u32,
    pub acceptance: u64,
    pub logical_bytes: u32,
    pub json: String,
}

#[derive(Clone, Debug)]
pub struct RawControlRow {
    pub seq: u64,
    pub fact_seq: u64,
    pub encoded_bytes: u32,
    pub json: String,
}

impl RawFactRow {
    pub fn replace_json(&mut self, json: String) {
        self.logical_bytes = u32::try_from(json.len()).unwrap();
        self.json = json;
    }
}

impl RawControlRow {
    pub fn replace_json(&mut self, json: String) {
        self.encoded_bytes = u32::try_from(json.len()).unwrap();
        self.json = json;
    }
}

pub fn read_rows(
    raw: &[u8],
    mut fact_meta: impl Iterator<Item = (u32, u32, u64)>,
    facts: &mut Vec<RawFactRow>,
    controls: &mut Vec<RawControlRow>,
) {
    for line in std::str::from_utf8(raw).unwrap().lines() {
        let mut row: Value = serde_json::from_str(line).unwrap();
        let seq = row["s"].as_u64().unwrap();
        let mut logical = json!({"seq":seq, "timestamp_ms":row["ms"]});
        let Value::Object(details) = row["d"].take() else {
            panic!("record body is not an object")
        };
        logical.as_object_mut().unwrap().extend(details);
        let json = logical.to_string();
        match row["k"].as_str().unwrap() {
            "f" => {
                let (logical_bytes, turn_ord, acceptance) = fact_meta.next().unwrap();
                facts.push(RawFactRow {
                    seq,
                    turn_ord,
                    acceptance,
                    logical_bytes,
                    json,
                });
            }
            "c" => controls.push(RawControlRow {
                seq,
                fact_seq: row["fs"].as_u64().unwrap(),
                encoded_bytes: u32::try_from(json.len()).unwrap(),
                json,
            }),
            other => panic!("unexpected record kind {other}"),
        }
    }
}

pub fn raw_line(index_seq: u64, fs: Option<u64>, logical: &str) -> Vec<u8> {
    let mut seq = json!(index_seq);
    let mut ms = json!(1);
    let (body, padding) = match serde_json::from_str::<Value>(logical) {
        Ok(Value::Object(mut fields)) => {
            if let Some(s) = fields.shift_remove("seq") {
                seq = s;
            }
            if let Some(timestamp) = fields.shift_remove("timestamp_ms") {
                ms = timestamp;
            }
            (
                Value::Object(fields).to_string(),
                &logical[logical.trim_end_matches(' ').len()..],
            )
        }
        _ => (logical.to_owned(), ""),
    };
    let header = match fs {
        Some(fs) => format!(r#"{{"k":"c","s":{seq},"fs":{fs}"#),
        None => format!(r#"{{"k":"f","s":{seq}"#),
    };
    format!("{header},\"ms\":{ms},\"d\":{body}{padding}}}\n").into_bytes()
}
