use super::{
    Address, BTreeMap, Deserialize, DomainRecordAccounting, EncodedValue, JSON_STORAGE_FORMAT,
    Mutation, Path, Serialize, StorageError, UnitOwner, UnitSnapshot, UnitState, check_size,
    corrupt, read_optional, single, sync_parent_directory,
};
use serde::ser::SerializeMap;
use serde_json::value::RawValue;
use std::sync::atomic::Ordering;

pub(super) const STORE_FILE_NAME: &str = "store.json";

#[derive(Debug, Default)]
pub(super) struct ConsolidatedStore {
    loaded: bool,
    units: BTreeMap<String, StoredUnit>,
}

#[derive(Debug)]
enum StoredUnit {
    Raw(Box<RawValue>),
    Parsed {
        version: u32,
        records: BTreeMap<Address, EncodedValue>,
        size: DomainRecordAccounting,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStoreEnvelope<'a> {
    format: u32,
    #[serde(borrow)]
    units: BTreeMap<String, &'a RawValue>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawUnitPayload<'a> {
    version: u32,
    #[serde(borrow)]
    records: single::Records<'a>,
}

#[derive(Serialize)]
struct ParsedUnitPayload<'a> {
    version: u32,
    #[serde(serialize_with = "single::serialize_records")]
    records: &'a BTreeMap<Address, EncodedValue>,
}

pub(super) struct ConsolidatedDocument<'a> {
    format: u32,
    units: &'a BTreeMap<String, StoredUnit>,
}

impl Serialize for ConsolidatedDocument<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        struct UnitsMap<'a>(&'a BTreeMap<String, StoredUnit>);
        impl Serialize for UnitsMap<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut map = serializer.serialize_map(Some(self.0.len()))?;
                for (name, unit) in self.0 {
                    match unit {
                        StoredUnit::Raw(raw) => map.serialize_entry(name, raw)?,
                        StoredUnit::Parsed {
                            version, records, ..
                        } => map.serialize_entry(
                            name,
                            &ParsedUnitPayload {
                                version: *version,
                                records,
                            },
                        )?,
                    }
                }
                map.end()
            }
        }
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("format", &self.format)?;
        map.serialize_entry("units", &UnitsMap(self.units))?;
        map.end()
    }
}

impl ConsolidatedStore {
    pub(super) fn ensure_loaded(&mut self, root: &super::JsonRoot) -> Result<(), StorageError> {
        if self.loaded {
            return Ok(());
        }
        let path = root.path.join(STORE_FILE_NAME);
        if let Some(bytes) = read_optional(&path, root.maximum_document_bytes)? {
            let envelope: RawStoreEnvelope<'_> = serde_json::from_slice(&bytes).map_err(corrupt)?;
            if envelope.format != JSON_STORAGE_FORMAT {
                return Err(corrupt("unsupported JSON storage format"));
            }
            for (name, raw) in envelope.units {
                self.units.insert(name, StoredUnit::Raw(raw.to_owned()));
            }
            if !root.single_documents_recovered.load(Ordering::Relaxed) {
                sync_parent_directory(&root.path)?;
                root.single_documents_recovered
                    .store(true, Ordering::Relaxed);
            }
        }
        self.loaded = true;
        Ok(())
    }

    pub(super) fn contains_unit(
        &mut self,
        root: &super::JsonRoot,
        name: &str,
    ) -> Result<bool, StorageError> {
        self.ensure_loaded(root)?;
        Ok(self.units.contains_key(name))
    }
}

pub(super) fn load(owner: &UnitOwner) -> Result<(UnitSnapshot, UnitState), StorageError> {
    let root = &owner.backend.root;
    let mut store = root
        .consolidated
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    store.ensure_loaded(root)?;
    let name = owner.descriptor.name();
    let mut snapshot = UnitSnapshot::default();
    if let Some(entry) = store.units.get(name) {
        match entry {
            StoredUnit::Raw(raw) => {
                let parsed: RawUnitPayload<'_> =
                    serde_json::from_str(raw.get()).map_err(corrupt)?;
                let parsed_version = parsed.version;
                owner.descriptor.admit_version(parsed_version)?;
                let mut size = DomainRecordAccounting::default();
                let mut records = BTreeMap::new();
                for record in parsed.records.0 {
                    owner
                        .descriptor
                        .admit_address(&record.address)
                        .map_err(corrupt)?;
                    let value = EncodedValue::copy_raw(record.value).map_err(corrupt)?;
                    size = size
                        .with_entry(None, record.address.raw_entry_bytes(value.encoded_len())?)
                        .map_err(corrupt)?;
                    check_size(size).map_err(corrupt)?;
                    if records.insert(record.address, value).is_some() {
                        return Err(corrupt("duplicate stored address"));
                    }
                }
                snapshot.version = Some(parsed_version);
                snapshot.records = records.clone();
                store.units.insert(
                    name.to_owned(),
                    StoredUnit::Parsed {
                        version: parsed_version,
                        records,
                        size,
                    },
                );
            }
            StoredUnit::Parsed {
                version, records, ..
            } => {
                owner.descriptor.admit_version(*version)?;
                for address in records.keys() {
                    owner.descriptor.admit_address(address).map_err(corrupt)?;
                }
                snapshot.version = Some(*version);
                snapshot.records = records.clone();
            }
        }
    }
    Ok((snapshot, UnitState::ConsolidatedSingle))
}

pub(super) fn write<P>(
    owner: &UnitOwner,
    mut changes: Vec<Mutation>,
    persist: P,
) -> Result<(), StorageError>
where
    P: FnOnce(&Path, usize, &ConsolidatedDocument<'_>) -> Result<(), StorageError>,
{
    let root = &owner.backend.root;
    let mut store = root
        .consolidated
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    store.ensure_loaded(root)?;
    let name = owner.descriptor.name().to_owned();
    let existing_empty = !store.units.contains_key(&name);
    let is_noop = match store.units.get(&name) {
        None => changes.iter().all(|change| change.value.is_none()),
        Some(StoredUnit::Parsed { records, .. }) => changes
            .iter()
            .all(|change| change.value.is_none() && !records.contains_key(&change.address)),
        Some(StoredUnit::Raw(_)) => {
            return Err(corrupt("consolidated unit opened without decoding"));
        }
    };
    if is_noop {
        return Ok(());
    }

    let (old_version, old_size) = match store.units.get(&name) {
        Some(StoredUnit::Parsed { version, size, .. }) => (Some(*version), *size),
        None => (None, DomainRecordAccounting::default()),
        Some(StoredUnit::Raw(_)) => unreachable!("checked above"),
    };

    let next_size = {
        let mut next = old_size;
        let current_records = match store.units.get(&name) {
            Some(StoredUnit::Parsed { records, .. }) => Some(records),
            None => None,
            Some(StoredUnit::Raw(_)) => unreachable!("checked above"),
        };
        for change in &changes {
            let old = current_records
                .and_then(|records| records.get(&change.address))
                .map(|value| change.address.raw_entry_bytes(value.encoded_len()))
                .transpose()?;
            if let Some(value) = &change.value {
                next =
                    next.with_entry(old, change.address.raw_entry_bytes(value.encoded_len())?)?;
            } else if let Some(old) = old {
                next = next.without_entry(old)?;
            }
        }
        check_size(next)?;
        next
    };

    owner.backend.ensure_writer_lock(true)?;
    #[cfg(windows)]
    owner.backend.pin_root(true)?;

    if existing_empty {
        store.units.insert(
            name.clone(),
            StoredUnit::Parsed {
                version: owner.descriptor.version(),
                records: BTreeMap::new(),
                size: DomainRecordAccounting::default(),
            },
        );
    }

    let Some(StoredUnit::Parsed {
        version, records, ..
    }) = store.units.get_mut(&name)
    else {
        unreachable!("inserted above");
    };
    *version = owner.descriptor.version();
    for change in &mut changes {
        change.value = match change.value.take() {
            Some(value) => records.insert(change.address.clone(), value),
            None => records.remove(&change.address),
        };
    }

    let path = root.path.join(STORE_FILE_NAME);
    let result = persist(
        &path,
        root.maximum_document_bytes,
        &ConsolidatedDocument {
            format: JSON_STORAGE_FORMAT,
            units: &store.units,
        },
    );
    if result.is_ok() {
        if let Some(StoredUnit::Parsed { size, .. }) = store.units.get_mut(&name) {
            *size = next_size;
        }
    } else if existing_empty {
        store.units.remove(&name);
    } else if let Some(StoredUnit::Parsed {
        version, records, ..
    }) = store.units.get_mut(&name)
    {
        if let Some(previous) = old_version {
            *version = previous;
        }
        for change in changes {
            if let Some(value) = change.value {
                records.insert(change.address, value);
            } else {
                records.remove(&change.address);
            }
        }
    }
    result
}
