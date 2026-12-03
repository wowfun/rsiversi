use crate::StorageError;

/// Raw byte and record count accounting for one storage domain, initially empty (`0` bytes).
///
/// Entry sizes come from [`crate::Address::raw_entry_bytes`]
/// (`table.len() + key.len() + value.encoded_len()`), without synthetic JSON
/// object braces, commas, or key-escaping passes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DomainRecordAccounting {
    records: usize,
    bytes: usize,
}

impl DomainRecordAccounting {
    /// Restores domain accounting metadata after checking zero/nonzero consistency.
    ///
    /// Empty domains must have zero bytes; nonempty domains require at least one
    /// byte per stored value (`bytes >= records`).
    pub fn from_parts(records: usize, bytes: usize) -> Result<Self, StorageError> {
        if (records == 0 && bytes != 0) || bytes < records {
            return Err(StorageError::Corrupt(format!(
                "invalid domain record accounting: {records} records in {bytes} bytes"
            )));
        }
        Ok(Self { records, bytes })
    }

    /// Number of records in the domain.
    pub const fn records(self) -> usize {
        self.records
    }

    /// Aggregate raw entry bytes (`table.len() + key.len() + value.encoded_len()`).
    pub const fn bytes(self) -> usize {
        self.bytes
    }

    /// Projects insertion (`previous = None`) or replacement of one entry.
    pub fn with_entry(self, previous: Option<usize>, next: usize) -> Result<Self, StorageError> {
        let (records, base) = if let Some(previous) = previous {
            if self.records == 0 {
                return Err(size_error());
            }
            (self.records, self.bytes.checked_sub(previous))
        } else {
            (
                self.records.checked_add(1).ok_or_else(size_error)?,
                Some(self.bytes),
            )
        };
        let bytes = base
            .and_then(|bytes| bytes.checked_add(next))
            .ok_or_else(size_error)?;
        if bytes < records {
            return Err(size_error());
        }
        Ok(Self { records, bytes })
    }

    /// Projects removal of one existing entry.
    pub fn without_entry(self, previous: usize) -> Result<Self, StorageError> {
        let records = self.records.checked_sub(1).ok_or_else(size_error)?;
        let bytes = self.bytes.checked_sub(previous).ok_or_else(size_error)?;
        if (records == 0 && bytes != 0) || bytes < records {
            return Err(size_error());
        }
        Ok(Self { records, bytes })
    }
}

/// Exact compact JSON size of a record object, initially `{}`.
///
/// Entry sizes come from [`encoded_entry_bytes`]. Replacements and removals must
/// supply the cached size of the actual previous entry. Projections do not
/// validate domain limits or reserve capacity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecordObjectSize {
    records: usize,
    bytes: usize,
}

impl Default for RecordObjectSize {
    fn default() -> Self {
        Self {
            records: 0,
            bytes: 2,
        }
    }
}

impl RecordObjectSize {
    /// Restores accounting metadata after checking its minimum compact-object shape.
    ///
    /// Empty objects require two bytes; nonempty objects require at least
    /// `5 * records + 1`. This is neither a row checksum nor an upper byte bound.
    /// Callers must validate durable rows and their own count/byte limits separately.
    pub fn from_parts(records: usize, bytes: usize) -> Result<Self, StorageError> {
        let minimum = if records == 0 {
            Some(2)
        } else {
            records
                .checked_mul(5)
                .and_then(|bytes| bytes.checked_add(1))
        };
        if minimum.is_none_or(|minimum| bytes < minimum) || (records == 0 && bytes != 2) {
            return Err(StorageError::Corrupt(format!(
                "invalid record object geometry: {records} records in {bytes} bytes"
            )));
        }
        Ok(Self { records, bytes })
    }
    /// Number of records in the object.
    pub const fn records(self) -> usize {
        self.records
    }

    /// Encoded bytes, including braces and separators.
    pub const fn bytes(self) -> usize {
        self.bytes
    }

    /// Projects insertion (`previous = None`) or replacement of one entry.
    pub fn with_entry(self, previous: Option<usize>, next: usize) -> Result<Self, StorageError> {
        let (records, bytes) = if let Some(previous) = previous {
            if self.records == 0 {
                return Err(size_error());
            }
            (self.records, self.bytes.checked_sub(previous))
        } else {
            (
                self.records.checked_add(1).ok_or_else(size_error)?,
                self.bytes.checked_add(usize::from(self.records != 0)),
            )
        };
        Ok(Self {
            records,
            bytes: bytes
                .and_then(|bytes| bytes.checked_add(next))
                .ok_or_else(size_error)?,
        })
    }

    /// Projects removal of one existing entry.
    pub fn without_entry(self, previous: usize) -> Result<Self, StorageError> {
        let records = self.records.checked_sub(1).ok_or_else(size_error)?;
        Ok(Self {
            records,
            bytes: self
                .bytes
                .checked_sub(previous)
                .and_then(|bytes| bytes.checked_sub(usize::from(records != 0)))
                .ok_or_else(size_error)?,
        })
    }
}

/// Measures one compact JSON object's entry, excluding braces and commas.
///
/// `value_bytes` is the exact compact JSON length of the validated value.
pub fn encoded_entry_bytes(key: &str, value_bytes: usize) -> Result<usize, StorageError> {
    let mut writer = crate::BoundedWriter::new(std::io::sink(), usize::MAX);
    serde_json::to_writer(&mut writer, key)
        .map_err(|error| StorageError::InvalidInput(error.to_string()))?;
    let key_bytes = writer.written;
    key_bytes
        .checked_add(1)
        .and_then(|bytes| bytes.checked_add(value_bytes))
        .ok_or_else(size_error)
}

fn size_error() -> StorageError {
    StorageError::InvalidInput("record object byte count overflowed or underflowed".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    #[test]
    fn restored_metadata_checks_shape_without_imposing_a_backend_byte_limit() {
        for (records, bytes) in [(0, 2), (1, 6), (2, 11), (1, usize::MAX)] {
            let size = RecordObjectSize::from_parts(records, bytes).unwrap();
            assert_eq!((size.records(), size.bytes()), (records, bytes));
        }
        for (records, bytes) in [
            (0, 0),
            (0, 1),
            (0, 3),
            (1, 5),
            (2, 10),
            (usize::MAX, usize::MAX),
        ] {
            assert!(matches!(RecordObjectSize::from_parts(records, bytes),
                Err(StorageError::Corrupt(message)) if message.contains("record object geometry")));
        }
    }

    #[test]
    fn projections_match_json_through_insert_replace_and_delete() {
        let mut rows = BTreeMap::<String, Value>::new();
        let mut size = RecordObjectSize::default();
        let entry = |key: &str, value: &Value| {
            encoded_entry_bytes(key, serde_json::to_vec(value).unwrap().len()).unwrap()
        };
        let assert_exact = |size: RecordObjectSize, rows: &BTreeMap<String, Value>| {
            assert_eq!(size.records(), rows.len());
            assert_eq!(size.bytes(), serde_json::to_vec(rows).unwrap().len());
        };
        assert_exact(size, &rows);
        for (key, value) in [
            ("quote\"\\\n", json!({"nested": [true, null, "界"]})),
            ("界", json!(12345)),
            ("", json!([])),
            ("quote\"\\\n", json!("short")),
            ("界", json!({"longer": "\n\t\\\""})),
        ] {
            let previous = rows.get(key).map(|value| entry(key, value));
            size = size.with_entry(previous, entry(key, &value)).unwrap();
            rows.insert(key.into(), value);
            assert_exact(size, &rows);
        }
        for key in ["界", "", "quote\"\\\n"] {
            let value = rows.remove(key).unwrap();
            size = size.without_entry(entry(key, &value)).unwrap();
            assert_exact(size, &rows);
        }
        assert_eq!(size, RecordObjectSize::default());
    }

    #[test]
    fn arithmetic_failures_do_not_produce_a_projection() {
        let empty = RecordObjectSize::default();
        assert!(empty.with_entry(None, usize::MAX).is_err());
        assert!(empty.with_entry(Some(4), 4).is_err());
        assert!(empty.without_entry(4).is_err());
        let one = empty.with_entry(None, 4).unwrap();
        assert!(one.with_entry(Some(usize::MAX), 4).is_err());
        assert!(one.without_entry(usize::MAX).is_err());
        assert!(encoded_entry_bytes("key", usize::MAX).is_err());
    }

    #[test]
    fn domain_record_accounting_starts_at_zero_and_tracks_exact_raw_bytes() {
        let empty = DomainRecordAccounting::default();
        assert_eq!((empty.records(), empty.bytes()), (0, 0));
        assert_eq!(DomainRecordAccounting::from_parts(0, 0).unwrap(), empty);
        assert!(matches!(
            DomainRecordAccounting::from_parts(0, 2),
            Err(StorageError::Corrupt(_))
        ));
        assert!(matches!(
            DomainRecordAccounting::from_parts(1, 0),
            Err(StorageError::Corrupt(_))
        ));

        let s1 = empty.with_entry(None, 11).unwrap();
        assert_eq!((s1.records(), s1.bytes()), (1, 11));
        let s2 = s1.with_entry(None, 7).unwrap();
        assert_eq!((s2.records(), s2.bytes()), (2, 18));
        let replaced = s2.with_entry(Some(11), 20).unwrap();
        assert_eq!((replaced.records(), replaced.bytes()), (2, 27));
        let after_first_delete = replaced.without_entry(20).unwrap();
        assert_eq!(
            (after_first_delete.records(), after_first_delete.bytes()),
            (1, 7)
        );
        let back_to_empty = after_first_delete.without_entry(7).unwrap();
        assert_eq!(back_to_empty, empty);
        assert!(after_first_delete.without_entry(6).is_err());
        assert!(empty.without_entry(1).is_err());
        assert!(empty.with_entry(None, 0).is_err());
        assert!(s1.with_entry(None, usize::MAX).is_err());
    }
}
