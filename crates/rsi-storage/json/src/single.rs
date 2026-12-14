use super::{
    Address, BTreeMap, Deserialize, DomainRecordAccounting, EncodedValue, JSON_STORAGE_FORMAT,
    MAXIMUM_STORAGE_RECORDS, Mutation, Path, Serialize, StorageError, UnitOwner, UnitSnapshot,
    UnitState, check_size, corrupt, read_optional, sync_parent_directory,
};
use serde::{
    de::{SeqAccess, Visitor},
    ser::SerializeSeq,
};
use serde_json::value::RawValue;
use std::sync::atomic::Ordering;

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum Document<'a> {
    Dedicated {
        format: u32,
        unit: &'a str,
        version: u32,
        #[serde(serialize_with = "serialize_records")]
        records: &'a BTreeMap<Address, EncodedValue>,
    },
    Consolidated {
        format: u32,
        units: &'a super::consolidated::Units,
    },
}

#[derive(Debug)]
pub(super) struct File {
    path: std::path::PathBuf,
    pub(super) data: Contents,
}

#[derive(Debug, Serialize)]
pub(super) struct Contents {
    version: u32,
    #[serde(serialize_with = "serialize_records")]
    pub(super) records: BTreeMap<Address, EncodedValue>,
    #[serde(skip)]
    pub(super) size: DomainRecordAccounting,
}

pub(super) struct Undo {
    version: u32,
    size: DomainRecordAccounting,
    entries: Vec<Mutation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input<'a> {
    format: u32,
    unit: String,
    version: u32,
    #[serde(borrow)]
    records: Records<'a>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record<'a> {
    pub(super) address: Address,
    #[serde(borrow)]
    pub(super) value: &'a RawValue,
}
pub(super) struct Records<'a>(pub(super) Vec<Record<'a>>);
impl<'de: 'a, 'a> Deserialize<'de> for Records<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Bounded;
        impl<'de> Visitor<'de> for Bounded {
            type Value = Records<'de>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("bounded records")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut records = Vec::new();
                while let Some(record) = seq.next_element()? {
                    if records.len() == MAXIMUM_STORAGE_RECORDS {
                        return Err(serde::de::Error::custom("record count exceeds bound"));
                    }
                    records.push(record);
                }
                Ok(Records(records))
            }
        }
        d.deserialize_seq(Bounded)
    }
}
fn serialize_records<S: serde::Serializer>(
    records: &BTreeMap<Address, EncodedValue>,
    s: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Entry<'a> {
        address: &'a Address,
        value: &'a EncodedValue,
    }
    let mut seq = s.serialize_seq(Some(records.len()))?;
    for (address, value) in records {
        seq.serialize_element(&Entry { address, value })?;
    }
    seq.end()
}
pub(super) fn load(
    owner: &UnitOwner,
    path: &Path,
) -> Result<(UnitSnapshot, UnitState), StorageError> {
    let root = &owner.backend.root;
    let (snapshot, data) = if let Some(bytes) = read_optional(path, root.maximum_document_bytes)? {
        let input: Input<'_> = serde_json::from_slice(&bytes).map_err(corrupt)?;
        if input.format != JSON_STORAGE_FORMAT || input.unit != owner.descriptor.name() {
            return Err(corrupt("JSON unit format or identity mismatch"));
        }
        let data = Contents::decode(owner, input.version, input.records)?;
        // Opens and writes share the backend operation slot.
        if !root.single_documents_recovered.load(Ordering::Relaxed) {
            sync_parent_directory(&root.path)?;
            root.single_documents_recovered
                .store(true, Ordering::Relaxed);
        }
        (data.snapshot(), data)
    } else {
        (UnitSnapshot::default(), Contents::empty(owner))
    };
    let file = File {
        path: path.to_owned(),
        data,
    };
    Ok((
        snapshot,
        UnitState::Single(super::Arc::new(super::Mutex::new(file))),
    ))
}

impl Contents {
    pub(super) fn empty(owner: &UnitOwner) -> Self {
        Self {
            version: owner.descriptor.version(),
            records: BTreeMap::new(),
            size: DomainRecordAccounting::default(),
        }
    }

    pub(super) fn decode(
        owner: &UnitOwner,
        version: u32,
        records: Records<'_>,
    ) -> Result<Self, StorageError> {
        owner.descriptor.admit_version(version)?;
        let mut data = Self {
            version,
            ..Self::empty(owner)
        };
        for record in records.0 {
            owner
                .descriptor
                .admit_address(&record.address)
                .map_err(corrupt)?;
            let value = EncodedValue::copy_raw(record.value).map_err(corrupt)?;
            data.size = data
                .size
                .with_entry(None, record.address.raw_entry_bytes(value.encoded_len())?)
                .map_err(corrupt)?;
            check_size(data.size).map_err(corrupt)?;
            if data.records.insert(record.address, value).is_some() {
                return Err(corrupt("duplicate stored address"));
            }
        }
        Ok(data)
    }

    pub(super) fn reopen(&self, owner: &UnitOwner) -> Result<UnitSnapshot, StorageError> {
        owner.descriptor.admit_version(self.version)?;
        for address in self.records.keys() {
            owner.descriptor.admit_address(address).map_err(corrupt)?;
        }
        Ok(self.snapshot())
    }

    pub(super) fn snapshot(&self) -> UnitSnapshot {
        UnitSnapshot {
            version: Some(self.version),
            records: self.records.clone(),
            ..UnitSnapshot::default()
        }
    }

    pub(super) fn stage(
        &mut self,
        owner: &UnitOwner,
        mut changes: Vec<Mutation>,
    ) -> Result<Option<Undo>, StorageError> {
        let version = owner.descriptor.version();
        let mut next = self.size;
        let mut dirty = false;
        for change in &changes {
            let previous = self.records.get(&change.address);
            if !dirty
                && version == self.version
                && previous.map(EncodedValue::as_bytes)
                    == change.value.as_ref().map(EncodedValue::as_bytes)
            {
                continue;
            }
            let old = previous
                .map(|value| change.address.raw_entry_bytes(value.encoded_len()))
                .transpose()?;
            if let Some(value) = &change.value {
                next =
                    next.with_entry(old, change.address.raw_entry_bytes(value.encoded_len())?)?;
            } else if let Some(old) = old {
                next = next.without_entry(old)?;
            } else {
                continue;
            }
            dirty = true;
        }
        if !dirty {
            return Ok(None);
        }
        check_size(next)?;
        #[cfg(windows)]
        owner.backend.pin_root(true)?;
        // The admitted batch is also the undo log. Untouched records stay in place.
        for change in &mut changes {
            change.value = match change.value.take() {
                Some(value) => self.records.insert(change.address.clone(), value),
                None => self.records.remove(&change.address),
            };
        }
        Ok(Some(Undo {
            version: std::mem::replace(&mut self.version, version),
            size: std::mem::replace(&mut self.size, next),
            entries: changes,
        }))
    }

    pub(super) fn restore(&mut self, undo: Undo) {
        self.version = undo.version;
        self.size = undo.size;
        for change in undo.entries {
            if let Some(value) = change.value {
                self.records.insert(change.address, value);
            } else {
                self.records.remove(&change.address);
            }
        }
    }
}

impl File {
    pub(super) fn write(
        &mut self,
        owner: &UnitOwner,
        changes: Vec<Mutation>,
        persist: impl FnOnce(&Path, usize, &Document<'_>) -> Result<(), StorageError>,
    ) -> Result<(), StorageError> {
        let Some(undo) = self.data.stage(owner, changes)? else {
            return Ok(());
        };
        let result = persist(
            &self.path,
            owner.backend.root.maximum_document_bytes,
            &Document::Dedicated {
                format: JSON_STORAGE_FORMAT,
                unit: owner.descriptor.name(),
                version: self.data.version,
                records: &self.data.records,
            },
        );
        if result.is_err() {
            self.data.restore(undo);
        }
        result
    }
}
