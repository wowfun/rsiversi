use crate::{Error, RecordKind, Result};
use serde::Serialize;

pub(crate) const METADATA_BYTES: usize = 16 * 1024;
pub(crate) const MAX_SESSIONS: usize = 4096;
pub(crate) const PAGE_BYTES: usize = 256 * 1024;

/// Configurable quotas which can only tighten the product's maximum bounds.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Maximum observed bytes per conversation, including its metadata reservation.
    pub session_bytes: usize,
    /// Maximum observed bytes across the owner, including metadata reservations.
    pub owner_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            session_bytes: 64 * 1024 * 1024,
            owner_bytes: 1024 * 1024 * 1024,
        }
    }
}
impl Limits {
    pub(crate) fn validate(self) -> Result<()> {
        if self.session_bytes < METADATA_BYTES
            || self.session_bytes > Self::default().session_bytes
            || self.owner_bytes < 1024 * 1024
            || self.owner_bytes > Self::default().owner_bytes
            || self.session_bytes > self.owner_bytes
        {
            return Err(Error::Input);
        }
        Ok(())
    }
}

/// Nonempty, bounded observations ready for one atomic journal commit.
pub struct RecordBatch {
    pub(crate) records: Vec<(RecordKind, Vec<u8>)>,
    pub(crate) payload_bytes: usize,
}

impl std::fmt::Debug for RecordBatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecordBatch")
            .field("records", &self.records.len())
            .field("payload_bytes", &self.payload_bytes)
            .finish()
    }
}

impl RecordBatch {
    /// Encodes the first record. The canonical JSON must fit one frame.
    pub fn new(kind: RecordKind, value: &serde_json::Value) -> Result<Self> {
        Ok(Self::single(
            kind,
            encode(value, rsi_acp_protocol::MAX_FRAME_BYTES)?,
        ))
    }

    fn single(kind: RecordKind, bytes: Vec<u8>) -> Self {
        Self {
            payload_bytes: bytes.len(),
            records: vec![(kind, bytes)],
        }
    }

    /// Whether every subsequent record must start another batch.
    #[must_use]
    pub fn is_full(&self) -> bool {
        self.records.len() == 64 || self.payload_bytes == rsi_acp_protocol::MAX_FRAME_BYTES
    }

    /// Appends a record or returns it as the first record of the next batch.
    /// A split leaves the current batch unchanged.
    pub fn push_or_split(
        &mut self,
        kind: RecordKind,
        value: &serde_json::Value,
    ) -> Result<Option<Self>> {
        let bytes = encode(value, rsi_acp_protocol::MAX_FRAME_BYTES)?;
        if self.is_full() || self.payload_bytes + bytes.len() > rsi_acp_protocol::MAX_FRAME_BYTES {
            return Ok(Some(Self::single(kind, bytes)));
        }
        self.payload_bytes += bytes.len();
        self.records.push((kind, bytes));
        Ok(None)
    }
}

pub(crate) fn encode(value: &impl Serialize, limit: usize) -> Result<Vec<u8>> {
    struct Writer {
        bytes: Vec<u8>,
        limit: usize,
    }
    impl std::io::Write for Writer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
                return Err(std::io::ErrorKind::OutOfMemory.into());
            }
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = Writer {
        bytes: Vec::new(),
        limit,
    };
    serde_json::to_writer(&mut writer, value).map_err(|_| Error::Quota)?;
    Ok(writer.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_acp_protocol::MAX_FRAME_BYTES;
    use serde_json::json;

    #[test]
    fn batch_uses_canonical_json_and_keeps_the_first_record_after_a_byte_split() {
        let wire = br#"{"number":1e9,"text":"\u0001"}"#;
        let value: serde_json::Value = serde_json::from_slice(wire).unwrap();
        let canonical = serde_json::to_vec(&value).unwrap();
        assert!(canonical.len() > wire.len());
        let mut batch = RecordBatch::new(RecordKind::Update, &value).unwrap();
        assert_eq!(batch.records[0].1, canonical);
        let fill = json!("x".repeat(MAX_FRAME_BYTES - canonical.len() - 2));
        assert!(
            batch
                .push_or_split(RecordKind::Update, &fill)
                .unwrap()
                .is_none()
        );
        assert_eq!(batch.payload_bytes, MAX_FRAME_BYTES);
        let spill = batch
            .push_or_split(RecordKind::User, &value)
            .unwrap()
            .unwrap();
        assert_eq!(batch.records.len(), 2);
        assert_eq!(spill.payload_bytes, canonical.len());
        assert_eq!(spill.records, [(RecordKind::User, canonical)]);
        let oversized = json!("x".repeat(MAX_FRAME_BYTES - 1));
        assert!(matches!(
            batch.push_or_split(RecordKind::Update, &oversized),
            Err(Error::Quota)
        ));
        assert!(matches!(
            RecordBatch::new(RecordKind::Update, &oversized),
            Err(Error::Quota)
        ));
    }
}
