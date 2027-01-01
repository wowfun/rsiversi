//! Deferred compact storage for eligible 0-fact ordinary root blank Sessions.

use super::{
    Connection, Result, SessionHeader, SessionId, StoreError, StoreRecentSession, sql_error,
};
use rsi_agent_session_protocol::{
    AgentPresetId, ExecutionCoordinates, FrozenAgentSettings, RootSessionTemplate,
};
use rsi_agent_store_protocol::{
    ExecutionLocations, MAXIMUM_ORDER_MEMBERS, StoreActivityCursor, StoreActivityRow,
    StoreOrderSeed, StoreRecentSessionCursor,
};
use rsi_counters::RwLock;
use rsi_storage::{
    Address, EncodedValue, KvUnit, Layout, Mutation, OpenedUnit, RecordPolicy, StorageError,
    UnitDescriptor,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::ops::Bound::{Excluded, Unbounded};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) const BLANK_UNIT_NAME: &str = "rsi.agent.blanks";
const BLANK_UNIT_VERSION: u32 = 1;
const TABLE_TEMPLATES: &str = "s";
const TABLE_BLANKS: &str = "b";

const IN_CATALOG: &str = "SELECT 1 FROM sessions WHERE session_id = ?1
    UNION ALL SELECT 1 FROM store_records WHERE record_key = 'st:' || ?1";

pub(super) fn in_catalog(db: &Connection, id: &SessionId) -> rusqlite::Result<bool> {
    db.prepare(IN_CATALOG)?.exists([id.as_str()])
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BlankTemplate {
    c: ExecutionCoordinates,
    p: AgentPresetId,
    s: FrozenAgentSettings,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct BlankStub<K = String>(u64, K);

#[derive(Debug)]
struct TemplateEntry {
    template: RootSessionTemplate,
    refcount: usize,
}

#[derive(Clone, Debug)]
struct BlankEntry {
    header: SessionHeader,
    template_key: String,
}

#[derive(Debug, Default)]
struct BlankState {
    templates: BTreeMap<String, TemplateEntry>,
    sessions: BTreeMap<SessionId, BlankEntry>,
    // A retired key cannot become live again until a save resolves its pending delete.
    pending_prunes: Vec<Retired>,
}

#[derive(Debug)]
enum Retired {
    Blank(SessionId),
    Template(String),
}

impl Retired {
    fn deletion(&self) -> Mutation {
        let address = match self {
            Self::Blank(id) => Address::record(TABLE_BLANKS, id.as_str()),
            Self::Template(key) => Address::record(TABLE_TEMPLATES, key),
        }
        .expect("retired keys were admitted by the blank unit");
        Mutation {
            address,
            value: None,
        }
    }
}

pub(super) struct BlankStore {
    unit: Option<Arc<dyn KvUnit>>,
    state: RwLock<BlankState>,
    has_sessions: AtomicBool,
    write_gate: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for BlankStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BlankStore")
            .field("enabled", &self.unit.is_some())
            .finish_non_exhaustive()
    }
}

pub(super) fn unit_descriptor() -> UnitDescriptor {
    UnitDescriptor::new(
        BLANK_UNIT_NAME.to_owned(),
        BLANK_UNIT_VERSION,
        BTreeSet::new(),
        BTreeMap::from([
            (TABLE_TEMPLATES.to_owned(), RecordPolicy::Reject),
            (TABLE_BLANKS.to_owned(), RecordPolicy::Reject),
        ]),
        false,
        Layout::Single,
    )
    .expect("static blank-session unit descriptor is valid")
}

/// Only the fields saved in a stub and its template may be present. A child
/// creation directory or spawn role already requires a fork origin.
pub(super) fn is_eligible_ordinary_root(header: &SessionHeader) -> bool {
    header.execution_owner().is_none()
        && header.history_origin().is_none()
        && header.protection().is_none()
        && header.delegation_policy().is_none()
        && header.initial_output().is_none()
}

fn storage_error(error: StorageError) -> StoreError {
    match error {
        StorageError::InvalidInput(message) => StoreError::Invalid(message),
        StorageError::Unsupported(message) => StoreError::Unsupported(message),
        StorageError::Corrupt(message)
        | StorageError::DomainVersionMismatch {
            domain: message, ..
        } => StoreError::Corrupt(message),
        other => StoreError::Io(other.to_string()),
    }
}

fn template_hash_hex(encoded: &[u8]) -> String {
    rsi_counters::observe!(Hashing);
    let digest = Sha256::digest(encoded);
    hex::encode(digest)
}

impl BlankTemplate {
    fn into_template(self) -> RootSessionTemplate {
        RootSessionTemplate::new(self.c, self.p, self.s)
    }
}

impl BlankState {
    fn template_for(
        &self,
        header: &SessionHeader,
        changes: &mut Vec<Mutation>,
    ) -> Result<(String, Option<BlankTemplate>)> {
        // Repeated drafts usually share one template. Compare it directly,
        // without encoding or hashing the same prompt on each save.
        if self.templates.len() == 1
            && let Some((key, entry)) = self.templates.first_key_value()
            && entry.template.matches(header)
        {
            return Ok((key.clone(), None));
        }
        let template = BlankTemplate {
            c: header.coordinates().clone(),
            p: header.agent_preset_id().clone(),
            s: header.settings().clone(),
        };
        let encoded = EncodedValue::encode(&template).map_err(storage_error)?;
        let hash = template_hash_hex(encoded.as_bytes());
        let short = &hash[..8];
        let occupied = self.templates.get(short);
        if occupied.is_some_and(|entry| entry.template.matches(header)) {
            return Ok((short.to_owned(), None));
        }
        if let Some(entry) = self.templates.get(&hash) {
            if entry.template.matches(header) {
                return Ok((hash, None));
            }
            if occupied.is_some() {
                return Err(StoreError::Corrupt(
                    "conflicting blank session templates".into(),
                ));
            }
        }
        let key = if occupied.is_some() {
            hash
        } else {
            short.to_owned()
        };
        changes.push(Mutation {
            address: Address::record(TABLE_TEMPLATES, &key).map_err(storage_error)?,
            value: Some(encoded),
        });
        Ok((key, Some(template)))
    }

    fn release_template(&mut self, key: &str) -> bool {
        let entry = self
            .templates
            .get_mut(key)
            .expect("each blank owns a template");
        entry.refcount -= 1;
        if entry.refcount > 0 {
            return false;
        }
        self.templates.remove(key);
        true
    }
}

pub(super) fn blank_summary(header: SessionHeader) -> StoreRecentSession {
    let created_at_ms = header.created_at_ms();
    StoreRecentSession {
        prompt_title: None,
        working_directory: None,
        header,
        last_activity_ms: created_at_ms,
        durable_fact_seq: 0,
        durable_control_seq: 0,
    }
}

pub(super) fn blank_activity_row(header: &SessionHeader) -> StoreActivityRow {
    StoreActivityRow {
        prompt_title: None,
        session_id: header.session_id().clone(),
        coordinates: header.coordinates().clone(),
        working_directory: None,
        created_at_ms: header.created_at_ms(),
        last_activity_ms: header.created_at_ms(),
        durable_fact_seq: 0,
        durable_control_seq: 0,
    }
}

fn matches_scope(
    header: &SessionHeader,
    locations: &ExecutionLocations,
    coordinates: Option<&ExecutionCoordinates>,
) -> bool {
    if let Some(required) = coordinates
        && header.coordinates() != required
    {
        return false;
    }
    if let Some(selected) = locations.selected()
        && !selected.contains(header.coordinates().location())
    {
        return false;
    }
    true
}

pub(super) struct BlankView<'a>(Option<std::sync::RwLockReadGuard<'a, BlankState>>);
impl BlankView<'_> {
    pub(super) fn is_empty(&self) -> bool {
        self.0
            .as_ref()
            .is_none_or(|state| state.sessions.is_empty())
    }

    pub(super) fn get(&self, id: &SessionId) -> Option<&SessionHeader> {
        self.0.as_ref()?.sessions.get(id).map(|entry| &entry.header)
    }

    pub(super) fn contains(&self, id: &SessionId) -> bool {
        self.get(id).is_some()
    }
}

impl super::SqliteStore {
    pub(super) fn compact_catalog(&self) -> Option<BlankView<'_>> {
        if self.inner.connections.get().is_some() {
            return None;
        }
        // The first catalog may have appeared while acquiring the compact view.
        let blanks = self.inner.blanks.lookup();
        self.inner.connections.get().is_none().then_some(blanks)
    }

    pub(super) fn compact_selection<'a>(
        &self,
        mut ids: impl Iterator<Item = &'a SessionId>,
    ) -> Option<BlankView<'_>> {
        let view = self.inner.blanks.lookup();
        (self.inner.connections.get().is_none()
            || !view.is_empty() && ids.all(|id| view.contains(id)))
        .then_some(view)
    }

    pub(super) fn is_blank(&self, id: &SessionId) -> Result<bool> {
        if self.inner.blanks.contains(id) {
            Ok(true)
        } else if self.inner.connections.get().is_some() {
            Ok(false)
        } else {
            Err(StoreError::NotFound(id.to_string()))
        }
    }
}

impl BlankStore {
    pub(super) fn disabled() -> Self {
        Self {
            unit: None,
            has_sessions: AtomicBool::new(false),
            state: RwLock::new(BlankState::default()),
            write_gate: tokio::sync::Mutex::new(()),
        }
    }

    pub(super) fn from_opened(mut opened: OpenedUnit) -> Result<Self> {
        let mut state = BlankState::default();
        // Descending table order puts templates ("s") before their stubs ("b").
        for (address, value) in opened.snapshot.take_or_borrow_records().rev() {
            let BlankStub(created_at_ms, template_key): BlankStub = match address.table() {
                TABLE_TEMPLATES => {
                    state.templates.insert(
                        Address::take_key(address),
                        TemplateEntry {
                            template: value
                                .decode::<BlankTemplate>()
                                .map_err(storage_error)?
                                .into_template(),
                            refcount: 0,
                        },
                    );
                    continue;
                }
                TABLE_BLANKS => value.decode().map_err(storage_error)?,
                _ => {
                    return Err(StoreError::Corrupt(
                        "unexpected table in blank-session storage unit".into(),
                    ));
                }
            };
            let session_id = SessionId::new(address.key()).map_err(|error| {
                StoreError::Corrupt(format!("invalid blank session id: {error}"))
            })?;
            let template_entry = state.templates.get_mut(&template_key).ok_or_else(|| {
                StoreError::Corrupt("blank stub references a missing template".into())
            })?;
            let header = template_entry
                .template
                .header(session_id.clone(), created_at_ms)
                .map_err(|error| {
                    StoreError::Corrupt(format!("invalid blank session header: {error}"))
                })?;
            template_entry.refcount += 1;
            state.sessions.insert(
                session_id,
                BlankEntry {
                    header,
                    template_key,
                },
            );
        }

        for (key, _) in state
            .templates
            .extract_if(.., |_, entry| entry.refcount == 0)
        {
            state.pending_prunes.push(Retired::Template(key));
        }

        Ok(Self {
            unit: Some(opened.unit),
            has_sessions: AtomicBool::new(!state.sessions.is_empty()),
            state: RwLock::new(state),
            write_gate: tokio::sync::Mutex::new(()),
        })
    }

    pub(super) fn is_enabled(&self) -> bool {
        self.unit.is_some()
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, BlankState> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lookup(&self) -> BlankView<'_> {
        BlankView(
            self.has_sessions
                .load(Ordering::Acquire)
                .then(|| self.read()),
        )
    }

    // Mixed readers must hold an empty view until SQLite pins its snapshot.
    pub(super) fn view(&self) -> BlankView<'_> {
        BlankView(self.unit.as_ref().map(|_| self.read()))
    }

    pub(super) fn contains(&self, id: &SessionId) -> bool {
        self.lookup().contains(id)
    }

    pub(super) fn get(&self, id: &SessionId) -> Option<SessionHeader> {
        self.lookup().get(id).cloned()
    }

    pub(super) fn compare_saved(
        &self,
        header: &SessionHeader,
        previous: Option<&AgentPresetId>,
    ) -> Result<Option<rsi_agent_store_protocol::BlankWrite>> {
        self.lookup()
            .get(header.session_id())
            .map(|existing| {
                rsi_agent_store_protocol::BlankWrite::compare(
                    Some((existing, true)),
                    header,
                    previous,
                )
            })
            .transpose()
    }

    fn remove_promoted<'a>(
        &self,
        state: &mut BlankState,
        ids: impl IntoIterator<Item = &'a SessionId>,
    ) -> bool {
        let ids = ids.into_iter();
        let count = ids.size_hint().0;
        state
            .pending_prunes
            .reserve(count + count.min(state.templates.len()));
        let mut removed_any = false;
        for id in ids {
            let Some((id, entry)) = state.sessions.remove_entry(id) else {
                continue;
            };
            removed_any = true;
            state.pending_prunes.push(Retired::Blank(id));
            if state.release_template(&entry.template_key) {
                state
                    .pending_prunes
                    .push(Retired::Template(entry.template_key));
            }
        }
        if removed_any && state.sessions.is_empty() {
            self.has_sessions.store(false, Ordering::Release);
        }
        removed_any
    }

    /// Schedules stubs superseded by a catalog entry or tombstone for pruning.
    pub(super) fn reconcile_with_sqlite(&self, connection: &mut Connection) -> Result<bool> {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.sessions.is_empty() {
            let snapshot = crate::read_snapshot(connection)?;
            let mut stmt = snapshot.prepare(IN_CATALOG).map_err(sql_error)?;
            let mut promoted = Vec::new();
            for id in state.sessions.keys() {
                if stmt.exists([id.as_str()]).map_err(sql_error)? {
                    promoted.push(id.clone());
                }
            }
            drop(stmt);
            snapshot.commit().map_err(sql_error)?;
            self.remove_promoted(&mut state, &promoted);
        }
        Ok(!state.pending_prunes.is_empty())
    }

    /// Persists an eligible ordinary root blank Header durably into `"rsi.agent.blanks"`
    /// before exposing it in memory.
    pub(super) async fn save(&self, header: SessionHeader) -> Result<()> {
        let Some(unit) = self.unit.as_ref() else {
            return Err(StoreError::Unsupported(
                "blank-session storage backend is not configured".into(),
            ));
        };
        let _gate = self.write_gate.lock().await;
        let session_id = header.session_id().clone();
        let address = Address::record(TABLE_BLANKS, session_id.as_str()).map_err(storage_error)?;
        let (template_key, new_template, changes) = {
            let state = self.read();
            let mut changes = Vec::with_capacity(state.pending_prunes.len() + 2);
            let (key, template) = state.template_for(&header, &mut changes)?;
            if let Some(old) = state.sessions.get(&session_id)
                && old.template_key != key
                && state.templates[&old.template_key].refcount == 1
            {
                changes.push(Mutation {
                    address: Address::record(TABLE_TEMPLATES, &old.template_key)
                        .map_err(storage_error)?,
                    value: None,
                });
            }
            for pending in &state.pending_prunes {
                let replaced = match pending {
                    Retired::Blank(id) => id == &session_id,
                    Retired::Template(template) => template == &key,
                };
                if !replaced {
                    changes.push(pending.deletion());
                }
            }
            changes.push(Mutation {
                address,
                value: Some(
                    EncodedValue::encode(&BlankStub(header.created_at_ms(), &key))
                        .map_err(storage_error)?,
                ),
            });
            (key, template, changes)
        };

        unit.write(changes).await.map_err(storage_error)?;

        // Writer admission excludes promotion until the new rows are visible.
        // The unit gate also excludes an older cleanup still writing to disk.
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.pending_prunes.clear();
        if let Some(template) = new_template {
            state.templates.insert(
                template_key.clone(),
                TemplateEntry {
                    template: template.into_template(),
                    refcount: 1,
                },
            );
        } else {
            state
                .templates
                .get_mut(&template_key)
                .expect("matched template")
                .refcount += 1;
        }
        if let Some(old) = state.sessions.insert(
            session_id,
            BlankEntry {
                header,
                template_key,
            },
        ) {
            state.release_template(&old.template_key);
        } else if state.sessions.len() == 1 {
            self.has_sessions.store(true, Ordering::Release);
        }
        Ok(())
    }

    pub(super) fn promote<'a>(
        &self,
        transaction: &rusqlite::Transaction<'_>,
        ids: impl IntoIterator<Item = &'a SessionId>,
    ) -> Result<BTreeSet<SessionId>> {
        let mut promoted = BTreeSet::new();
        let blanks = self.lookup();
        if blanks.is_empty() {
            return Ok(promoted);
        }
        for id in ids {
            if let Some(header) = blanks.get(id)
                && promoted.insert(id.clone())
            {
                let references = super::reference_index::Writer::new(transaction, id)?;
                super::append::insert_session(transaction, header, &references)?;
            }
        }
        Ok(promoted)
    }

    /// Publish a promotion to catalog readers and compact readers together.
    pub(super) fn commit(
        &self,
        transaction: rusqlite::Transaction<'_>,
        promoted: &BTreeSet<SessionId>,
    ) -> rusqlite::Result<bool> {
        if promoted.is_empty() {
            transaction.commit()?;
            return Ok(false);
        }
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Keep the connection available until both views agree. An error
        // from COMMIT can follow publication. Each ID was newly inserted by
        // this transaction, so any one of them proves the atomic promotion.
        if let Err(error) = transaction.execute_batch("COMMIT") {
            if transaction.is_autocommit()
                && let Some(id) = promoted.first()
                && let Ok(true) = in_catalog(&transaction, id)
            {
                self.remove_promoted(&mut state, promoted);
            }
            return Err(error);
        }
        Ok(self.remove_promoted(&mut state, promoted))
    }

    /// Best-effort durable deletion of promoted blank stubs after `SQLite` has already committed.
    pub(super) async fn flush_prunes(&self) {
        let Some(unit) = self.unit.as_ref() else {
            return;
        };
        let _gate = self.write_gate.lock().await;
        let mutations: Vec<_> = {
            let state = self.read();
            if state.pending_prunes.is_empty() {
                return;
            }
            state.pending_prunes.iter().map(Retired::deletion).collect()
        };
        let sent = mutations.len();
        if unit.write(mutations).await.is_ok() {
            // The gate excludes saves and other flushes. New promotions only append.
            self.state
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pending_prunes
                .drain(..sent);
        }
    }
}

impl BlankView<'_> {
    fn by_time<T>(
        &self,
        locations: &ExecutionLocations,
        coordinates: Option<&ExecutionCoordinates>,
        after: Option<(u64, &SessionId)>,
        count: usize,
        project: impl Fn(&SessionHeader) -> T,
    ) -> (Vec<T>, Option<(u64, &SessionId)>) {
        let Some(state) = &self.0 else {
            return (Vec::new(), None);
        };
        // Only retain borrowed keys that can still appear on this page.
        let mut page = BinaryHeap::with_capacity(count.min(state.sessions.len()));
        let mut newest = None;
        for (id, entry) in state.sessions.iter().rev() {
            if !matches_scope(&entry.header, locations, coordinates) {
                continue;
            }
            let key = (entry.header.created_at_ms(), id);
            newest = newest.max(Some(key));
            if after.is_some_and(|cursor| key >= cursor) {
                continue;
            }
            if page.len() < count {
                page.push(Reverse(key));
            } else if let Some(mut oldest) = page.peek_mut()
                && key > oldest.0
            {
                *oldest = Reverse(key);
            }
        }
        let rows = page
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse((_, id))| project(&state.sessions[id].header))
            .collect();
        (rows, newest)
    }

    pub(super) fn matching_activity_rows(
        &self,
        locations: &ExecutionLocations,
        coordinates: Option<&ExecutionCoordinates>,
        after: Option<&StoreActivityCursor>,
        count: usize,
    ) -> (Vec<StoreActivityRow>, Option<StoreActivityCursor>) {
        let (rows, newest) = self.by_time(
            locations,
            coordinates,
            after.map(|cursor| (cursor.last_activity_ms, &cursor.session_id)),
            count,
            blank_activity_row,
        );
        (
            rows,
            newest.map(|(last_activity_ms, id)| StoreActivityCursor {
                last_activity_ms,
                session_id: id.clone(),
            }),
        )
    }

    pub(super) fn matching_recent_sessions(
        &self,
        locations: &ExecutionLocations,
        after: Option<&StoreRecentSessionCursor>,
        count: usize,
    ) -> Vec<StoreRecentSession> {
        self.by_time(
            locations,
            None,
            after.map(|cursor| (cursor.created_at_ms, &cursor.session_id)),
            count,
            |header| blank_summary(header.clone()),
        )
        .0
    }

    pub(super) fn matching_session_ids(
        &self,
        after: Option<&SessionId>,
        count: usize,
    ) -> Vec<SessionId> {
        let Some(state) = &self.0 else {
            return Vec::new();
        };
        let mut ids = Vec::with_capacity(count.min(state.sessions.len()));
        ids.extend(
            state
                .sessions
                .range::<SessionId, _>((after.map_or(Unbounded, Excluded), Unbounded))
                .take(count)
                .map(|(id, _)| id.clone()),
        );
        ids
    }

    pub(super) fn order_seed<'a>(
        &'a self,
        mut members: Vec<(
            SessionId,
            std::borrow::Cow<'a, ExecutionCoordinates>,
            u64,
            u64,
        )>,
        locations: &ExecutionLocations,
        coordinates: Option<&ExecutionCoordinates>,
    ) -> Result<StoreOrderSeed> {
        let Some(state) = &self.0 else {
            return StoreOrderSeed::from_members(members);
        };
        if members.len() > MAXIMUM_ORDER_MEMBERS
            || (coordinates.is_none()
                && locations.selected().is_none()
                && state.sessions.len() + members.len() > MAXIMUM_ORDER_MEMBERS)
        {
            return Ok(StoreOrderSeed::TooLarge);
        }
        for entry in state.sessions.values() {
            if !matches_scope(&entry.header, locations, coordinates) {
                continue;
            }
            if members.len() >= MAXIMUM_ORDER_MEMBERS {
                return Ok(StoreOrderSeed::TooLarge);
            }
            let created = entry.header.created_at_ms();
            members.push((
                entry.header.session_id().clone(),
                std::borrow::Cow::Borrowed(entry.header.coordinates()),
                created,
                created,
            ));
        }
        StoreOrderSeed::from_members(members)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{private_tempdir, test_fact, test_header};
    use crate::{AppendBatch, SessionStore, SqliteStore};
    use async_trait::async_trait;
    use rsi_agent_session_protocol::{
        AgentPath, AgentPresetId, ExecutionOwner, ModelSelection, PluginChildTarget, TurnId,
    };
    use rsi_agent_store_protocol::{
        ActivityScope, ExecutionLocations, MaintenanceOperationId, PurgeRequest, PurgeTarget,
        StoreMaintenance,
    };
    use rsi_storage::UnitSnapshot;
    use std::sync::Mutex;

    #[derive(Debug)]
    struct MemoryBlankUnit {
        descriptor: UnitDescriptor,
        pause: Option<Arc<tokio::sync::Semaphore>>,
        records: Arc<Mutex<BTreeMap<Address, EncodedValue>>>,
    }

    impl MemoryBlankUnit {
        fn new() -> (Self, Arc<Mutex<BTreeMap<Address, EncodedValue>>>) {
            let records = Arc::new(Mutex::new(BTreeMap::new()));
            (
                Self {
                    descriptor: unit_descriptor(),
                    pause: None,
                    records: Arc::clone(&records),
                },
                records,
            )
        }

        fn open_from(records: Arc<Mutex<BTreeMap<Address, EncodedValue>>>) -> OpenedUnit {
            let snapshot_records = records.lock().unwrap().clone();
            let version = (!snapshot_records.is_empty()).then_some(BLANK_UNIT_VERSION);
            OpenedUnit {
                unit: Arc::new(Self {
                    descriptor: unit_descriptor(),
                    pause: None,
                    records,
                }),
                snapshot: UnitSnapshot {
                    version,
                    records: snapshot_records.into(),
                    recoveries: Vec::new(),
                },
            }
        }

        fn logical_json_bytes(records: &Arc<Mutex<BTreeMap<Address, EncodedValue>>>) -> usize {
            let guard = records.lock().unwrap();
            let items: Vec<serde_json::Value> = guard
                .iter()
                .map(|(address, value)| {
                    serde_json::json!({
                        "address": address,
                        "value": serde_json::from_slice::<serde_json::Value>(value.as_bytes()).unwrap()
                    })
                })
                .collect();
            serde_json::to_vec(&items).unwrap().len()
        }
    }

    #[async_trait]
    impl KvUnit for MemoryBlankUnit {
        fn descriptor(&self) -> &UnitDescriptor {
            &self.descriptor
        }

        fn ensure_available(&self) -> rsi_storage::Result<()> {
            Ok(())
        }

        async fn write(&self, changes: Vec<Mutation>) -> rsi_storage::Result<()> {
            let _permit = match &self.pause {
                Some(pause) => Some(pause.acquire().await.map_err(|_| StorageError::Closed)?),
                None => None,
            };
            let mut guard = self.records.lock().unwrap();
            for change in changes {
                match change.value {
                    Some(value) => {
                        guard.insert(change.address, value);
                    }
                    None => {
                        guard.remove(&change.address);
                    }
                }
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn cleanup_retires_only_the_confirmed_prefix_across_promotion_and_failure() {
        let (mut unit, records) = MemoryBlankUnit::new();
        let mut store =
            BlankStore::from_opened(MemoryBlankUnit::open_from(records.clone())).unwrap();
        let first = test_header("first");
        let second = test_header("second");
        store.save(first.clone()).await.unwrap();
        store.save(second.clone()).await.unwrap();
        let resume = Arc::new(tokio::sync::Semaphore::new(0));
        unit.pause = Some(resume.clone());
        let normal = store.unit.replace(Arc::new(unit));
        let retire = |header: &SessionHeader| {
            assert!(
                store.remove_promoted(&mut store.state.write().unwrap(), [header.session_id()])
            );
        };
        retire(&first);
        tokio::join!(biased;
            store.flush_prunes(),
            async {
                retire(&second);
                resume.add_permits(1);
            },
        );
        let reopened =
            || BlankStore::from_opened(MemoryBlankUnit::open_from(records.clone())).unwrap();
        assert!(!reopened().contains(first.session_id()));
        assert!(reopened().contains(second.session_id()));
        resume.close();
        store.flush_prunes().await;
        assert!(reopened().contains(second.session_id()));
        store.unit = normal;
        store.flush_prunes().await;
        assert!(records.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn occupied_template_keys_never_rebind_a_blank_to_another_preset() {
        let header = test_header("new-blank");
        let incoming = BlankTemplate {
            c: header.coordinates().clone(),
            p: header.agent_preset_id().clone(),
            s: header.settings().clone(),
        };
        let digest = template_hash_hex(EncodedValue::encode(&incoming).unwrap().as_bytes());
        let other = EncodedValue::encode(&BlankTemplate {
            p: AgentPresetId::new("existing").unwrap(),
            ..incoming
        })
        .unwrap();
        let (_, records) = MemoryBlankUnit::new();
        for (id, key) in [("short", &digest[..8]), ("full", digest.as_str())] {
            let mut rows = records.lock().unwrap();
            rows.insert(
                Address::record(TABLE_TEMPLATES, key).unwrap(),
                other.clone(),
            );
            rows.insert(
                Address::record(TABLE_BLANKS, id).unwrap(),
                EncodedValue::encode(&BlankStub(1, key)).unwrap(),
            );
        }
        let open = || BlankStore::from_opened(MemoryBlankUnit::open_from(records.clone())).unwrap();
        let store = open();
        let result = store.save(header.clone()).await;
        let reopened = open();
        assert_eq!(
            reopened.get(header.session_id()),
            store.get(header.session_id())
        );
        assert!(matches!(result, Err(StoreError::Corrupt(_))));
        assert!(reopened.get(header.session_id()).is_none());
        assert_eq!(records.lock().unwrap().len(), 4);

        // A short-key collision alone must still allow a distinct template.
        {
            let mut rows = records.lock().unwrap();
            rows.remove(&Address::record(TABLE_TEMPLATES, &digest).unwrap());
            rows.remove(&Address::record(TABLE_BLANKS, "full").unwrap());
        }
        let store = open();
        store.save(header.clone()).await.unwrap();
        assert_eq!(open().get(header.session_id()), Some(header.clone()));
        assert!(store.remove_promoted(
            &mut store.state.write().unwrap(),
            std::slice::from_ref(header.session_id())
        ));
        let next = test_header("next-blank");
        store.save(next.clone()).await.unwrap();
        store.flush_prunes().await;
        let reopened = open();
        assert!(reopened.get(header.session_id()).is_none());
        assert_eq!(reopened.get(next.session_id()), Some(next));
        assert_eq!(
            reopened
                .get(&SessionId::new("short").unwrap())
                .unwrap()
                .agent_preset_id()
                .as_str(),
            "existing"
        );
    }

    #[test]
    fn interleaved_blanks_reuse_only_their_own_template_and_reject_invalid_rows() {
        let (_, records) = MemoryBlankUnit::new();
        let source = test_header("example");
        let open = || BlankStore::from_opened(MemoryBlankUnit::open_from(records.clone()));
        let seed = |table, key, value| {
            records
                .lock()
                .unwrap()
                .insert(Address::record(table, key).unwrap(), value);
        };
        for key in ["one", "two"] {
            let template = BlankTemplate {
                c: source.coordinates().clone(),
                p: AgentPresetId::new(key).unwrap(),
                s: source.settings().clone(),
            };
            seed(
                TABLE_TEMPLATES,
                key,
                EncodedValue::encode(&template).unwrap(),
            );
        }
        let stubs = [
            ("a", 1, "one"),
            ("b", 10, "two"),
            ("c", 100, "one"),
            ("d", 1000, "two"),
        ];
        for (id, time, key) in stubs {
            seed(
                TABLE_BLANKS,
                id,
                EncodedValue::encode(&BlankStub(time, key)).unwrap(),
            );
        }
        let store = open().unwrap();
        for (id, time, key) in stubs {
            let header = store.get(&SessionId::new(id).unwrap()).unwrap();
            assert_eq!(header.agent_preset_id().as_str(), key);
            assert_eq!(header.created_at_ms(), time);
            assert_eq!(
                header.encoded_len(),
                serde_json::to_vec(&header).unwrap().len()
            );
        }
        // The lowest key is read after both templates have admitted valid Sessions.
        let malformed = EncodedValue::encode(&false).unwrap();
        for value in [
            EncodedValue::encode(&BlankStub(0, "one")).unwrap(),
            EncodedValue::encode(&BlankStub(1, "missing")).unwrap(),
            malformed.clone(),
        ] {
            seed(TABLE_BLANKS, "a", value);
            assert!(matches!(open(), Err(StoreError::Corrupt(_))));
        }
        seed(
            TABLE_BLANKS,
            "a",
            EncodedValue::encode(&BlankStub(1, "one")).unwrap(),
        );
        seed(TABLE_TEMPLATES, "one", malformed);
        assert!(matches!(open(), Err(StoreError::Corrupt(_))));
    }

    #[test]
    fn compact_blanks_exclude_fields_absent_from_the_template() {
        use rsi_agent_session_protocol::{
            DelegationPolicy, InitialOutputContract, MessageId, OutputContract,
            SessionProtectionScope,
        };
        let header = test_header("root");
        assert!(is_eligible_ordinary_root(&header));
        let protection = SessionProtectionScope::new("fixture", "owner").unwrap();
        let policy = DelegationPolicy::freeze(None, BTreeSet::new(), None).unwrap();
        let output = InitialOutputContract {
            message_id: MessageId::new("message").unwrap(),
            contract: OutputContract::from_model_schema(
                serde_json::json!({"type":"object","properties":{}}),
            )
            .unwrap(),
        };
        for candidate in [
            header.clone().with_protection(protection).unwrap(),
            header
                .clone()
                .with_spawn_bindings(Some(policy), None, None)
                .unwrap(),
            header
                .with_spawn_bindings(None, None, Some(output))
                .unwrap(),
        ] {
            assert!(!is_eligible_ordinary_root(&candidate));
        }
    }

    async fn check_blank_views(
        reopened: &SqliteStore,
        first: &SessionHeader,
        second: &SessionHeader,
    ) {
        let id1 = first.session_id();
        let id2 = second.session_id();
        let s1 = reopened.session_summary(id1).await.unwrap();
        assert!(s1.is_blank());
        assert_eq!(s1.header, *first);
        assert!(matches!(
            reopened.header(id1).await,
            Err(StoreError::NotFound(_))
        ));

        let activity = reopened
            .list_session_activity(&ExecutionLocations::all(), ActivityScope::All, None, 10)
            .await
            .unwrap();
        assert_eq!(activity.sessions.len(), 2);
        assert_eq!(activity.sessions[0].session_id, *id2);
        assert_eq!(activity.sessions[1].session_id, *id1);

        let recent = reopened
            .list_recent_sessions(&ExecutionLocations::all(), None, 10, None)
            .await
            .unwrap();
        assert_eq!(recent.sessions.len(), 2);
        assert_eq!(recent.sessions[0].header, *second);
        assert_eq!(recent.sessions[1].header, *first);

        let listed = reopened.list_sessions(None, 10).await.unwrap();
        let ids = [id1.clone(), id2.clone()];
        assert_eq!(listed.sessions, ids);

        let access = reopened.session_access(&ids).await.unwrap();
        assert!(access.iter().all(Result::is_ok));

        let cuts = reopened.session_activity_cuts(&ids).await.unwrap();
        assert_eq!(cuts[0].as_ref().unwrap().durable_fact_seq, 0);
        assert_eq!(cuts[1].as_ref().unwrap().durable_fact_seq, 0);

        let page = reopened.read_facts(id1, 0, 10, 64 * 1024).await.unwrap();
        assert!(page.facts.is_empty());
        assert_eq!(page.durable_seq, 0);
    }

    async fn check_blank_without_catalog_reader(reopened: &SqliteStore, header: &SessionHeader) {
        let id = header.session_id();
        // The compact Session has no dependency on the readers serving the catalog.
        let readers = reopened
            .inner
            .reader_admission
            .acquire_many(2)
            .await
            .unwrap();
        let reads = async {
            let _proof = reopened.prepare_session(id).await.unwrap();
            assert_eq!(
                reopened
                    .read_inbox_control_state(id, true)
                    .await
                    .unwrap()
                    .durable_fact_seq,
                0
            );
            assert_eq!(
                reopened
                    .checkpoint_target(id, &TurnId::new("missing").unwrap(), 0, 1, 1)
                    .await
                    .unwrap(),
                None
            );
            let one = std::slice::from_ref(id);
            assert!(
                reopened.session_access(one).await.unwrap()[0]
                    .as_ref()
                    .unwrap()
                    .before_first_turn
            );
            assert!(reopened.session_activity_summaries(one).await.unwrap()[0].is_some());
            assert_eq!(
                reopened.session_activity_cuts(one).await.unwrap()[0]
                    .as_ref()
                    .unwrap()
                    .durable_fact_seq,
                0
            );
            assert_eq!(
                reopened
                    .read_history_fact_windows(vec![(id.clone(), 0)], 1, 4096)
                    .await
                    .unwrap()[0]
                    .as_ref()
                    .unwrap()
                    .durable_seq,
                0
            );
            assert_eq!(reopened.session_summary(id).await.unwrap().header, *header);
            assert!(matches!(
                reopened.header(id).await,
                Err(StoreError::NotFound(_))
            ));
            assert_eq!(reopened.inspect_session(id).await.unwrap().header, *header);
            assert_eq!(
                reopened.read_watermarks(id).await.unwrap().durable_fact_seq,
                0
            );
            assert!(
                reopened
                    .read_facts(id, 0, 1, 4096)
                    .await
                    .unwrap()
                    .facts
                    .is_empty()
            );
            assert!(matches!(
                reopened.read_controls(id, 1, 1, 4096).await,
                Err(StoreError::Invalid(_))
            ));
            assert_eq!(reopened.queue_mutation_count(id).await.unwrap(), 0);
            assert!(
                reopened
                    .list_agent_children(id, None, 1)
                    .await
                    .unwrap()
                    .children
                    .is_empty()
            );
        };
        assert!(
            std::pin::pin!(reads)
                .as_mut()
                .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
                .is_ready()
        );
        drop(readers);
    }

    #[tokio::test]
    async fn queued_validation_does_not_publish_a_compact_pin_as_a_catalog_proof() {
        let root = private_tempdir();
        let (_, records) = MemoryBlankUnit::new();
        let store = SqliteStore::open_with_blanks(root.path(), MemoryBlankUnit::open_from(records))
            .unwrap();
        store.inner.database().unwrap();
        let header = test_header("queued-blank");
        let id = header.session_id();
        let lane = store.inner.validation_admission.acquire().await.unwrap();
        let mut waiting = std::pin::pin!(store.validate_session(id));
        assert!(
            waiting
                .as_mut()
                .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
                .is_pending()
        );
        store.save_blank(header.clone(), None).await.unwrap();
        let _proof = store.prepare_session(id).await.unwrap();
        drop(lane);
        waiting.await.unwrap();
        assert!(
            store
                .inner
                .database()
                .unwrap()
                .validation_reader
                .lock()
                .unwrap()
                .is_none()
        );
        check_blank_without_catalog_reader(&store, &header).await;
    }

    #[tokio::test]
    async fn history_pins_the_catalog_before_releasing_compact_membership_and_decoding() {
        let root = private_tempdir();
        let (_, records) = MemoryBlankUnit::new();
        let store = SqliteStore::open_with_blanks(root.path(), MemoryBlankUnit::open_from(records))
            .unwrap();
        let blank = test_header("draft");
        let draft = blank.session_id().clone();
        store.save_blank(blank, None).await.unwrap();
        let live = test_header("live");
        store
            .append(AppendBatch {
                session_id: live.session_id().clone(),
                expected_seq: 0,
                header: Some(live.clone()),
                facts: vec![test_fact(1).into()],
            })
            .await
            .unwrap();

        let database = root.path().join("sessions.sqlite3");
        let mut writer = Connection::open(&database).unwrap();
        writer
            .execute(r#"UPDATE sessions SET meta_json = '{"fs":"bad"}'"#, [])
            .unwrap();
        let mut reader = Connection::open(&database).unwrap();
        let snapshot = crate::read_snapshot(&mut reader).unwrap();
        let mut windows = crate::session_log::WindowReader::new(root.path(), &snapshot, 2).unwrap();
        let blanks = &store.inner.blanks;
        let promotion = crate::begin_write(&mut writer).unwrap();
        let promoted = blanks.promote(&promotion, [&draft]).unwrap();
        let view = blanks.view();
        assert!(view.contains(&draft));
        let first: Result<()> = windows.with_live(
            live.session_id(),
            || {
                drop(view);
                blanks.commit(promotion, &promoted).unwrap();
            },
            |_, _| panic!("malformed metadata reached Fact decoding"),
        );
        assert!(matches!(first, Err(StoreError::Corrupt(_))));
        assert!(!in_catalog(&snapshot, &draft).unwrap());
        assert!(in_catalog(&writer, &draft).unwrap());
        let empty = blanks.lookup();
        assert!(blanks.state.try_write().is_ok());
        assert!(!empty.contains(&draft));
    }

    #[tokio::test]
    async fn empty_lookup_skips_the_guard_but_a_catalog_snapshot_still_excludes_writes() {
        let (_, records) = MemoryBlankUnit::new();
        let blanks = BlankStore::from_opened(MemoryBlankUnit::open_from(records.clone())).unwrap();
        let header = test_header("empty");
        let id = header.session_id();
        {
            let empty = blanks.lookup();
            assert!(blanks.state.try_write().is_ok());
            assert!(!empty.contains(id));
            let snapshot = blanks.view();
            assert!(blanks.state.try_write().is_err());
            assert!(snapshot.is_empty());
        }
        blanks.save(header.clone()).await.unwrap();
        let reopened = BlankStore::from_opened(MemoryBlankUnit::open_from(records)).unwrap();
        for store in [&blanks, &reopened] {
            let view = store.lookup();
            assert!(store.state.try_write().is_err());
            assert_eq!(view.get(id), Some(&header));
        }
    }

    async fn check_mixed_reads(reopened: &SqliteStore, promoted: &SessionId, blank: &SessionId) {
        assert_eq!(
            reopened
                .read_watermarks(promoted)
                .await
                .unwrap()
                .durable_fact_seq,
            1
        );
        let unknown = SessionId::new("no-such-blank").unwrap();
        let mixed = [blank.clone(), promoted.clone(), unknown.clone()];
        let summaries = reopened.session_activity_summaries(&mixed).await.unwrap();
        assert_eq!(summaries[0].as_ref().unwrap().session_id, *blank);
        assert_eq!(summaries[1].as_ref().unwrap().session_id, *promoted);
        assert!(summaries[2].is_none());
        let access = reopened.session_access(&mixed).await.unwrap();
        assert!(access[0].as_ref().unwrap().before_first_turn);
        assert!(!access[1].as_ref().unwrap().before_first_turn);
        assert!(matches!(access[2], Err(StoreError::NotFound(_))));
        #[cfg(feature = "test-support")]
        {
            reopened.begin_store_measurements();
            assert_eq!(
                reopened.session_access(&mixed[..2]).await.unwrap(),
                access[..2]
            );
            assert!(reopened.take_store_measurements().reader.is_empty());
        }
        let cuts = reopened.session_activity_cuts(&mixed).await.unwrap();
        assert_eq!(cuts[0].as_ref().unwrap().durable_fact_seq, 0);
        assert_eq!(cuts[1].as_ref().unwrap().durable_fact_seq, 1);
        assert!(matches!(cuts[2], Err(StoreError::NotFound(_))));
        let windows = reopened
            .read_history_fact_windows(mixed.into_iter().map(|id| (id, 0)).collect(), 1, 4096)
            .await
            .unwrap();
        assert_eq!(windows[0].as_ref().unwrap().durable_seq, 0);
        assert_eq!(windows[1].as_ref().unwrap().durable_seq, 1);
        assert!(matches!(windows[2], Err(StoreError::NotFound(_))));
        assert!(matches!(
            reopened.read_watermarks(&unknown).await,
            Err(StoreError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn deferred_blanks_avoid_sqlite_creation_under_110b_delta_and_survive_reopen() {
        let root = private_tempdir();
        let (_, records) = MemoryBlankUnit::new();
        let store =
            SqliteStore::open_with_blanks(root.path(), MemoryBlankUnit::open_from(records.clone()))
                .unwrap();

        let id1 = SessionId::new("550e8400-e29b-41d4-a716-446655440001").unwrap();
        let id2 = SessionId::new("550e8400-e29b-41d4-a716-446655440002").unwrap();
        let h1 = test_header(id1.as_str());
        let h2 = SessionHeader::new(
            id2.clone(),
            h1.created_at_ms() + 10,
            h1.coordinates().clone(),
            h1.agent_preset_id().clone(),
            h1.settings().clone(),
        )
        .unwrap();

        let empty_epoch = store.history_write_epoch();
        store.save_blank(h1.clone(), None).await.unwrap();
        let after_first_bytes = MemoryBlankUnit::logical_json_bytes(&records);
        assert!(
            !root.path().join("sessions.sqlite3").exists(),
            "first blank must not create sessions.sqlite3"
        );

        store.save_blank(h2.clone(), None).await.unwrap();
        let after_second_bytes = MemoryBlankUnit::logical_json_bytes(&records);
        let second_delta = after_second_bytes.saturating_sub(after_first_bytes);
        assert!(
            second_delta <= 110,
            "second UUIDv4 blank logical delta {second_delta} B exceeded 110 B"
        );
        assert!(
            !root.path().join("sessions.sqlite3").exists(),
            "second blank must not create sessions.sqlite3"
        );

        // Preset change on blank 1 stays in blank unit without creating SQLite.
        let h1_preset2 = h1
            .clone()
            .with_agent_preset_id(AgentPresetId::new("second").unwrap())
            .unwrap();
        store
            .save_blank(h1_preset2.clone(), Some(h1.agent_preset_id().clone()))
            .await
            .unwrap();
        assert!(!root.path().join("sessions.sqlite3").exists());
        assert_eq!(store.history_write_epoch(), empty_epoch);
        drop(store);

        // Reopen without SQLite; all metadata/read/list APIs see both blanks seamlessly.
        let reopened =
            SqliteStore::open_with_blanks(root.path(), MemoryBlankUnit::open_from(records.clone()))
                .unwrap();
        assert!(!root.path().join("sessions.sqlite3").exists());

        check_blank_views(&reopened, &h1_preset2, &h2).await;
        let _lease = reopened.prepare_session(&id1).await.unwrap();
        assert!(!root.path().join("sessions.sqlite3").exists());

        let append = |header| AppendBatch {
            session_id: id1.clone(),
            expected_seq: 0,
            header,
            facts: vec![Arc::new(test_fact(1))],
        };
        for header in [None, Some(h1)] {
            assert!(reopened.append(append(header)).await.is_err());
        }
        let before_promotion = reopened.history_write_epoch().unwrap();
        // Matching header atomically promotes blank 1 to SQLite and prunes its stub,
        // while blank 2 remains in the blank unit.
        reopened
            .append(append(Some(h1_preset2.clone())))
            .await
            .unwrap();
        let after_promotion = reopened.history_write_epoch().unwrap();
        assert!(after_promotion > before_promotion);
        reopened.with_writer(|_| Ok(())).await.unwrap();
        assert_eq!(reopened.history_write_epoch(), Some(after_promotion));
        assert_eq!(reopened.header(&id1).await.unwrap(), h1_preset2);
        assert!(reopened.inner.blanks.get(&id1).is_none());
        assert!(reopened.inner.blanks.get(&id2).is_some());

        check_blank_without_catalog_reader(&reopened, &h2).await;
        check_mixed_reads(&reopened, &id1, &id2).await;
        assert!(
            !records
                .lock()
                .unwrap()
                .contains_key(&Address::record(TABLE_BLANKS, id1.as_str()).unwrap())
        );
        assert!(
            records
                .lock()
                .unwrap()
                .contains_key(&Address::record(TABLE_BLANKS, id2.as_str()).unwrap())
        );

        // Mixed listing merges SQLite (id1) and blank unit (id2) cleanly.
        let mixed = reopened.list_sessions(None, 10).await.unwrap();
        assert_eq!(mixed.sessions, vec![id1, id2]);
    }

    #[tokio::test]
    async fn failed_promotion_commit_exposes_only_the_catalog_outcome() {
        for published in [false, true] {
            let root = private_tempdir();
            let (_, records) = MemoryBlankUnit::new();
            let open = || {
                SqliteStore::open_with_blanks(
                    root.path(),
                    MemoryBlankUnit::open_from(records.clone()),
                )
                .unwrap()
            };
            let store = open();
            let header = test_header("uncertain-promotion");
            let id = header.session_id().clone();
            store.save_blank(header.clone(), None).await.unwrap();
            if published {
                crate::tests::fail_commit_notification(&store);
            } else {
                crate::tests::refuse_commit(&store);
            }
            let error = store
                .append(AppendBatch {
                    session_id: id.clone(),
                    expected_seq: 0,
                    header: Some(header),
                    facts: vec![test_fact(1).into()],
                })
                .await
                .unwrap_err();
            assert!(matches!(error, StoreError::Io(_)), "{error:?}");
            let current = store.read_facts(&id, 0, 1, 1 << 20).await.unwrap();
            assert_eq!(current.facts.len(), usize::from(published));
            assert_eq!(store.inner.blanks.contains(&id), !published);
            drop(store);
            let reopened = open();
            assert_eq!(
                reopened.read_facts(&id, 0, 1, 1 << 20).await.unwrap().facts,
                current.facts
            );
        }
    }

    #[tokio::test]
    async fn recent_pages_decode_only_headers_selected_after_merging_blanks() {
        let root = private_tempdir();
        let (_, records) = MemoryBlankUnit::new();
        let store = SqliteStore::open_with_blanks(root.path(), MemoryBlankUnit::open_from(records))
            .unwrap();
        crate::tests::seed_session(&store, "a").await;
        let blank = test_header("b");
        store.save_blank(blank.clone(), None).await.unwrap();
        Connection::open(root.path().join("sessions.sqlite3"))
            .unwrap()
            .execute("UPDATE sessions SET header_json = '{}'", [])
            .unwrap();

        let locations = ExecutionLocations::all();
        let first = store
            .list_recent_sessions(&locations, None, 1, None)
            .await
            .unwrap();
        assert_eq!(first.sessions[0].header, blank);
        assert!(first.has_more);
        let cursor = first.sessions[0].cursor();
        assert!(matches!(
            store
                .list_recent_sessions(&locations, Some(&cursor), 1, None)
                .await,
            Err(StoreError::Corrupt(_))
        ));
    }

    #[tokio::test]
    async fn mixed_pages_break_timestamp_ties_across_compact_and_catalog_rows() {
        let root = private_tempdir();
        let (_, records) = MemoryBlankUnit::new();
        let store = SqliteStore::open_with_blanks(root.path(), MemoryBlankUnit::open_from(records))
            .unwrap();
        let locations = ExecutionLocations::all();
        let mut ids = Vec::new();
        for n in 0..7 {
            let header = test_header(&format!("session-{n}"));
            let session_id = header.session_id().clone();
            ids.push(session_id.clone());
            store.save_blank(header.clone(), None).await.unwrap();
            if n % 2 == 1 {
                store
                    .append(AppendBatch {
                        session_id,
                        expected_seq: 0,
                        header: Some(header),
                        facts: vec![Arc::new(test_fact(1))],
                    })
                    .await
                    .unwrap();
            }
        }
        let mut after_id = None;
        let mut after_recent = None;
        let mut after_activity = None;
        for (offset, expected) in ids.chunks(3).enumerate() {
            let listed = store.list_sessions(after_id.as_ref(), 3).await.unwrap();
            assert_eq!(listed.sessions, expected);
            after_id = listed.sessions.last().cloned();
            let recent = store
                .list_recent_sessions(&locations, after_recent.as_ref(), 3, None)
                .await
                .unwrap();
            let activity = store
                .list_session_activity(&locations, ActivityScope::All, after_activity.as_ref(), 3)
                .await
                .unwrap();
            let descending = ids.iter().rev().skip(offset * 3).take(3);
            assert!(
                recent
                    .sessions
                    .iter()
                    .map(|r| r.header.session_id())
                    .eq(descending.clone())
            );
            assert!(
                activity
                    .sessions
                    .iter()
                    .map(|r| &r.session_id)
                    .eq(descending)
            );
            assert_eq!(activity.newest.unwrap().session_id, ids[6]);
            assert_eq!(
                [listed.has_more, recent.has_more, activity.has_more],
                [offset < 2; 3]
            );
            after_recent = recent.sessions.last().map(StoreRecentSession::cursor);
            after_activity = activity.sessions.last().map(StoreActivityRow::cursor);
        }
        let empty = store
            .list_session_activity(&locations, ActivityScope::All, after_activity.as_ref(), 3)
            .await
            .unwrap();
        let newest = test_header(ids[6].as_str());
        let blanks = store
            .list_session_activity(
                &locations,
                ActivityScope::WorkspaceWithoutFacts(newest.coordinates()),
                empty.newest.as_ref(),
                2,
            )
            .await
            .unwrap();
        assert_eq!(blanks.newest, empty.newest);
        assert_eq!(blanks.sessions[0].session_id, ids[4]);
        assert_eq!(blanks.sessions[1].session_id, ids[2]);
        assert!(blanks.has_more);
        assert_eq!(empty.newest.unwrap().session_id, ids[6]);
        assert!(empty.sessions.is_empty() && !empty.has_more);
        let rsi_agent_store_protocol::StoreOrderSeed::Available { members, .. } =
            store.session_order_seed(&locations, None).await.unwrap()
        else {
            panic!("small selection")
        };
        assert!(members.iter().map(|m| &m.session).eq(&ids));
    }

    async fn check_child_promotes_parent(store: &SqliteStore, parent: &SessionHeader) {
        // Saving a plugin child promotes its blank parent atomically.
        let child = parent
            .plugin_child(
                SessionId::new("blank-child").unwrap(),
                parent.created_at_ms() + 1,
                AgentPath::new(vec![1]).unwrap(),
                "worker".into(),
                ExecutionOwner::Plugin {
                    session_id: parent.session_id().clone(),
                    plugin: "@example/reviewer".into(),
                    tool: None,
                },
                PluginChildTarget {
                    offered_tools: None,
                    coordinates: None,
                    preset: None,
                    selection: ModelSelection::baseline(parent.settings()),
                },
            )
            .unwrap();
        // The root and parent are the same compact Session. Check activity
        // against the tentative promotion before allowing it to become durable.
        let commit = rsi_agent_store_protocol::AtomicAgentCommit {
            sessions: vec![rsi_agent_store_protocol::AtomicSessionAppend {
                session_id: child.session_id().clone(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: Some(child.clone()),
                facts: vec![test_fact(1).into()],
                controls: Vec::new(),
            }],
            required_active_activations: Vec::new(),
            quiescent_descendants_of: Some(parent.session_id().clone().into()),
        };
        assert!(matches!(
            store.commit_agent(commit).await,
            Err(StoreError::SessionNotQuiescent { session }) if session == child.session_id().as_str()
        ));
        assert!(store.inner.blanks.contains(parent.session_id()));
        assert!(matches!(
            store.header(child.session_id()).await,
            Err(StoreError::NotFound(_))
        ));

        store.save_blank(child.clone(), None).await.unwrap();
        assert!(store.inner.blanks.get(parent.session_id()).is_none());
        let tree = store
            .read_agent_subtree_snapshot(parent.session_id())
            .await
            .unwrap();
        assert_eq!(tree.descendants.len(), 1);
        assert_eq!(tree.descendants[0].status.session_id, *child.session_id());
    }

    #[tokio::test]
    async fn failed_catalog_snapshot_leaves_every_compact_entry_available() {
        use rusqlite::hooks::{AuthAction, AuthContext, Authorization, TransactionOperation};

        let root = private_tempdir();
        let store = SqliteStore::open(root.path()).unwrap();
        let promoted = test_header("promoted");
        let compact = test_header("compact");
        store.save_blank(promoted.clone(), None).await.unwrap();
        let (_, records) = MemoryBlankUnit::new();
        let blanks = BlankStore::from_opened(MemoryBlankUnit::open_from(records)).unwrap();
        blanks.save(promoted.clone()).await.unwrap();
        blanks.save(compact.clone()).await.unwrap();
        store
            .with_writer(move |db| {
                // Permit the read and rollback, but refuse transaction completion.
                db.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
                    AuthAction::Transaction { operation }
                        if !matches!(
                            operation,
                            TransactionOperation::Begin | TransactionOperation::Rollback
                        ) =>
                    {
                        Authorization::Deny
                    }
                    _ => Authorization::Allow,
                }))
                .unwrap();
                assert!(blanks.reconcile_with_sqlite(db).is_err());
                assert!(db.is_autocommit());
                assert!(blanks.contains(promoted.session_id()));
                assert!(blanks.contains(compact.session_id()));
                assert!(blanks.state.read().unwrap().pending_prunes.is_empty());

                db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)
                    .unwrap();
                assert!(blanks.reconcile_with_sqlite(db)?);
                assert!(!blanks.contains(promoted.session_id()));
                assert!(blanks.contains(compact.session_id()));
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn blank_parent_promotes_for_plugin_child_and_purge_and_crash_recovery_prefers_sqlite() {
        let root = private_tempdir();
        let (_, records) = MemoryBlankUnit::new();
        let store =
            SqliteStore::open_with_blanks(root.path(), MemoryBlankUnit::open_from(records.clone()))
                .unwrap();

        let parent = test_header("blank-parent");
        let to_purge = test_header("blank-purge");
        store.save_blank(parent.clone(), None).await.unwrap();
        store.save_blank(to_purge.clone(), None).await.unwrap();
        assert!(!root.path().join("sessions.sqlite3").exists());

        // Preview purge works before SQLite is created!
        let purge_req = PurgeRequest {
            operation_id: MaintenanceOperationId::new("op-purge-blank").unwrap(),
            targets: vec![PurgeTarget {
                session_id: to_purge.session_id().clone(),
                header_sha256: to_purge.fingerprint().to_owned(),
                fact_seq: 0,
                control_seq: 0,
            }],
        };
        let preview = store.preview_purge(&purge_req).await.unwrap();
        assert!(preview.blockers.is_empty());
        assert!(!root.path().join("sessions.sqlite3").exists());

        check_child_promotes_parent(&store, &parent).await;
        // Begin & complete purge of the second blank session.
        let started = store.begin_purge(purge_req).await.unwrap().unwrap();
        assert!(!started.complete);
        let finished = store.purge_batch("op-purge-blank").await.unwrap();
        assert!(finished.complete);
        assert!(matches!(
            store.session_summary(to_purge.session_id()).await,
            Err(StoreError::NotFound(_))
        ));

        // Simulate crash before stub prune: re-inject stale stubs for both promoted parent
        // and tombstoned session, then reopen; SQLite must win over both!
        let stale_tpl = EncodedValue::encode(&BlankTemplate {
            c: parent.coordinates().clone(),
            p: parent.agent_preset_id().clone(),
            s: parent.settings().clone(),
        })
        .unwrap();
        {
            let mut guard = records.lock().unwrap();
            guard.insert(
                Address::record(TABLE_TEMPLATES, "stale000").unwrap(),
                stale_tpl,
            );
            for header in [&parent, &to_purge] {
                guard.insert(
                    Address::record(TABLE_BLANKS, header.session_id().as_str()).unwrap(),
                    EncodedValue::encode(&BlankStub(header.created_at_ms(), "stale000")).unwrap(),
                );
            }
        }
        drop(store);

        let reopened =
            SqliteStore::open_with_blanks(root.path(), MemoryBlankUnit::open_from(records.clone()))
                .unwrap();
        assert!(reopened.inner.blanks.get(parent.session_id()).is_none());
        assert!(reopened.inner.blanks.get(to_purge.session_id()).is_none());
        assert!(matches!(
            reopened.session_summary(to_purge.session_id()).await,
            Err(StoreError::NotFound(_))
        ));
        assert!(matches!(
            reopened.save_blank(to_purge, None).await,
            Err(StoreError::NotFound(_))
        ));
        reopened.inner.blanks.flush_prunes().await;
        assert!(records.lock().unwrap().is_empty());
    }
}
