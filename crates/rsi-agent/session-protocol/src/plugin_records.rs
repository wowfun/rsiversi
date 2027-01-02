//! Built-in multi-producer CAS envelope (`rsi.plugin-records`) for plugin-owned Session records.

use crate::{
    DomainIdentity, DomainRequestId, DomainRevision, DomainSnapshot, DomainStateValue,
    PluginProducerId, ReferenceCollector, Result, SessionError, SessionId, compact_json_len,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Built-in multi-producer plugin records domain identity.
pub const PLUGIN_RECORDS_DOMAIN: &str = "rsi.plugin-records";
/// Mechanical codec version of [`PluginRecords`].
pub const PLUGIN_RECORDS_VERSION: u32 = 1;
/// Maximum distinct [`PluginProducerId`] entries in one Session.
pub const MAXIMUM_PLUGIN_PRODUCERS: usize = 16;
/// Maximum CAS segment bytes owned by a single producer in one Session (`16 MiB`).
pub const MAXIMUM_PRODUCER_PLUGIN_RECORD_BYTES: usize = 16 * 1024 * 1024;
/// Maximum aggregate CAS segment bytes across all producers in one Session (`64 MiB`).
pub const MAXIMUM_SESSION_PLUGIN_RECORD_BYTES: usize = 64 * 1024 * 1024;
/// Maximum encoded JSON bytes in a single producer's optional recovery checkpoint (`16 KiB`).
pub const MAXIMUM_PLUGIN_CHECKPOINT_BYTES: usize = 16 * 1024;
/// Packing target for ordinary plugin record segments (`256 KiB`).
pub const PLUGIN_RECORD_SEGMENT_TARGET_BYTES: usize = 256 * 1024;
/// Maximum individual records in one CAS segment.
pub const MAXIMUM_PLUGIN_SEGMENT_RECORDS: u64 = 4096;
/// Maximum segments across all producers in one Session.
pub const MAXIMUM_PLUGIN_RECORD_SEGMENTS: usize = 256;
/// Maximum records per producer in one Session.
pub const MAXIMUM_PRODUCER_PLUGIN_RECORDS: u64 = 100_000;
/// Maximum encoded bytes in one individual [`PluginRecord`].
pub const MAXIMUM_SINGLE_PLUGIN_RECORD_BYTES: usize = 1024 * 1024;
/// Maximum records in a single append call.
pub const MAXIMUM_APPEND_PLUGIN_RECORDS: usize = 512;

/// One plugin-owned event anchored to the Session's native Fact sequence.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PluginRecord {
    /// Non-decreasing native Fact sequence at or before commit (`0` before the first Turn).
    pub fact_anchor: u64,
    /// Producer-namespaced record kind (e.g. `"action-cards/decision"`, `"feedback/record"`).
    pub kind: String,
    /// Bounded structured JSON payload without implicit Agent CAS/Session edges.
    #[cfg_attr(any(test, feature = "schema"), schemars(with = "serde_json::Value"))]
    pub payload: serde_json::Value,
}

impl PluginRecord {
    /// Validates kind identifier, JSON structure, and per-record byte ceiling.
    pub fn validate(&self) -> std::result::Result<(), String> {
        if self.kind.is_empty()
            || self.kind.len() > 128
            || self.kind.starts_with('/')
            || self.kind.ends_with('/')
            || self.kind.contains("//")
            || !self
                .kind
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':' | b'/'))
        {
            return Err("plugin record kind must be 1..=128 ASCII [A-Za-z0-9._:-/] bytes without empty segments".into());
        }
        rsi_ai_protocol::validate_json_structure(&self.payload).map_err(|e| e.to_string())?;
        let encoded = compact_json_len(self).map_err(|e| e.to_string())?;
        if encoded > MAXIMUM_SINGLE_PLUGIN_RECORD_BYTES {
            return Err("plugin record exceeds 1 MiB limit".into());
        }
        Ok(())
    }
}

/// Decodes and validates a CAS segment against its [`PluginRecordSegment`] descriptor.
pub fn decode_plugin_record_segment(
    descriptor: &PluginRecordSegment,
    bytes: &[u8],
) -> std::result::Result<Vec<PluginRecord>, String> {
    if bytes.len() as u64 != descriptor.byte_len {
        return Err("plugin record segment byte length mismatch".into());
    }
    let actual_sha = hex::encode(rsi_counters::observe!(Hashing, Sha256::digest(bytes)));
    if actual_sha != descriptor.sha256 {
        return Err("plugin record segment SHA-256 mismatch".into());
    }
    rsi_counters::observe!(Serialization);
    let records: Vec<PluginRecord> = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if records.len() as u64 != descriptor.count || records.is_empty() {
        return Err("plugin record segment count mismatch".into());
    }
    let mut prev = descriptor.first_fact_anchor;
    for (idx, record) in records.iter().enumerate() {
        record.validate()?;
        if idx == 0 && record.fact_anchor != descriptor.first_fact_anchor {
            return Err("plugin record segment first_fact_anchor mismatch".into());
        }
        if record.fact_anchor < prev {
            return Err("plugin record segment anchors are not monotone".into());
        }
        prev = record.fact_anchor;
    }
    if prev != descriptor.last_fact_anchor {
        return Err("plugin record segment last_fact_anchor mismatch".into());
    }
    Ok(records)
}

/// Immutable CAS segment metadata for one producer's contiguous record range.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PluginRecordSegment {
    /// First zero-based record index in this producer's stream.
    pub first: u64,
    /// Non-zero record count (`1..=4096`).
    pub count: u64,
    /// `fact_anchor` of the first record in this segment.
    pub first_fact_anchor: u64,
    /// `fact_anchor` of the last record in this segment (`>= first_fact_anchor`).
    pub last_fact_anchor: u64,
    /// Lowercase SHA-256 digest of the canonical CAS bytes.
    pub sha256: String,
    /// Exact byte length of the canonical CAS object.
    pub byte_len: u64,
}

/// Per-producer state inside [`PluginRecords`].
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ProducerPluginRecords {
    /// Ordered contiguous CAS segments for this producer.
    pub segments: Vec<PluginRecordSegment>,
    /// Explicit referenced `SessionId` edges retained for Store GC and `session/purge`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<SessionId>,
    /// Optional recovery checkpoint (`<= 16 KiB` encoded JSON).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<DomainStateValue>,
}

impl ProducerPluginRecords {
    /// Total record count across all segments of this producer.
    #[must_use]
    pub fn record_count(&self) -> u64 {
        self.segments
            .last()
            .map_or(0, |seg| seg.first.saturating_add(seg.count))
    }

    /// Total CAS segment bytes owned by this producer.
    #[must_use]
    pub fn total_bytes(&self) -> u64 {
        self.segments
            .iter()
            .fold(0_u64, |acc, seg| acc.saturating_add(seg.byte_len))
    }
}

/// Built-in multi-producer CAS-backed domain state (`rsi.plugin-records` v1).
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PluginRecords {
    /// Sorted map of producer journals (`<= 16` producers).
    pub producers: BTreeMap<PluginProducerId, ProducerPluginRecords>,
}

impl PluginRecords {
    /// Validates producer count, per-producer `16 MiB` / `16 KiB` bounds, session-wide `64 MiB`
    /// bound, contiguous indices, monotone `fact_anchor` ranges, and explicit references.
    pub fn validate(&self) -> std::result::Result<(), String> {
        self.check_references(None)
    }

    /// Validates the envelope and optionally emits all CAS and Session roots.
    pub fn check_references(
        &self,
        mut output: Option<&mut ReferenceCollector>,
    ) -> std::result::Result<(), String> {
        if self.producers.len() > MAXIMUM_PLUGIN_PRODUCERS {
            return Err("plugin-records exceeds 16 producers".into());
        }
        let mut total_bytes = 0_u64;
        let mut total_segments = 0_usize;
        let mut total_sessions = 0_usize;

        for state in self.producers.values() {
            if let Some(checkpoint) = &state.checkpoint
                && checkpoint.encoded_len() > MAXIMUM_PLUGIN_CHECKPOINT_BYTES
            {
                return Err("plugin-records producer checkpoint exceeds 16 KiB".into());
            }
            total_sessions += state.sessions.len();
            if total_sessions > 64 {
                return Err("plugin-records Session reference count exceeds 64".into());
            }
            ReferenceCollector::check_sessions(
                &state.sessions,
                output.as_deref_mut(),
                "duplicate Session reference in plugin-records producer",
            )?;
            total_segments += state.segments.len();
            if total_segments > MAXIMUM_PLUGIN_RECORD_SEGMENTS {
                return Err("plugin-records total segment count exceeds 256".into());
            }
            let mut cursor = 0_u64;
            let mut prev_anchor = 0_u64;
            let mut producer_bytes = 0_u64;
            for seg in &state.segments {
                if seg.first != cursor
                    || seg.count == 0
                    || seg.count > MAXIMUM_PLUGIN_SEGMENT_RECORDS
                    || (seg.byte_len > PLUGIN_RECORD_SEGMENT_TARGET_BYTES as u64 && seg.count != 1)
                    || seg.first_fact_anchor > seg.last_fact_anchor
                    || seg.first_fact_anchor < prev_anchor
                {
                    return Err(
                        "plugin-records segment has invalid range, size or anchor order".into(),
                    );
                }
                // The segment and per-segment record limits bound the cursor.
                cursor += seg.count;
                if cursor > MAXIMUM_PRODUCER_PLUGIN_RECORDS {
                    return Err("plugin-records producer record limit exceeded".into());
                }
                prev_anchor = seg.last_fact_anchor;
                ReferenceCollector::check_cas(&seg.sha256, seg.byte_len, output.as_deref_mut())?;
                producer_bytes += seg.byte_len;
                if producer_bytes > MAXIMUM_PRODUCER_PLUGIN_RECORD_BYTES as u64 {
                    return Err("plugin-records producer exceeds 16 MiB limit".into());
                }
            }
            total_bytes += producer_bytes;
            if total_bytes > MAXIMUM_SESSION_PLUGIN_RECORD_BYTES as u64 {
                return Err("plugin-records session exceeds 64 MiB limit".into());
            }
        }
        Ok(())
    }

    /// Encodes this validated state and its reference edges into a canonical [`DomainSnapshot`].
    pub fn to_snapshot(&self) -> Result<DomainSnapshot> {
        let mut references = ReferenceCollector::default();
        self.check_references(Some(&mut references))
            .map_err(SessionError::Invalid)?;
        let state = DomainStateValue::encode(self)?;
        Ok(DomainSnapshot::new(DomainIdentity::PLUGIN_RECORDS, state).with_references(references))
    }

    /// Decodes the producers and verifies their bounds and declared reference edges.
    pub fn from_snapshot(snapshot: &DomainSnapshot) -> Result<Self> {
        if snapshot.identity() != &DomainIdentity::PLUGIN_RECORDS {
            return Err(SessionError::Invalid(
                "unexpected domain identity for plugin-records".into(),
            ));
        }
        let decoded = Self::deserialize(snapshot.state().value())
            .map_err(|e| SessionError::Invalid(e.to_string()))?;
        let mut references = ReferenceCollector::default();
        decoded
            .check_references(Some(&mut references))
            .map_err(SessionError::Invalid)?;
        if &references != snapshot.references() {
            return Err(SessionError::Invalid(
                "canonical references differ from built-in plugin-records definition".into(),
            ));
        }
        Ok(decoded)
    }
}

/// Request to append CAS-backed records and/or update checkpoint for one [`PluginProducerId`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AppendPluginRecordsRequest {
    /// Caller-supplied idempotency identity recorded in `domain_requests`.
    pub request_id: DomainRequestId,
    /// Owning producer identity.
    pub producer: PluginProducerId,
    /// Optional optimistic concurrency check against current `rsi.plugin-records` revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<DomainRevision>,
    /// Ordered records to append (may be empty if updating `checkpoint` or `sessions` only).
    #[serde(default)]
    pub records: Vec<PluginRecord>,
    /// Additional `SessionId` edges to retain for this producer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<SessionId>,
    /// Optional replacement recovery checkpoint (`<= 16 KiB`), or `None` to keep existing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<DomainStateValue>,
}

/// Packed encoded CAS segment buffer produced in a single serialization pass.
#[derive(Debug)]
pub struct PackedPluginRecordSegment {
    /// Non-zero record count (`1..=4096`).
    pub count: u64,
    /// `fact_anchor` of the first record in this segment.
    pub first_fact_anchor: u64,
    /// `fact_anchor` of the last record in this segment.
    pub last_fact_anchor: u64,
    /// Canonical UTF-8 JSON array bytes.
    pub bytes: Vec<u8>,
    /// Lowercase SHA-256 hex digest of `bytes`.
    pub sha256: String,
}

fn flush_packed_segment(
    segments: &mut Vec<PackedPluginRecordSegment>,
    buf: &mut Vec<u8>,
    count: &mut u64,
    first_fa: u64,
    last_fa: u64,
) -> std::result::Result<(), String> {
    if *count == 0 {
        return Ok(());
    }
    buf.push(b']');
    if buf.len() > MAXIMUM_PRODUCER_PLUGIN_RECORD_BYTES {
        return Err("plugin record segment exceeds producer byte limit".into());
    }
    if buf.len() > PLUGIN_RECORD_SEGMENT_TARGET_BYTES && *count != 1 {
        return Err("multi-record plugin segment exceeds 256 KiB packing target".into());
    }
    let finished = std::mem::take(buf);
    let sha256 = hex::encode(rsi_counters::observe!(Hashing, Sha256::digest(&finished)));
    segments.push(PackedPluginRecordSegment {
        count: *count,
        first_fact_anchor: first_fa,
        last_fact_anchor: last_fa,
        bytes: finished,
        sha256,
    });
    *count = 0;
    Ok(())
}

/// Packs a borrowed validated slice of [`PluginRecord`] items into canonical CAS segment buffers
/// in a single serialization pass without cloning records.
pub fn pack_plugin_record_segments(
    records: &[PluginRecord],
) -> std::result::Result<Vec<PackedPluginRecordSegment>, String> {
    if records.is_empty() {
        return Ok(Vec::new());
    }
    let mut segments: Vec<PackedPluginRecordSegment> = Vec::new();
    let mut current_bytes: Vec<u8> = Vec::new();
    let mut current_count = 0_u64;
    let mut first_fa = 0_u64;
    let mut last_fa = 0_u64;

    for (idx, record) in records.iter().enumerate() {
        record.validate()?;
        if idx > 0 && record.fact_anchor < last_fa {
            return Err("plugin record fact_anchor must be non-decreasing".into());
        }
        let item_start = if current_count == 0 {
            current_bytes.push(b'[');
            1
        } else {
            current_bytes.push(b',');
            current_bytes.len()
        };
        rsi_counters::observe!(Serialization);
        serde_json::to_writer(&mut current_bytes, record).map_err(|e| e.to_string())?;
        let item_len = current_bytes.len() - item_start;
        if current_count == 0 {
            first_fa = record.fact_anchor;
            last_fa = record.fact_anchor;
            current_count = 1;
            if current_bytes.len() + 1 > PLUGIN_RECORD_SEGMENT_TARGET_BYTES {
                flush_packed_segment(
                    &mut segments,
                    &mut current_bytes,
                    &mut current_count,
                    first_fa,
                    last_fa,
                )?;
            }
            continue;
        }
        if current_bytes.len() + 1 > PLUGIN_RECORD_SEGMENT_TARGET_BYTES
            || current_count >= MAXIMUM_PLUGIN_SEGMENT_RECORDS
        {
            // Move the already-serialized item into the start of the next segment without re-serializing!
            let item_only = current_bytes.split_off(item_start);
            current_bytes.pop(); // remove `,`
            flush_packed_segment(
                &mut segments,
                &mut current_bytes,
                &mut current_count,
                first_fa,
                last_fa,
            )?;
            current_bytes.reserve(item_len + 2);
            current_bytes.push(b'[');
            current_bytes.extend_from_slice(&item_only);
            first_fa = record.fact_anchor;
            last_fa = record.fact_anchor;
            current_count = 1;
            if current_bytes.len() + 1 > PLUGIN_RECORD_SEGMENT_TARGET_BYTES {
                flush_packed_segment(
                    &mut segments,
                    &mut current_bytes,
                    &mut current_count,
                    first_fa,
                    last_fa,
                )?;
            }
        } else {
            last_fa = record.fact_anchor;
            current_count += 1;
        }
    }
    flush_packed_segment(
        &mut segments,
        &mut current_bytes,
        &mut current_count,
        first_fa,
        last_fa,
    )?;
    Ok(segments)
}

impl AppendPluginRecordsRequest {
    /// Computes the canonical SHA-256 hex digest of this append request's semantic payload.
    pub fn request_sha256(&self) -> Result<String> {
        use rsi_meta_contract::SortedJson;

        // Declaration order is part of the v1 digest. Absent options encode as null.
        #[derive(Serialize)]
        struct Payload<'a> {
            checkpoint: Option<SortedJson<'a>>,
            expected_revision: Option<DomainRevision>,
            producer: &'a PluginProducerId,
            #[serde(serialize_with = "records")]
            records: &'a [PluginRecord],
            sessions: &'a [SessionId],
        }
        fn records<S: serde::Serializer>(
            items: &[PluginRecord],
            serializer: S,
        ) -> std::result::Result<S::Ok, S::Error> {
            #[derive(Serialize)]
            struct Record<'a> {
                fact_anchor: u64,
                kind: &'a str,
                payload: SortedJson<'a>,
            }
            serializer.collect_seq(items.iter().map(|item| Record {
                fact_anchor: item.fact_anchor,
                kind: &item.kind,
                payload: SortedJson(&item.payload),
            }))
        }
        let payload = Payload {
            checkpoint: self.checkpoint.as_ref().map(|cp| SortedJson(cp.value())),
            expected_revision: self.expected_revision,
            producer: &self.producer,
            records: &self.records,
            sessions: &self.sessions,
        };
        rsi_counters::observe!(Hashing);
        let mut hasher = Sha256::new();
        hasher.update(b"rsi-plugin-records-append-v1\0");
        rsi_counters::observe!(Serialization);
        serde_json::to_writer(&mut hasher, &payload)
            .map_err(|e| SessionError::Encoding(e.to_string()))?;
        Ok(hex::encode(hasher.finalize()))
    }

    /// Validates structural bounds before Session or Store admission.
    pub fn validate(&self) -> Result<()> {
        if self.records.is_empty() && self.sessions.is_empty() && self.checkpoint.is_none() {
            return Err(SessionError::Invalid(
                "plugin-records append must supply records, sessions or a checkpoint".into(),
            ));
        }
        if self.records.len() > MAXIMUM_APPEND_PLUGIN_RECORDS {
            return Err(SessionError::Invalid(
                "plugin-records append exceeds 512 records per call".into(),
            ));
        }
        if self.sessions.len() > 64 {
            return Err(SessionError::Invalid(
                "plugin-records append exceeds 64 session references".into(),
            ));
        }
        if let Some(cp) = &self.checkpoint
            && cp.encoded_len() > MAXIMUM_PLUGIN_CHECKPOINT_BYTES
        {
            return Err(SessionError::Invalid(
                "plugin-records checkpoint exceeds 16 KiB".into(),
            ));
        }
        let mut prev_anchor = 0_u64;
        for (idx, record) in self.records.iter().enumerate() {
            record.validate().map_err(SessionError::Invalid)?;
            if idx > 0 && record.fact_anchor < prev_anchor {
                return Err(SessionError::Invalid(
                    "plugin-records append anchors must be non-decreasing".into(),
                ));
            }
            prev_anchor = record.fact_anchor;
        }
        Ok(())
    }
}

/// Snapshot of `rsi.plugin-records` and its durable coordinates.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PluginRecordsView {
    /// Current domain revision, or its first publication revision for a prepared
    /// draft. Zero denotes an absent domain.
    pub revision: DomainRevision,
    /// Durable Fact sequence of the Session at this read cut.
    pub durable_fact_seq: u64,
    /// Decoded multi-producer segment index and checkpoints.
    pub state: PluginRecords,
}

impl PluginRecordsView {
    /// Revalidates structural bounds on a decoded wire view.
    pub fn validate(&self) -> Result<()> {
        self.state.validate().map_err(SessionError::Invalid)?;
        if self.revision.get() == 0 && !self.state.producers.is_empty() {
            return Err(SessionError::Invalid(
                "revision zero plugin-records view must be empty".into(),
            ));
        }
        Ok(())
    }
}

/// Outcome of [`AppendPluginRecordsRequest`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum PluginRecordsAppendOutcome {
    /// Records were durably committed (or replayed from an identical `request_id`).
    Committed {
        /// Canonical control sequence of the `DomainStateCommitted` record.
        control_seq: u64,
        /// Resulting canonical view.
        view: PluginRecordsView,
    },
    /// `expected_revision` did not match the current head; no mutation was applied.
    Conflict {
        /// Current canonical view for caller reconciliation.
        view: PluginRecordsView,
    },
}

impl PluginRecordsAppendOutcome {
    /// Revalidates a wire reply.
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Committed { control_seq, view } => {
                if *control_seq == 0 || view.revision.get() == 0 {
                    return Err(SessionError::Invalid(
                        "committed plugin-records outcome requires nonzero control and revision"
                            .into(),
                    ));
                }
                view.validate()
            }
            Self::Conflict { view } => view.validate(),
        }
    }
}

/// Read request for one immutable CAS segment of a producer.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PluginRecordSegmentRequest {
    /// Producer identity.
    pub producer: PluginProducerId,
    /// Exact `first` offset of the target segment in `ProducerPluginRecords::segments`.
    pub first: u64,
}

/// Verified decoded records for one producer segment.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PluginRecordSegmentPage {
    /// Echoed producer identity.
    pub producer: PluginProducerId,
    /// Exact segment descriptor.
    pub segment: PluginRecordSegment,
    /// Verified records decoded from Agent CAS.
    pub records: Vec<PluginRecord>,
}

impl PluginRecordSegmentPage {
    /// Validates segment consistency on the client.
    pub fn validate_for(&self, request: &PluginRecordSegmentRequest) -> Result<()> {
        if self.producer != request.producer
            || self.segment.first != request.first
            || self.records.len() as u64 != self.segment.count
            || self.records.is_empty()
        {
            return Err(SessionError::Invalid(
                "plugin-records segment reply mismatch".into(),
            ));
        }
        let mut prev = self.segment.first_fact_anchor;
        for (idx, record) in self.records.iter().enumerate() {
            record.validate().map_err(SessionError::Invalid)?;
            if idx == 0 && record.fact_anchor != self.segment.first_fact_anchor {
                return Err(SessionError::Invalid(
                    "plugin-records segment first anchor mismatch".into(),
                ));
            }
            if record.fact_anchor < prev {
                return Err(SessionError::Invalid(
                    "plugin-records segment anchors not monotone".into(),
                ));
            }
            prev = record.fact_anchor;
        }
        if prev != self.segment.last_fact_anchor {
            return Err(SessionError::Invalid(
                "plugin-records segment last anchor mismatch".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_identity_matches_sorted_json_without_changing_segment_order() {
        use serde_json::json;
        let mut request = AppendPluginRecordsRequest {
            producer: PluginProducerId::new("counter").unwrap(),
            request_id: DomainRequestId::new("one").unwrap(),
            records: vec![
                PluginRecord {
                    fact_anchor: 1,
                    kind: "app/tick".into(),
                    payload: json!({"z":[{"b":false,"a":"新\n"},1.5],"d":null,"a":true}),
                },
                PluginRecord {
                    fact_anchor: 2,
                    kind: "app/tock".into(),
                    payload: json!([null, -2]),
                },
            ],
            sessions: vec![SessionId::new("other").unwrap()],
            expected_revision: None,
            checkpoint: None,
        };
        let check = |request: &AppendPluginRecordsRequest| {
            let mut expected = json!({
                "producer":request.producer,
                "expected_revision":request.expected_revision,
                "records":request.records,
                "sessions":request.sessions,
                "checkpoint":request.checkpoint,
            });
            expected.sort_all_objects();
            let mut digest = Sha256::new();
            digest.update(b"rsi-plugin-records-append-v1\0");
            digest.update(serde_json::to_vec(&expected).unwrap());
            let original = serde_json::to_vec(&request.records).unwrap();
            let key = request.request_sha256().unwrap();
            assert_eq!(key, hex::encode(digest.finalize()));
            assert_eq!(original, serde_json::to_vec(&request.records).unwrap());
            key
        };
        let plain = check(&request);
        request.request_id = DomainRequestId::new("two").unwrap();
        assert_eq!(plain, check(&request));
        request.expected_revision = Some(DomainRevision::new(u64::MAX));
        request.checkpoint =
            Some(DomainStateValue::new(json!({"z":1,"a":[{"y":[],"a":null}]})).unwrap());
        let complete = check(&request);
        assert_ne!(plain, complete);
        request.records[0].payload["z"]
            .as_array_mut()
            .unwrap()
            .reverse();
        assert_ne!(complete, check(&request));
    }

    #[test]
    fn the_builtin_snapshot_requires_the_exact_journal_identity() {
        let snapshot = PluginRecords::default().to_snapshot().unwrap();
        assert_eq!(
            snapshot.identity(),
            &DomainIdentity::new("rsi.plugin-records", 1).unwrap()
        );
        for identity in [
            DomainIdentity::AUTO_REVIEW,
            DomainIdentity::new(PLUGIN_RECORDS_DOMAIN, PLUGIN_RECORDS_VERSION + 1).unwrap(),
        ] {
            let other = DomainSnapshot::new(identity, snapshot.state().clone());
            assert!(PluginRecords::from_snapshot(&other).is_err());
        }
    }

    #[test]
    fn producer_limits_and_malformed_roots_apply_with_and_without_collection() {
        let id = PluginProducerId::new("app").unwrap();
        let mut state = PluginRecords::default();
        let reject = |value: &PluginRecords| {
            assert_eq!(
                value.validate().unwrap_err(),
                value
                    .check_references(Some(&mut ReferenceCollector::default()))
                    .unwrap_err()
            );
        };
        let producer = state.producers.entry(id.clone()).or_default();
        producer.sessions = vec![SessionId::new("session").unwrap(); 65];
        reject(&state);
        state.producers.get_mut(&id).unwrap().sessions.truncate(2);
        reject(&state);
        let producer = state.producers.get_mut(&id).unwrap();
        producer.sessions.truncate(1);
        producer.segments.push(PluginRecordSegment {
            first: 0,
            count: 1,
            first_fact_anchor: 0,
            last_fact_anchor: 0,
            sha256: "A".repeat(64),
            byte_len: 1,
        });
        reject(&state);
        state.producers.get_mut(&id).unwrap().segments[0].sha256 = "a".repeat(64);
        for len in [0, u64::MAX] {
            state.producers.get_mut(&id).unwrap().segments[0].byte_len = len;
            reject(&state);
        }
    }

    #[test]
    fn enforces_16_producers_16mib_per_producer_64mib_total_and_16kib_checkpoint() {
        let mut state = PluginRecords::default();
        let sha = "a".repeat(64);
        for i in 0..MAXIMUM_PLUGIN_PRODUCERS {
            let pid = PluginProducerId::new(format!("producer-{i}")).unwrap();
            state.producers.insert(
                pid,
                ProducerPluginRecords {
                    segments: vec![PluginRecordSegment {
                        first: 0,
                        count: 1,
                        first_fact_anchor: 0,
                        last_fact_anchor: 2,
                        sha256: sha.clone(),
                        byte_len: 1024,
                    }],
                    sessions: vec![SessionId::new("shared").unwrap()],
                    checkpoint: Some(
                        DomainStateValue::new(serde_json::json!({"cursor": i})).unwrap(),
                    ),
                },
            );
        }
        state.validate().unwrap();

        let snapshot = state.to_snapshot().unwrap();
        assert_eq!(snapshot.references().iter().len(), 2);
        assert_eq!(PluginRecords::from_snapshot(&snapshot).unwrap(), state);
        let missing_edges = snapshot.with_references(ReferenceCollector::default());
        assert!(PluginRecords::from_snapshot(&missing_edges).is_err());

        // 17th producer rejected
        let extra = PluginProducerId::new("producer-extra").unwrap();
        state
            .producers
            .insert(extra.clone(), ProducerPluginRecords::default());
        assert!(state.validate().is_err());
        state.producers.remove(&extra);

        // > 16 KiB checkpoint rejected
        let first_pid = PluginProducerId::new("producer-0").unwrap();
        state.producers.get_mut(&first_pid).unwrap().checkpoint =
            Some(DomainStateValue::new(serde_json::json!("x".repeat(17 * 1024))).unwrap());
        assert!(state.validate().is_err());
        state.producers.get_mut(&first_pid).unwrap().checkpoint = None;

        // > 16 MiB single producer rejected
        state.producers.get_mut(&first_pid).unwrap().segments[0].byte_len =
            (MAXIMUM_PRODUCER_PLUGIN_RECORD_BYTES as u64) + 1;
        assert!(state.validate().is_err());

        // 5 producers * 14 MiB = 70 MiB > 64 MiB session ceiling rejected
        for i in 0..5 {
            let pid = PluginProducerId::new(format!("producer-{i}")).unwrap();
            state.producers.get_mut(&pid).unwrap().segments[0].byte_len = 14 * 1024 * 1024;
        }
        assert!(state.validate().is_err());
    }
}
