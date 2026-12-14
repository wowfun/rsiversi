use super::{
    BTreeMap, Deserialize, JSON_STORAGE_FORMAT, JsonRoot, Layout, Mutation, Path, Serialize,
    StorageError, UnitOwner, UnitSnapshot, UnitState, corrupt, directory_exists, fs, io, io_error,
    read_optional, records, single, sync_parent_directory,
};
use serde_json::value::RawValue;

pub(super) const STORE_FILE_NAME: &str = "store.json";

#[derive(Debug)]
pub(super) struct ConsolidatedStore {
    writer: Option<io::WriterLease>,
    loaded: bool,
    units: Units,
}

#[derive(Debug, Default, Serialize)]
pub(super) struct Units {
    #[serde(flatten)]
    unopened: BTreeMap<String, Box<RawValue>>,
    #[serde(flatten)]
    opened: BTreeMap<String, single::Contents>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStoreEnvelope {
    format: u32,
    units: BTreeMap<String, Box<RawValue>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawUnitPayload<'a> {
    version: u32,
    #[serde(borrow)]
    records: single::Records<'a>,
}

impl ConsolidatedStore {
    pub(super) fn new(writer: Option<io::WriterLease>) -> Self {
        Self {
            writer,
            loaded: false,
            units: Units::default(),
        }
    }

    pub(super) fn release(&mut self) {
        *self = Self::new(None);
    }

    pub(super) fn claim(&mut self, root: &JsonRoot, create: bool) -> Result<(), StorageError> {
        if self.writer.is_some() {
            return Ok(());
        }
        let Some(writer) = io::acquire_writer_lock(&root.path, create)? else {
            return Ok(());
        };
        // Empty snapshots can precede the first lease. Check only on that transition,
        // under the lease, before accepting writes based on those snapshots.
        if self.loaded {
            for entry in fs::read_dir(&root.path).map_err(io_error)? {
                let name = entry.map_err(io_error)?.file_name();
                if name == STORE_FILE_NAME || name.to_str().is_some_and(records::valid_hash) {
                    return Err(StorageError::RecoveryRequired);
                }
            }
        }
        self.writer = Some(writer);
        Ok(())
    }

    pub(super) fn load(
        &mut self,
        owner: &UnitOwner,
        directory: &Path,
    ) -> Result<(UnitSnapshot, UnitState), StorageError> {
        let root = &owner.backend.root;
        self.claim(root, false)?;
        if self.writer.is_none() {
            self.loaded = true;
            let state = match owner.descriptor.layout() {
                Layout::Single => UnitState::ConsolidatedSingle,
                Layout::PerRecord => records::Directory::empty(directory),
            };
            return Ok((UnitSnapshot::default(), state));
        }
        if !self.loaded {
            if let Some(bytes) = read_optional(
                &root.path.join(STORE_FILE_NAME),
                root.maximum_document_bytes,
            )? {
                let envelope: RawStoreEnvelope = serde_json::from_slice(&bytes).map_err(corrupt)?;
                if envelope.format != JSON_STORAGE_FORMAT {
                    return Err(corrupt("unsupported JSON storage format"));
                }
                sync_parent_directory(&root.path)?;
                self.units.unopened = envelope.units;
            }
            self.loaded = true;
        }
        let name = owner.descriptor.name();
        if owner.descriptor.layout() == Layout::PerRecord {
            if self.units.opened.contains_key(name)
                || self.units.unopened.contains_key(name)
                || directory
                    .with_extension("json")
                    .try_exists()
                    .map_err(io_error)?
            {
                return Err(corrupt("unit already uses single layout"));
            }
            return records::load(owner, directory);
        }
        if directory_exists(directory)? {
            return Err(corrupt("unit already uses per-record layout"));
        }
        let snapshot = if let Some(raw) = self.units.unopened.get(name) {
            let payload: RawUnitPayload<'_> = serde_json::from_str(raw.get()).map_err(corrupt)?;
            let data = single::Contents::decode(owner, payload.version, payload.records)?;
            let snapshot = data.snapshot();
            let (key, _) = self
                .units
                .unopened
                .remove_entry(name)
                .expect("borrowed unit");
            self.units.opened.insert(key, data);
            snapshot
        } else if let Some(data) = self.units.opened.get(name) {
            data.reopen(owner)?
        } else {
            UnitSnapshot::default()
        };
        Ok((snapshot, UnitState::ConsolidatedSingle))
    }

    pub(super) fn write(
        &mut self,
        owner: &UnitOwner,
        changes: Vec<Mutation>,
        persist: impl FnOnce(&Path, usize, &single::Document<'_>) -> Result<(), StorageError>,
    ) -> Result<(), StorageError> {
        let root = &owner.backend.root;
        let name = owner.descriptor.name();
        let previous = if let Some(data) = self.units.opened.get_mut(name) {
            let Some(undo) = data.stage(owner, changes)? else {
                return Ok(());
            };
            Some(undo)
        } else {
            let mut data = single::Contents::empty(owner);
            if data.stage(owner, changes)?.is_none() {
                return Ok(());
            }
            self.units.opened.insert(name.to_owned(), data);
            None
        };
        let result = self.claim(root, true).and_then(|()| {
            persist(
                &root.path.join(STORE_FILE_NAME),
                root.maximum_document_bytes,
                &single::Document::Consolidated {
                    format: JSON_STORAGE_FORMAT,
                    units: &self.units,
                },
            )
        });
        if result.is_err() {
            if let Some(undo) = previous {
                self.units
                    .opened
                    .get_mut(name)
                    .expect("staged unit")
                    .restore(undo);
            } else {
                self.units.opened.remove(name);
            }
        }
        result
    }
}
