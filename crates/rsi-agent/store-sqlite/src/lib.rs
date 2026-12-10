//! Exact-schema `SQLite` and filesystem-CAS Agent Store ordinary plugin.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;

/// Mechanical operation labels for diagnostic Store lane measurements.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "test-support", derive(serde::Serialize))]
#[cfg_attr(feature = "test-support", serde(rename_all = "snake_case"))]
pub enum StoreOperation {
    /// Other bounded read operations.
    Other,
    /// Immutable Header read.
    Header,
    /// Ordered location/protection batch.
    AccessBatch,
    /// Validated durable activity-cut batch.
    ActivityCuts,
    /// Bounded Fact page.
    FactPage,
    /// Bounded backward Fact suffix.
    FactSuffix,
    /// Current or historical domain-state page.
    DomainStates,
    /// Durable stream cursors.
    Watermarks,
    /// Writer operation.
    Write,
    /// Cold canonical-history validation.
    Validation,
    /// Content-addressed file operation.
    Cas,
}
use rsi_agent_session_protocol::{
    ActivationId, AgentControlRecord, AgentControlRecordBody, AgentMessage, AgentMessageSource,
    ForkTurnSelection, MAXIMUM_DURABLE_AGENT_TREE_NODES, MAXIMUM_SESSION_FACT_BYTES,
    MAXIMUM_SESSION_HEADER_BYTES, MessageDiscardReason, MessageId, MessageTarget, SessionFact,
    SessionFactBody, SessionHeader, SessionId, StepId, TurnId,
};
use rsi_agent_store_protocol::{
    AGENT_STORE_SCHEMA_VERSION, AppendBatch, AppendCommit, AtomicAgentCommit,
    AtomicAgentCommitResult, AtomicSessionAppend, CasObjectRef, MAXIMUM_CONTEXT_CHECKPOINT_BYTES,
    MAXIMUM_STORE_CAS_BYTES, MAXIMUM_STORE_CONTROL_PAGE_BYTES, MAXIMUM_STORE_MAILBOX_PAGE_BYTES,
    Result, SessionStore, SessionStoreContract, StoreActivationPhase, StoreActiveActivation,
    StoreAgentChild, StoreAgentChildPage, StoreAgentDescendantStatus, StoreAgentMailbox,
    StoreAgentMailboxSummary, StoreAgentMessage, StoreAgentMessageState, StoreAgentSessionStatus,
    StoreAgentSubtreeSnapshot, StoreBackwardFactPage, StoreControlPage, StoreError, StoreFactPage,
    StoreFactTurnRole, StoreForkBoundary, StoreOpenTurn, StoreOpenTurnPage, StoreReadyMessage,
    StoreReadyMessageCursor, StoreReadyMessagePage, StoreReadyRootPage, StoreRecentSession,
    StoreRecentSessionCursor, StoreRecentSessionPage, StoreSessionWatermarks, StoreTurnBoundary,
    StoreTurnFactPage, StoreWaitingActivationPage, StoredContextCheckpoint, WriteContextCheckpoint,
    validate_message_claim_fact, validate_read_limit, validate_session_read_limit,
};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
#[cfg(not(windows))]
use std::fs::OpenOptions;
use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);
const MAXIMUM_INDEXED_EXECUTION_OWNER_BYTES: usize = 4096;

const MAXIMUM_ORPHANED_CAS_STAGING_FILES: usize = 64;
const VALIDATED_SESSION_CACHE_CAPACITY: usize = 256;
const FORK_BOUNDARY_CACHE_CAPACITY: usize = 256;

const EXPECTED_TABLES: [(&str, &str); 14] = [
    (
        "sessions",
        "CREATE TABLE sessions (session_id TEXT PRIMARY KEY NOT NULL, created_at_ms INTEGER NOT NULL CHECK (created_at_ms > 0), header_json TEXT NOT NULL, prompt_title TEXT CHECK (octet_length(prompt_title) BETWEEN 1 AND 40), coordinates_key TEXT NOT NULL, last_activity_ms INTEGER NOT NULL CHECK (last_activity_ms >= created_at_ms), durable_seq INTEGER NOT NULL CHECK (durable_seq >= 0), control_seq INTEGER NOT NULL CHECK (control_seq >= 0), inbox_paused INTEGER NOT NULL DEFAULT 0 CHECK (inbox_paused IN (0, 1)), directory_control_seq INTEGER NOT NULL DEFAULT 0 CHECK (directory_control_seq >= 0), working_directory TEXT, last_settled_control_seq INTEGER NOT NULL DEFAULT 0 CHECK (last_settled_control_seq >= 0 AND last_settled_control_seq <= control_seq), log_bytes INTEGER NOT NULL DEFAULT 0 CHECK (log_bytes >= 0), session_index BLOB NOT NULL DEFAULT X'', tail_frame BLOB, ckpt_gen INTEGER NOT NULL DEFAULT 0 CHECK (ckpt_gen >= 0), ckpt_header_fingerprint TEXT, ckpt_through_seq INTEGER CHECK (ckpt_through_seq > 0), ckpt_encoded_bytes INTEGER CHECK (ckpt_encoded_bytes > 0), ckpt_uncompressed_bytes INTEGER CHECK (ckpt_uncompressed_bytes > ckpt_encoded_bytes), CHECK ((ckpt_gen = 0) = (ckpt_through_seq IS NULL)), CHECK ((ckpt_through_seq IS NULL) = (ckpt_header_fingerprint IS NULL AND ckpt_encoded_bytes IS NULL))) STRICT, WITHOUT ROWID",
    ),
    (
        "session_index_pages",
        "CREATE TABLE session_index_pages (session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE RESTRICT, page_seq INTEGER NOT NULL CHECK (page_seq >= 0), first_fact_seq INTEGER NOT NULL CHECK (first_fact_seq >= 0), end_fact_seq INTEGER NOT NULL CHECK (end_fact_seq >= first_fact_seq), first_control_seq INTEGER NOT NULL CHECK (first_control_seq >= 0), end_control_seq INTEGER NOT NULL CHECK (end_control_seq >= first_control_seq), page_blob BLOB NOT NULL, PRIMARY KEY (session_id, page_seq)) STRICT, WITHOUT ROWID",
    ),
    (
        "open_turns",
        "CREATE TABLE open_turns (session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE RESTRICT, accepted_seq INTEGER NOT NULL CHECK (accepted_seq > 0), turn_id TEXT NOT NULL, PRIMARY KEY (session_id, accepted_seq), UNIQUE (session_id, turn_id)) STRICT, WITHOUT ROWID",
    ),
    (
        "pending_messages",
        "CREATE TABLE pending_messages (session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE RESTRICT, message_id TEXT NOT NULL, accepted_control_seq INTEGER NOT NULL CHECK (accepted_control_seq > 0), root_session_id TEXT NOT NULL, message_source TEXT NOT NULL, command_key TEXT, ready_control_seq INTEGER CHECK (ready_control_seq > 0), ready_timestamp_ms INTEGER CHECK (ready_timestamp_ms > 0) CHECK ((ready_control_seq IS NULL) = (ready_timestamp_ms IS NULL)), delivery TEXT NOT NULL CHECK (delivery IN ('next_turn', 'next_step', 'steer')), bound_turn_id TEXT, accepted_timestamp_ms INTEGER NOT NULL CHECK (accepted_timestamp_ms > 0), queue_slot_id TEXT NOT NULL, queue_timestamp_ms INTEGER NOT NULL CHECK (queue_timestamp_ms > 0), queue_control_seq INTEGER NOT NULL CHECK (queue_control_seq > 0 AND queue_control_seq <= accepted_control_seq), has_turn_options INTEGER NOT NULL CHECK (has_turn_options IN (0, 1)), PRIMARY KEY (session_id, message_id), UNIQUE (session_id, accepted_control_seq)) STRICT, WITHOUT ROWID",
    ),
    (
        "agent_nodes",
        "CREATE TABLE agent_nodes (session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(session_id) ON DELETE RESTRICT, root_session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE RESTRICT, parent_session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE RESTRICT, path_json TEXT NOT NULL, task_name TEXT NOT NULL, execution_owner_json TEXT NOT NULL, UNIQUE (parent_session_id, task_name)) STRICT, WITHOUT ROWID",
    ),
    (
        "active_activations",
        "CREATE TABLE active_activations (session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(session_id) ON DELETE RESTRICT, activation_id TEXT NOT NULL, parent_session_id TEXT, turn_id TEXT, phase TEXT NOT NULL CHECK (phase IN ('running', 'parked', 'waiting')), completion_reserved_bytes INTEGER CHECK (completion_reserved_bytes > 0), completion_to_program INTEGER NOT NULL DEFAULT 0 CHECK (completion_to_program IN (0, 1))) STRICT, WITHOUT ROWID",
    ),
    (
        "domain_heads",
        "CREATE TABLE domain_heads (session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE RESTRICT, domain_id TEXT NOT NULL, control_seq INTEGER NOT NULL CHECK (control_seq > 0), update_index INTEGER NOT NULL CHECK (update_index >= 0 AND update_index < 64), codec_version INTEGER NOT NULL CHECK (codec_version > 0), revision INTEGER NOT NULL CHECK (revision > 0), snapshot_bytes INTEGER NOT NULL CHECK (snapshot_bytes > 0), PRIMARY KEY (session_id, domain_id)) STRICT, WITHOUT ROWID",
    ),
    (
        "active_programs",
        "CREATE TABLE active_programs (session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE RESTRICT, run_id TEXT NOT NULL, creator_turn_id TEXT NOT NULL, PRIMARY KEY (session_id, run_id), UNIQUE (session_id, creator_turn_id)) STRICT, WITHOUT ROWID",
    ),
    (
        "reference_edges",
        "CREATE TABLE reference_edges (session_id TEXT NOT NULL, stream TEXT NOT NULL CHECK (stream IN ('header','fact','control')), seq INTEGER NOT NULL CHECK(seq >= 0), target_kind TEXT NOT NULL CHECK (target_kind IN ('session', 'cas')), target_id TEXT NOT NULL, target_bytes INTEGER NOT NULL CHECK (target_bytes >= 0), PRIMARY KEY (session_id, stream, seq, target_kind DESC, target_id)) STRICT, WITHOUT ROWID",
    ),
    (
        "purge_operations",
        "CREATE TABLE purge_operations (operation_id TEXT PRIMARY KEY NOT NULL, request_json TEXT NOT NULL, locations_json TEXT NOT NULL, locations_sha256 TEXT NOT NULL, complete INTEGER NOT NULL CHECK (complete IN (0, 1)), deleted_records INTEGER NOT NULL CHECK (deleted_records >= 0), deleted_payload_bytes INTEGER NOT NULL CHECK (deleted_payload_bytes >= 0)) STRICT, WITHOUT ROWID",
    ),
    (
        "session_tombstones",
        "CREATE TABLE session_tombstones (session_id TEXT PRIMARY KEY NOT NULL, operation_id TEXT NOT NULL REFERENCES purge_operations(operation_id) ON DELETE RESTRICT, state TEXT NOT NULL CHECK (state IN ('retiring', 'purged')), purged_fact_seq INTEGER NOT NULL DEFAULT 0 CHECK (purged_fact_seq >= 0), purged_control_seq INTEGER NOT NULL DEFAULT 0 CHECK (purged_control_seq >= 0)) STRICT, WITHOUT ROWID",
    ),
    (
        "pending_file_reclamations",
        "CREATE TABLE pending_file_reclamations (session_id TEXT NOT NULL, ckpt_gen INTEGER NOT NULL CHECK (ckpt_gen >= 0), operation_id TEXT REFERENCES purge_operations(operation_id) ON DELETE RESTRICT, PRIMARY KEY (session_id, ckpt_gen), CHECK (ckpt_gen > 0 OR operation_id IS NOT NULL)) STRICT, WITHOUT ROWID",
    ),
    (
        "cas_objects",
        "CREATE TABLE cas_objects (generation INTEGER NOT NULL DEFAULT 1 CHECK (generation > 0), sha256 TEXT PRIMARY KEY NOT NULL, byte_len INTEGER NOT NULL CHECK (byte_len > 0)) STRICT",
    ),
    (
        "cas_deletions",
        "CREATE TABLE cas_deletions (operation_id TEXT PRIMARY KEY NOT NULL, sha256 TEXT NOT NULL, byte_len INTEGER NOT NULL CHECK (byte_len > 0), generation INTEGER NOT NULL CHECK (generation > 0), state TEXT NOT NULL CHECK (state IN ('deleting', 'deleted')), UNIQUE (sha256, generation)) STRICT, WITHOUT ROWID",
    ),
];

const EXPECTED_INDEXES: [(&str, &str); 19] = [
    (
        "purge_operations_pending",
        "CREATE INDEX purge_operations_pending ON purge_operations(operation_id) WHERE complete=0",
    ),
    (
        "cas_deletions_pending",
        "CREATE INDEX cas_deletions_pending ON cas_deletions(operation_id) WHERE state='deleting'",
    ),
    (
        "operation_tombstones",
        "CREATE INDEX operation_tombstones ON session_tombstones(operation_id, session_id)",
    ),
    (
        "incoming_references",
        "CREATE INDEX incoming_references ON reference_edges(target_kind, target_id, session_id)",
    ),
    (
        "sessions_by_location_created",
        "CREATE INDEX sessions_by_location_created ON sessions (json_extract(coordinates_key, '$.location'), created_at_ms DESC, session_id DESC)",
    ),
    (
        "sessions_by_location_activity",
        "CREATE INDEX sessions_by_location_activity ON sessions (json_extract(coordinates_key, '$.location'), last_activity_ms DESC, session_id DESC)",
    ),
    (
        "sessions_by_location_id",
        "CREATE INDEX sessions_by_location_id ON sessions (json_extract(coordinates_key, '$.location'), session_id)",
    ),
    (
        "sessions_by_activity",
        "CREATE INDEX sessions_by_activity ON sessions (last_activity_ms DESC, session_id DESC)",
    ),
    (
        "sessions_by_coordinates_activity",
        "CREATE INDEX sessions_by_coordinates_activity ON sessions (coordinates_key, last_activity_ms DESC, session_id DESC)",
    ),
    (
        "sessions_by_coordinates_id",
        "CREATE INDEX sessions_by_coordinates_id ON sessions (coordinates_key, session_id)",
    ),
    (
        "sessions_by_created_at",
        "CREATE INDEX sessions_by_created_at ON sessions (created_at_ms DESC, session_id DESC)",
    ),
    (
        "pending_program_notices",
        "CREATE INDEX pending_program_notices ON pending_messages(session_id, message_id) WHERE message_source = 'program'",
    ),
    (
        "pending_messages_by_slot",
        "CREATE INDEX pending_messages_by_slot ON pending_messages (session_id, queue_slot_id, accepted_control_seq DESC)",
    ),
    (
        "active_activations_waiting",
        "CREATE INDEX active_activations_waiting ON active_activations (session_id) WHERE phase = 'waiting'",
    ),
    (
        "active_activations_by_parent",
        "CREATE INDEX active_activations_by_parent ON active_activations (parent_session_id, session_id) WHERE completion_reserved_bytes IS NOT NULL",
    ),
    (
        "ready_messages_by_sequence",
        "CREATE UNIQUE INDEX ready_messages_by_sequence ON pending_messages (session_id, ready_control_seq) WHERE ready_control_seq IS NOT NULL",
    ),
    (
        "ready_messages_by_root",
        "CREATE INDEX ready_messages_by_root ON pending_messages (root_session_id, ready_timestamp_ms, session_id, ready_control_seq) WHERE ready_control_seq IS NOT NULL",
    ),
    (
        "agent_nodes_by_parent",
        "CREATE INDEX agent_nodes_by_parent ON agent_nodes (parent_session_id, session_id)",
    ),
    (
        "agent_nodes_by_root_path",
        "CREATE UNIQUE INDEX agent_nodes_by_root_path ON agent_nodes (root_session_id, path_json)",
    ),
];

/// Explicit `SQLite` Store plugin configuration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SqliteStoreConfig {
    /// Absolute root owned by this Store instance.
    pub root: PathBuf,
    /// Optional `rsi-storage` backend name for compact 0-fact ordinary root blank Sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blank_backend: Option<String>,
}

impl SqliteStoreConfig {
    fn validate(&self) -> Result<()> {
        filesystem::normalized_root_path(&self.root)?;
        if let Some(backend) = &self.blank_backend {
            rsi_storage::validate_identifier("blank_backend", backend)
                .map_err(|error| StoreError::Invalid(error.to_string()))?;
        }
        Ok(())
    }
}

/// Open Store retaining the root writer lease through all clones and dispatched operations.
#[derive(Clone)]
pub struct SqliteStore {
    inner: Arc<StoreInner>,
}

#[cfg(any(test, feature = "test-support"))]
type FactPagePause = (
    tokio::sync::oneshot::Sender<()>,
    std::sync::mpsc::Receiver<()>,
);

#[derive(Clone, PartialEq, Eq)]
struct ForkBoundaryKey {
    session: SessionId,
    point: rsi_agent_session_protocol::ForkPoint,
    selection: ForkTurnSelection,
}
#[derive(Default)]
struct ForkBoundaryCache(VecDeque<(ForkBoundaryKey, StoreForkBoundary)>);
impl ForkBoundaryCache {
    fn get(&mut self, key: &ForkBoundaryKey) -> Option<StoreForkBoundary> {
        let index = self.0.iter().position(|(candidate, _)| candidate == key)?;
        let entry = self.0.remove(index)?;
        let boundary = entry.1.clone();
        self.0.push_back(entry);
        Some(boundary)
    }
    fn insert(&mut self, key: ForkBoundaryKey, boundary: StoreForkBoundary) {
        if self.0.len() == FORK_BOUNDARY_CACHE_CAPACITY {
            self.0.pop_front();
        }
        self.0.push_back((key, boundary));
    }
}

struct StoreInner {
    retirement_started: AtomicBool,
    reference_audit: std::sync::OnceLock<reference_validation::ReferenceAudit>,
    #[cfg(feature = "test-support")]
    purge_admission_fault: Mutex<Option<bool>>,
    #[cfg(feature = "test-support")]
    purge_admission_pause: Mutex<Option<FactPagePause>>,
    #[cfg(feature = "test-support")]
    purge_binding_fault: AtomicBool,
    #[cfg(test)]
    reference_audits: AtomicU64,
    cas_ownership: cas_ownership::Ownership,
    cas_publication: cas::Publication,
    verified_cas: Arc<cas::VerifiedCasCache>,
    catalog_epoch: AtomicU64,
    reader_epochs: [AtomicU64; 3],
    epoch_waiters: AtomicUsize,
    epoch_notify: (Mutex<()>, Condvar),
    #[cfg(test)]
    reader_snapshot_barrier: Mutex<Option<FactPagePause>>,
    connections: once_cell::sync::OnceCell<DatabaseConnections>,
    blanks: blanks::BlankStore,
    #[cfg(windows)]
    namespace: rsi_files_native_fs::NamespaceLease,
    writer_admission: Arc<Semaphore>,
    reader_admission: Arc<Semaphore>,
    validated_sessions: Arc<Mutex<ValidatedSessionCache>>,
    fork_boundaries: Mutex<ForkBoundaryCache>,
    #[cfg(test)]
    fork_resolutions: AtomicU64,
    #[cfg(test)]
    fork_barrier: Mutex<
        Option<(
            tokio::sync::oneshot::Sender<()>,
            std::sync::mpsc::Receiver<()>,
        )>,
    >,
    validation_admission: Arc<Semaphore>,
    cold_validation: cold_validation::ColdValidation,
    #[cfg(any(test, feature = "test-support"))]
    validation_vm_steps: Arc<AtomicU64>,
    pins: Mutex<BTreeMap<SessionId, std::sync::Weak<preparation::PinnedProof>>>,
    pin_admission: Arc<Semaphore>,
    #[cfg(test)]
    pin_entries_examined: AtomicU64,
    #[cfg(any(test, feature = "test-support"))]
    validation_runs: Arc<AtomicU64>,
    validation_queue_ns: AtomicU64,
    validation_work_ns: AtomicU64,
    #[cfg(any(test, feature = "test-support"))]
    fact_materializations: Arc<AtomicU64>,
    #[cfg(any(test, feature = "test-support"))]
    control_decodes: Arc<AtomicU64>,
    #[cfg(test)]
    admitted_control_decodes: Arc<AtomicU64>,
    #[cfg(any(test, feature = "test-support"))]
    validation_barrier: Mutex<
        Option<(
            tokio::sync::oneshot::Sender<()>,
            std::sync::mpsc::Receiver<()>,
        )>,
    >,
    #[cfg(feature = "test-support")]
    fact_page_barrier: Arc<Mutex<Option<FactPagePause>>>,
    #[cfg(test)]
    activity_cut_pause: Mutex<Option<FactPagePause>>,
    #[cfg(feature = "test-support")]
    reader_measurements: Arc<Mutex<Option<Vec<test_support::LaneMeasurement>>>>,
    #[cfg(feature = "test-support")]
    writer_measurements: Arc<Mutex<Option<Vec<test_support::LaneMeasurement>>>>,
    #[cfg(feature = "test-support")]
    validation_measurements: Arc<Mutex<Option<Vec<test_support::LaneMeasurement>>>>,
    #[cfg(feature = "test-support")]
    cas_measurements: Arc<Mutex<Option<Vec<test_support::LaneMeasurement>>>>,
    cas_admission: Arc<Semaphore>,
    cas_publication_admission: Arc<Semaphore>,
    root: Arc<PathBuf>,
    cas_dir: Arc<PathBuf>,
    _writer_lock: filesystem::WriterLease,
}

impl StoreInner {
    fn database(&self) -> Result<&DatabaseConnections> {
        self.connections.get_or_try_init(|| self.open_database())
    }

    pub(crate) fn promote_blanks_in_tx(
        &self,
        transaction: &Transaction<'_>,
        ids: &[SessionId],
    ) -> Result<Vec<SessionId>> {
        if !self.blanks.is_enabled() || ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut seen = BTreeSet::new();
        let mut promoted = Vec::new();
        for id in ids {
            if !seen.insert(id.clone()) {
                continue;
            }
            let Some(blank_header) = self.blanks.get(id) else {
                continue;
            };
            let exists: bool = transaction
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_id = ?1)",
                    [id.as_str()],
                    |row| row.get(0),
                )
                .map_err(sql_error)?;
            if exists {
                promoted.push(id.clone());
                continue;
            }
            let references = reference_index::Writer::new(transaction, id)?;
            append::insert_session(transaction, &blank_header, &references)?;
            promoted.push(id.clone());
        }
        Ok(promoted)
    }

    fn open_database(&self) -> Result<DatabaseConnections> {
        let root = self.root.as_path();
        let cas_dir = self.cas_dir.as_path();
        let database_path = root.join("sessions.sqlite3");
        #[cfg(windows)]
        let database = filesystem::private_file(&database_path, true).map_err(io_error)?;
        reject_symlink_if_present(&database_path, "SQLite database")?;
        let may_initialize = match fs::metadata(&database_path) {
            Ok(metadata) => metadata.len() == 0,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(error) => return Err(io_error(error)),
        };
        let validated_reader = if may_initialize {
            None
        } else {
            let mut reader = open_reader(&database_path)?;
            initialize_or_validate_schema(&mut reader, false)?;
            Some(reader)
        };
        prepare_owned_directory(cas_dir, "CAS directory")?;
        prepare_cas_staging_directory(&cas_dir.join("staging"))?;
        let mut writer_connection = Connection::open_with_flags(
            &database_path,
            OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(sql_error)?;
        if may_initialize {
            writer_connection
                .execute_batch("PRAGMA page_size = 512; PRAGMA auto_vacuum = INCREMENTAL;")
                .map_err(sql_error)?;
        }
        configure_writer(&writer_connection)?;
        if may_initialize {
            initialize_or_validate_schema(&mut writer_connection, true)?;
        }
        session_log::reconcile_staged_log_intents(root, &writer_connection)?;
        session_log::drain_null_operation_reclamations(&writer_connection, root)?;
        let reader_connection = if let Some(reader) = validated_reader {
            reader
        } else {
            open_reader(&database_path)?
        };
        let second_reader = open_reader(&database_path)?;
        #[cfg(windows)]
        self.namespace.sync_all().map_err(io_error)?;
        let retired = writer_connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM session_tombstones)",
                [],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        self.retirement_started.store(retired, Ordering::Release);
        Ok(DatabaseConnections {
            readers: Mutex::new(vec![(0, reader_connection), (1, second_reader)]),
            validation_reader: Mutex::new(None),
            writer: Mutex::new(Some(writer_connection)),
            #[cfg(windows)]
            _database: database,
        })
    }

    fn validation_reader(&self) -> Result<std::sync::MutexGuard<'_, Option<Connection>>> {
        let mut slot = self.database()?.validation_reader.lock().map_err(|_| {
            self.validation_admission.close();
            StoreError::Io("SQLite validation connection mutex was poisoned".into())
        })?;
        if slot.is_none() && !self.validation_admission.is_closed() {
            let connection = open_reader(&self.root.join("sessions.sqlite3"))?;
            connection
                .busy_timeout(Duration::from_millis(100))
                .map_err(sql_error)?;
            *slot = Some(connection);
        }
        Ok(slot)
    }

    pub(crate) fn enter_reader_epoch(&self, slot: usize) -> ReaderEpochGuard<'_> {
        loop {
            let epoch = self.catalog_epoch.load(Ordering::SeqCst);
            self.reader_epochs[slot].store(epoch, Ordering::SeqCst);
            if self.catalog_epoch.load(Ordering::SeqCst) == epoch {
                break;
            }
        }
        ReaderEpochGuard { owner: self, slot }
    }

    pub(crate) fn advance_catalog_epoch(&self) -> u64 {
        self.catalog_epoch.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(crate) fn wait_for_readers_past(&self, target_epoch: u64) {
        struct WaiterGuard<'a>(&'a AtomicUsize);
        impl Drop for WaiterGuard<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        self.epoch_waiters.fetch_add(1, Ordering::SeqCst);
        let _waiter = WaiterGuard(&self.epoch_waiters);
        let (lock, cvar) = &self.epoch_notify;
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while self.reader_epochs.iter().any(|slot| {
            let observed = slot.load(Ordering::SeqCst);
            observed != 0 && observed < target_epoch
        }) {
            guard = cvar
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

pub(crate) struct ReaderEpochGuard<'a> {
    owner: &'a StoreInner,
    slot: usize,
}

impl Drop for ReaderEpochGuard<'_> {
    fn drop(&mut self) {
        self.owner.reader_epochs[self.slot].store(0, Ordering::SeqCst);
        if self.owner.epoch_waiters.load(Ordering::SeqCst) > 0 {
            let _guard = self
                .owner
                .epoch_notify
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.owner.epoch_notify.1.notify_all();
        }
    }
}

impl Drop for StoreInner {
    fn drop(&mut self) {
        let Some(database) = self.connections.get_mut() else {
            return;
        };
        if let Ok(mut readers) = database.readers.lock() {
            readers.clear();
        }
        if let Ok(mut val_reader) = database.validation_reader.lock() {
            drop(val_reader.take());
        }
        if let Ok(mut guard) = database.writer.lock()
            && let Some(mut writer) = guard.take()
        {
            if !std::thread::panicking() && writer.is_autocommit() {
                let sealed = session_log::seal_all_open_tails(&mut writer, &self.root).unwrap_or(0);
                let _ = writer.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
                let drained = session_log::drain_null_operation_reclamations(&writer, &self.root)
                    .unwrap_or(0);
                if sealed > 0 || drained > 0 || writer.total_changes() > 0 {
                    let has_pending_retirements = writer
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM purge_operations WHERE complete=0)
                                 OR EXISTS(SELECT 1 FROM cas_deletions WHERE state='deleting')
                                 OR EXISTS(SELECT 1 FROM pending_file_reclamations)",
                            [],
                            |row| row.get::<_, bool>(0),
                        )
                        .unwrap_or(true);
                    if !has_pending_retirements
                        && let Ok(mut stmt) = writer.prepare("PRAGMA incremental_vacuum")
                        && let Ok(mut rows) = stmt.query([])
                    {
                        while let Ok(Some(_)) = rows.next() {}
                    }
                }
                let _ = writer.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
            }
            drop(writer);
        }
    }
}

struct DatabaseConnections {
    // Readers close before the final writer, which checkpoints the WAL.
    readers: Mutex<Vec<(usize, Connection)>>,
    validation_reader: Mutex<Option<Connection>>,
    writer: Mutex<Option<Connection>>,
    #[cfg(windows)]
    _database: File,
}

struct ReaderLease<'a> {
    slot: usize,
    connection: Option<Connection>,
    readers: &'a Mutex<Vec<(usize, Connection)>>,
    admission: &'a Semaphore,
}
impl Drop for ReaderLease<'_> {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            if std::thread::panicking() || !connection.is_autocommit() {
                self.admission.close();
            } else {
                match self.readers.lock() {
                    Ok(mut readers) => readers.push((self.slot, connection)),
                    Err(_) => self.admission.close(),
                }
            }
        }
    }
}
fn open_reader(path: &Path) -> Result<Connection> {
    let reader = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(sql_error)?;
    configure_reader(&reader)?;
    Ok(reader)
}

fn run_connection<T>(
    slot: &mut Option<Connection>,
    admission: &Semaphore,
    operation: impl FnOnce(&mut Connection) -> Result<T>,
) -> Result<T> {
    if admission.is_closed() {
        return Err(StoreError::Io("SQLite lane closed".into()));
    }
    let connection = slot
        .as_mut()
        .ok_or_else(|| StoreError::Io("SQLite connection closed".into()))?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| operation(connection)));
    if result.is_err() || !connection.is_autocommit() {
        admission.close();
        drop(slot.take());
        return Err(StoreError::Io(
            "SQLite worker left an unhealthy connection; lane closed".into(),
        ));
    }
    result.expect("panic handled")
}

#[derive(Debug, Default)]
struct ValidatedSessionCache {
    recent: VecDeque<SessionId>,
    reused: VecDeque<SessionId>,
    ghost: VecDeque<SessionId>,
    proofs: BTreeMap<SessionId, Arc<preparation::ValidatedSessionProof>>,
}

impl ValidatedSessionCache {
    fn len(&self) -> usize {
        self.recent.len() + self.reused.len()
    }

    fn touch(&mut self, session_id: &SessionId) -> bool {
        if let Some(index) = self
            .reused
            .iter()
            .position(|candidate| candidate == session_id)
        {
            let id = self.reused.remove(index).expect("located reused proof");
            self.reused.push_back(id);
            true
        } else {
            self.recent.contains(session_id)
        }
    }

    fn insert(&mut self, session_id: SessionId) -> Arc<preparation::ValidatedSessionProof> {
        if self.touch(&session_id) {
            return Arc::clone(
                self.proofs
                    .get(&session_id)
                    .expect("cached Session has a proof"),
            );
        }
        let returning = self
            .ghost
            .iter()
            .position(|candidate| candidate == &session_id);
        if let Some(index) = returning {
            self.ghost.remove(index);
        }
        if self.len() == VALIDATED_SESSION_CACHE_CAPACITY {
            if self.recent.len() > VALIDATED_SESSION_CACHE_CAPACITY / 4 || self.reused.is_empty() {
                let evicted = self
                    .recent
                    .pop_front()
                    .expect("full cache has recent proofs");
                if self.ghost.len() == VALIDATED_SESSION_CACHE_CAPACITY {
                    self.ghost.pop_front();
                }
                self.proofs.remove(&evicted);
                self.ghost.push_back(evicted);
            } else if let Some(evicted) = self.reused.pop_front() {
                self.proofs.remove(&evicted);
            }
        }
        let proof = Arc::new(preparation::ValidatedSessionProof);
        self.proofs.insert(session_id.clone(), Arc::clone(&proof));
        if returning.is_some() {
            self.reused.push_back(session_id);
        } else {
            self.recent.push_back(session_id);
        }
        proof
    }
}

impl std::fmt::Debug for SqliteStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SqliteStore")
            .field("root", &self.inner.root)
            .field("cas_dir", &self.inner.cas_dir)
            .finish_non_exhaustive()
    }
}

impl SqliteStore {
    /// Acquires the writer lease, recovering an existing catalog or deferring a new one.
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        Self::open_internal(root.as_ref(), blanks::BlankStore::disabled()).map(|(store, _)| store)
    }

    /// Acquires the writer lease with an opened `"rsi.agent.blanks"` unit on a `StorageHub` backend.
    pub fn open_with_blanks(
        root: impl AsRef<Path>,
        opened: rsi_storage::OpenedUnit,
    ) -> Result<Self> {
        let blanks = blanks::BlankStore::from_opened(opened)?;
        Self::open_internal(root.as_ref(), blanks).map(|(store, _)| store)
    }

    fn open_internal(root: &Path, blanks: blanks::BlankStore) -> Result<(Self, bool)> {
        let root = prepare_root(root)?;
        let writer_lock = acquire_writer_lock(&root)?;
        #[cfg(windows)]
        let namespace = filesystem::pin_store_root(&root)?;
        let cas_dir = root.join("cas");
        let store = Self {
            inner: Arc::new(StoreInner {
                retirement_started: AtomicBool::new(false),
                reference_audit: std::sync::OnceLock::new(),
                #[cfg(feature = "test-support")]
                purge_admission_fault: Mutex::new(None),
                #[cfg(feature = "test-support")]
                purge_admission_pause: Mutex::new(None),
                #[cfg(feature = "test-support")]
                purge_binding_fault: AtomicBool::new(false),
                #[cfg(test)]
                reference_audits: AtomicU64::new(0),
                cas_ownership: cas_ownership::Ownership::default(),
                cas_publication: cas::Publication::default(),
                verified_cas: Arc::new(cas::VerifiedCasCache::default()),
                catalog_epoch: AtomicU64::new(1),
                reader_epochs: std::array::from_fn(|_| AtomicU64::new(0)),
                epoch_waiters: AtomicUsize::new(0),
                epoch_notify: (Mutex::new(()), Condvar::new()),
                #[cfg(test)]
                reader_snapshot_barrier: Mutex::new(None),
                connections: once_cell::sync::OnceCell::new(),
                blanks,
                #[cfg(windows)]
                namespace,
                writer_admission: Arc::new(Semaphore::new(1)),
                reader_admission: Arc::new(Semaphore::new(2)),
                validated_sessions: Arc::new(Mutex::new(ValidatedSessionCache::default())),
                fork_boundaries: Mutex::new(ForkBoundaryCache::default()),
                #[cfg(test)]
                fork_resolutions: AtomicU64::new(0),
                #[cfg(test)]
                fork_barrier: Mutex::new(None),
                validation_admission: Arc::new(Semaphore::new(1)),
                cold_validation: cold_validation::ColdValidation::default(),
                #[cfg(any(test, feature = "test-support"))]
                validation_vm_steps: Arc::new(AtomicU64::new(0)),
                pins: Mutex::new(BTreeMap::new()),
                pin_admission: Arc::new(Semaphore::new(VALIDATED_SESSION_CACHE_CAPACITY)),
                #[cfg(test)]
                pin_entries_examined: AtomicU64::new(0),
                #[cfg(any(test, feature = "test-support"))]
                validation_runs: Arc::new(AtomicU64::new(0)),
                validation_queue_ns: AtomicU64::new(0),
                validation_work_ns: AtomicU64::new(0),
                #[cfg(any(test, feature = "test-support"))]
                fact_materializations: Arc::new(AtomicU64::new(0)),
                #[cfg(any(test, feature = "test-support"))]
                control_decodes: Arc::new(AtomicU64::new(0)),
                #[cfg(test)]
                admitted_control_decodes: Arc::new(AtomicU64::new(0)),
                #[cfg(any(test, feature = "test-support"))]
                validation_barrier: Mutex::new(None),
                #[cfg(feature = "test-support")]
                fact_page_barrier: Arc::new(Mutex::new(None)),
                #[cfg(test)]
                activity_cut_pause: Mutex::new(None),
                #[cfg(feature = "test-support")]
                reader_measurements: Arc::new(Mutex::new(None)),
                #[cfg(feature = "test-support")]
                writer_measurements: Arc::new(Mutex::new(None)),
                #[cfg(feature = "test-support")]
                validation_measurements: Arc::new(Mutex::new(None)),
                #[cfg(feature = "test-support")]
                cas_measurements: Arc::new(Mutex::new(None)),
                cas_admission: Arc::new(Semaphore::new(1)),
                cas_publication_admission: Arc::new(Semaphore::new(1)),
                root: Arc::new(root),
                cas_dir: Arc::new(cas_dir),
                _writer_lock: writer_lock,
            }),
        };
        let mut needs_prune = false;
        if !filesystem::empty_store_root(&store.inner.root)? {
            let db = store.inner.database()?;
            if store.inner.blanks.is_enabled() {
                let guard = db
                    .writer
                    .lock()
                    .map_err(|_| StoreError::Io("SQLite writer mutex was poisoned".into()))?;
                if let Some(connection) = guard.as_ref() {
                    needs_prune = store.inner.blanks.reconcile_with_sqlite(connection)?;
                }
            }
        }
        Ok((store, needs_prune))
    }

    fn initialize(root: &Path) -> Result<Self> {
        let store = Self::open(root)?;
        store.inner.database()?;
        Ok(store)
    }

    /// Verifies an existing Store without creating any database or CAS path.
    pub fn verify(root: impl AsRef<Path>) -> Result<()> {
        let Some(offline) = filesystem::open_offline_catalog(root.as_ref())? else {
            return Ok(());
        };
        offline_maintenance::require_settled(&offline.connection)?;
        session_log::reconcile_staged_log_intents(&offline.root, &offline.connection)?;
        reference_index::verify_database(&offline.root, &offline.connection)
    }

    async fn with_database<T, F>(
        admission: Arc<Semaphore>,
        closed_message: &'static str,
        kind: StoreOperation,
        #[cfg(feature = "test-support")] measurements: Option<
            Arc<Mutex<Option<Vec<test_support::LaneMeasurement>>>>,
        >,
        operation: F,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T> + Send + 'static,
    {
        #[cfg(not(feature = "test-support"))]
        let _ = kind;
        #[cfg(feature = "test-support")]
        let queued = std::time::Instant::now();
        let permit = admission
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| StoreError::Io(closed_message.into()))?;
        #[cfg(feature = "test-support")]
        let dispatched = std::time::Instant::now();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            #[cfg(feature = "test-support")]
            let measurement = test_support::LaneProbe::start(
                measurements,
                queued,
                dispatched,
                kind,
                std::any::type_name::<T>(),
            );
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation))
                .unwrap_or_else(|_| {
                    admission.close();
                    Err(StoreError::Io("SQLite worker panicked; lane closed".into()))
                });
            #[cfg(feature = "test-support")]
            drop(measurement);
            result
        })
        .await
        .map_err(|error| StoreError::Io(format!("SQLite worker failed: {error}")))?
    }

    async fn with_writer<T, F>(&self, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    {
        let owner = Arc::clone(&self.inner);
        Self::with_database(
            Arc::clone(&self.inner.writer_admission),
            "SQLite writer admission closed",
            StoreOperation::Write,
            #[cfg(feature = "test-support")]
            Some(self.inner.writer_measurements.clone()),
            move || {
                let mut connection = owner.database()?.writer.lock().map_err(|_| {
                    owner.writer_admission.close();
                    StoreError::Io("SQLite writer connection mutex was poisoned".into())
                })?;
                run_connection(&mut connection, &owner.writer_admission, |connection| {
                    #[cfg(test)]
                    let _admitted = session_log::AdmittedControlObserver::enter(
                        owner.admitted_control_decodes.clone(),
                    );
                    if let Some(audit) = owner.reference_audit.get() {
                        audit.check_cached(connection)?;
                    }
                    let result = operation(connection);
                    if connection.is_autocommit()
                        && let Some(audit) = owner.reference_audit.get()
                    {
                        audit.after_write(connection, result.is_ok())?;
                    }
                    result
                })
            },
        )
        .await
    }

    async fn with_reader<T, F>(&self, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    {
        self.with_reader_named(StoreOperation::Other, operation)
            .await
    }

    async fn with_reader_named<T, F>(&self, kind: StoreOperation, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    {
        let owner = Arc::clone(&self.inner);
        Self::with_database(
            Arc::clone(&self.inner.reader_admission),
            "SQLite reader admission closed",
            kind,
            #[cfg(feature = "test-support")]
            Some(self.inner.reader_measurements.clone()),
            move || {
                let readers = &owner.database()?.readers;
                let (slot, connection) = readers
                    .lock()
                    .map_err(|_| {
                        owner.reader_admission.close();
                        StoreError::Io("SQLite reader pool mutex was poisoned".into())
                    })?
                    .pop()
                    .ok_or_else(|| StoreError::Io("SQLite reader slot has no connection".into()))?;
                let mut lease = ReaderLease {
                    slot,
                    connection: Some(connection),
                    readers,
                    admission: &owner.reader_admission,
                };
                let _epoch_guard = owner.enter_reader_epoch(slot);
                run_connection(&mut lease.connection, &owner.reader_admission, operation)
            },
        )
        .await
    }

    fn mark_session_validated(&self, session_id: SessionId) {
        if let Ok(mut cache) = self.inner.validated_sessions.lock() {
            cache.insert(session_id);
        }
    }

    fn touch_validated_session(&self, session_id: &SessionId) -> bool {
        self.inner.touch_validated_session(session_id)
    }

    async fn ensure_session_validated(&self, session_id: &SessionId) -> Result<()> {
        self.session_proof(session_id).await.map(|_| ())
    }

    async fn with_subtree_reader<T, F>(
        &self,
        root: &SessionId,
        operation: F,
        tree_of: fn(&T) -> &StoreAgentSubtreeSnapshot,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>, StoreAgentSubtreeSnapshot) -> Result<T> + Send + 'static,
    {
        let candidate = root.clone();
        let owner = Arc::clone(&self.inner);
        let attempt = self
            .with_reader(move |connection| {
                let transaction = connection
                    .transaction_with_behavior(TransactionBehavior::Deferred)
                    .map_err(sql_error)?;
                let snapshot = session_store::read_agent_subtree(&transaction, &candidate)?;
                if !session_store::subtree_session_ids(&snapshot)
                    .all(|id| owner.touch_validated_session(id))
                {
                    return Ok(Err(operation));
                }
                let result = operation(&transaction, snapshot)?;
                transaction.commit().map_err(sql_error)?;
                Ok(Ok(result))
            })
            .await?;
        match attempt {
            Ok(result) => Ok(result),
            Err(operation) => {
                let candidate = root.clone();
                let owner = Arc::clone(&self.inner);
                let publishing = owner.clone();
                self.with_validation_publish(
                    move |transaction| {
                        let snapshot =
                            owner.read_validated_agent_subtree(transaction, &candidate)?;
                        operation(transaction, snapshot)
                    },
                    move |result| {
                        publishing.mark_subtree_validated(tree_of(&result));
                        Ok(result)
                    },
                )
                .await
            }
        }
    }

    async fn session_exists(&self, session_id: &SessionId) -> Result<bool> {
        if self.inner.blanks.contains(session_id) {
            return Ok(true);
        }
        if self.inner.connections.get().is_none() {
            return Ok(false);
        }
        let candidate = session_id.clone();
        self.with_reader(move |connection| {
            connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_id = ?1)",
                    [candidate.as_str()],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(sql_error)
        })
        .await
    }

    async fn with_cas<T, F>(&self, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T> + Send + 'static,
    {
        self.with_cas_lane(self.inner.cas_admission.clone(), operation)
            .await
    }
    async fn with_cas_lane<T, F>(&self, admission: Arc<Semaphore>, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T> + Send + 'static,
    {
        #[cfg(feature = "test-support")]
        let queued = std::time::Instant::now();
        let permit = admission
            .acquire_owned()
            .await
            .map_err(|_| StoreError::Io("CAS file admission closed".into()))?;
        #[cfg(feature = "test-support")]
        let dispatched = std::time::Instant::now();
        #[cfg(feature = "test-support")]
        let measurements = self.inner.cas_measurements.clone();
        let owner = Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || {
            let _owner = owner;
            let _permit = permit;
            #[cfg(feature = "test-support")]
            let measurement = test_support::LaneProbe::start(
                Some(measurements),
                queued,
                dispatched,
                StoreOperation::Cas,
                std::any::type_name::<T>(),
            );
            let result = operation();
            #[cfg(feature = "test-support")]
            drop(measurement);
            result
        })
        .await
        .map_err(|error| StoreError::Io(format!("CAS worker failed: {error}")))?
    }

    async fn with_cas_publication<T, F>(&self, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T> + Send + 'static,
    {
        self.with_cas_lane(self.inner.cas_publication_admission.clone(), operation)
            .await
    }
}

mod activity;
mod append;
mod backup;
mod blanks;
pub use backup::{StoreFootprint, backup_closed_store, store_footprint};
mod cas;
mod cas_gc;
mod cas_ownership;
mod cold_validation;
pub use cold_validation::ColdValidationMetrics;
mod domain;
mod feedback;
mod filesystem;
mod inspection;
pub use inspection::{
    CasInspectionCompletion, CasInspectionError, CasInspectionEvent, CasInspectionIssue,
    CasInspectionLocation, CasInspectionMode, CasInspectionStream, CasInspectionSummary,
};
mod maintenance;
mod offline_maintenance;
pub use offline_maintenance::CompactReceipt;
mod preparation;
mod program;
mod program_graph;
mod queue;
mod reference_index;
mod reference_validation;
mod reset;
pub use reset::{SqliteStoreResetError, SqliteStoreResetReceipt};
mod session_index_pages;
mod session_log;
mod session_store;
mod suffix;
#[cfg(feature = "test-support")]
pub mod test_support;
mod text;
mod validation;
mod window;
use text::{bounded_text, optional_text};

use append::{
    append_facts, apply_atomic_sqlite_append, validate_sqlite_activation_guards,
    validate_sqlite_quiescence_guard,
};
use cas::{
    decode_context_checkpoint, decode_json, decode_projected_json, decode_u64, encode_json,
    install_cas, io_error, sql_error, sqlite_u64, sync_directory, validate_sha256,
};
use filesystem::{
    acquire_writer_lock, configure_reader, configure_writer, prepare_cas_staging_directory,
    prepare_owned_directory, prepare_root, reject_symlink_if_present,
};
use validation::{
    initialize_or_validate_schema, pragma_user_version, read_session_header_row, validate_database,
    validate_schema_shape, validate_session,
};

/// Ordinary factory for one exact-root `SQLite` Agent Store.
#[derive(Clone, Debug, Default)]
pub struct SqliteStoreFactory {
    startup_failure: Arc<Mutex<Option<SqliteStoreStartupFailure>>>,
}

/// Safe startup diagnostic for the factory's direct composition owner.
#[derive(Clone, Debug)]
pub struct SqliteStoreStartupFailure {
    /// Configured root; display as an escaped path in a terminal diagnostic.
    pub root: PathBuf,
    /// Closed failure category without backend or stored text.
    pub kind: SqliteStoreStartupFailureKind,
}

/// Store-open failure facts that may cross a redacted Profile bootstrap boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SqliteStoreStartupFailureKind {
    /// The platform lacks a required native Store capability.
    Unsupported,
    /// The database uses an unsupported layout.
    SchemaMismatch {
        /// Schema required by this implementation.
        expected: u32,
        /// Schema observed on disk.
        actual: u32,
    },
    /// Another process owns the root.
    WriterLocked,
    /// Root or filesystem shape is invalid.
    Invalid,
    /// Existing metadata violates the current schema.
    Corrupt,
    /// A filesystem, database or worker operation failed.
    Io,
}

impl SqliteStoreFactory {
    /// Consumes this factory's latest activation failure, if any.
    pub fn take_startup_failure(&self) -> Option<SqliteStoreStartupFailure> {
        self.startup_failure.lock().ok()?.take()
    }
}

fn store_config_retained_bytes(config: &SqliteStoreConfig) -> rsi_meta::Result<usize> {
    std::mem::size_of::<SqliteStoreConfig>()
        .checked_add(config.root.as_os_str().len())
        .and_then(|bytes| bytes.checked_add(config.blank_backend.as_ref().map_or(0, String::len)))
        .ok_or_else(|| {
            MetaError::InvalidInput("SQLite Store retained byte count overflowed".into())
        })
}

#[async_trait]
impl PluginFactory for SqliteStoreFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config: SqliteStoreConfig = serde_json::from_value(desired.clone())
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        config.validate().map_err(|error| match error {
            StoreError::Unsupported(_) => MetaError::Activation(error.to_string()),
            _ => MetaError::InvalidInput(error.to_string()),
        })?;
        let has_blank_backend = config.blank_backend.is_some();
        let retained = store_config_retained_bytes(&config)?;
        let prepared = PreparedActivation::with_state(desired.clone(), config, retained);
        Ok(if has_blank_backend {
            prepared.requiring_local::<rsi_storage::StorageHubContract>()
        } else {
            prepared
        })
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        self.take_startup_failure();
        let config = plan.take_state::<SqliteStoreConfig>()?;
        let root = config.root;
        let open_root = root.clone();
        let blank_store = if let Some(backend_name) = config.blank_backend {
            let hub = plan
                .context()
                .lookup_local::<rsi_storage::StorageHubContract>()
                .ok_or_else(|| MetaError::Activation("missing StorageHubContract".into()))?;
            let backend = hub
                .resolve(&backend_name)
                .map_err(|error| MetaError::Activation(error.to_string()))?;
            let opened = backend
                .open(blanks::unit_descriptor())
                .await
                .map_err(|error| MetaError::Activation(error.to_string()))?;
            blanks::BlankStore::from_opened(opened)
                .map_err(|error| MetaError::Activation(error.to_string()))?
        } else {
            blanks::BlankStore::disabled()
        };
        let (store, needs_prune) =
            tokio::task::spawn_blocking(move || SqliteStore::open_internal(&open_root, blank_store))
                .await
                .unwrap_or_else(|_| Err(StoreError::Io("SQLite Store worker stopped".into())))
                .map_err(|error| {
                    let kind = match &error {
                        StoreError::SchemaMismatch { expected, actual } => {
                            SqliteStoreStartupFailureKind::SchemaMismatch {
                                expected: *expected,
                                actual: *actual,
                            }
                        }
                        StoreError::WriterLocked => SqliteStoreStartupFailureKind::WriterLocked,
                        StoreError::Unsupported(_) => SqliteStoreStartupFailureKind::Unsupported,
                        StoreError::Corrupt(_) => SqliteStoreStartupFailureKind::Corrupt,
                        StoreError::Io(_) => SqliteStoreStartupFailureKind::Io,
                        _ => SqliteStoreStartupFailureKind::Invalid,
                    };
                    if let Ok(mut diagnostic) = self.startup_failure.lock() {
                        *diagnostic = Some(SqliteStoreStartupFailure { root, kind });
                    }
                    MetaError::Activation(error.to_string())
                })?;
        if needs_prune {
            store.inner.blanks.flush_prunes().await;
        }
        let store: Arc<dyn SessionStore> = Arc::new(store);
        let supply = plan
            .context()
            .provide_local::<SessionStoreContract>(store)?;
        plan.defer(
            "withdraw SQLite Agent Store",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    Ok(())
                })
            }),
        )
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod config_validation_tests {
    use super::*;

    #[test]
    fn malformed_roots_are_invalid_at_config_and_public_acquisition_boundaries() {
        for root in [PathBuf::new(), PathBuf::from("relative-store")] {
            assert!(matches!(
                SqliteStoreConfig {
                    root: root.clone(),
                    blank_backend: None,
                }
                .validate(),
                Err(StoreError::Invalid(_))
            ));
            assert!(matches!(
                SqliteStore::open(&root),
                Err(StoreError::Invalid(_))
            ));
            assert!(matches!(
                SqliteStore::verify(&root),
                Err(StoreError::Invalid(_))
            ));
            assert!(matches!(
                SqliteStore::reset_and_open(&root).unwrap_err().source,
                StoreError::Invalid(_)
            ));
            let inspection = SqliteStore::inspect_cas(
                &root,
                CasInspectionMode::Metadata,
                &tokio_util::sync::CancellationToken::new(),
                |_| std::ops::ControlFlow::Continue(()),
            )
            .unwrap_err();
            assert!(matches!(inspection.source, StoreError::Invalid(_)));
        }
    }
}

#[cfg(test)]
mod factory_preparation_tests {
    use super::*;

    #[test]
    fn preparation_distinguishes_invalid_input_from_unavailable_native_capability() {
        let root = tempfile::tempdir().unwrap();
        assert!(matches!(
            SqliteStoreFactory::default().prepare(&serde_json::json!({"root":"relative"})),
            Err(MetaError::InvalidInput(_))
        ));
        let result = SqliteStoreFactory::default()
            .prepare(&serde_json::json!({"root":root.path().join("missing/store")}));
        if cfg!(any(unix, windows)) {
            result.unwrap();
        } else {
            assert!(matches!(result, Err(MetaError::Activation(_))));
        }
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }
}

#[cfg(all(test, windows))]
mod windows_store_tests {
    use super::*;

    #[tokio::test]
    async fn private_native_store_publishes_cas_and_reopens_after_exclusive_owner_drops() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("private-store");
        let store = SqliteStore::open(&root).unwrap();
        assert!(matches!(
            SqliteStore::open(&root),
            Err(StoreError::WriterLocked)
        ));
        let body: Arc<[u8]> = Arc::from(b"native Windows immutable body".as_slice());
        let reference = store.put_cas(body.clone()).await.unwrap();
        assert_eq!(
            store
                .read_cas(&reference, rsi_api_protocol::ByteBudget::default().into())
                .await
                .unwrap()
                .as_ref(),
            body.as_ref()
        );
        assert_eq!(store.put_cas(body.clone()).await.unwrap(), reference);
        assert!(std::fs::rename(&root, temporary.path().join("replaced")).is_err());
        drop(store);
        let inspected = SqliteStore::inspect_cas(
            &root,
            CasInspectionMode::Full,
            &tokio_util::sync::CancellationToken::new(),
            |_| std::ops::ControlFlow::Continue(()),
        )
        .unwrap();
        assert_eq!(inspected.verified_objects, 1);
        assert_eq!(inspected.issues, 0);
        let guard = root.join("cas/.rsi-namespace-pin");
        std::fs::write(&guard, b"invalid guard").unwrap();
        let inspected = SqliteStore::inspect_cas(
            &root,
            CasInspectionMode::Full,
            &tokio_util::sync::CancellationToken::new(),
            |_| std::ops::ControlFlow::Continue(()),
        )
        .unwrap();
        assert_eq!(inspected.issues, 1);
        std::fs::write(guard, b"").unwrap();
        let reopened = SqliteStore::open(&root).unwrap();
        let staging_guard = root.join("cas/staging/.rsi-namespace-pin");
        assert!(staging_guard.is_file());
        assert_eq!(
            reopened
                .read_cas(&reference, rsi_api_protocol::ByteBudget::default().into())
                .await
                .unwrap()
                .as_ref(),
            body.as_ref()
        );
        drop(reopened);
        std::fs::write(&staging_guard, b"invalid guard").unwrap();
        assert!(matches!(
            SqliteStore::open(&root),
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(std::fs::read(&staging_guard).unwrap(), b"invalid guard");
        std::fs::write(staging_guard, b"").unwrap();
        std::fs::rename(&root, temporary.path().join("replaced")).unwrap();
    }

    #[test]
    fn native_schema_refusal_preserves_existing_cas_and_version() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("private-store");
        SqliteStore::open(&root).unwrap().inner.database().unwrap();
        let path = root.join("sessions.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection
            .pragma_update(None, "user_version", AGENT_STORE_SCHEMA_VERSION + 1)
            .unwrap();
        drop(connection);
        std::fs::write(root.join("cas/retained"), "must survive rejection").unwrap();
        assert!(matches!(
            SqliteStore::open(&root),
            Err(StoreError::SchemaMismatch { .. })
        ));
        assert_eq!(
            std::fs::read_to_string(root.join("cas/retained")).unwrap(),
            "must survive rejection"
        );
        let connection = Connection::open(&path).unwrap();
        assert_eq!(
            pragma_user_version(&connection).unwrap(),
            AGENT_STORE_SCHEMA_VERSION + 1
        );
    }
}
