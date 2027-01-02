//! Compact catalog records, prefixed key encoding, and bounded payload helpers.

use super::session_log::{MAXIMUM_SESSION_INDEX_BLOB_BYTES, MAXIMUM_TAIL_FRAME_BLOB_BYTES};
use super::{
    ActivationId, Connection, MAXIMUM_INDEXED_EXECUTION_OWNER_BYTES, Result, SessionId,
    StoreActivationPhase, StoreActiveActivation, StoreError, params, sql_error,
};
use rsi_agent_session_protocol::{
    AgentMessageSource, AgentMessageSourceKind, DomainRequestId, MessageDelivery, QueueSlot, TurnId,
};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

pub(super) const MAXIMUM_SESSION_META_BYTES: usize = 16 * 1024;
pub(super) const MAXIMUM_LOG_BLOB_BYTES: usize =
    4 + MAXIMUM_TAIL_FRAME_BLOB_BYTES + MAXIMUM_SESSION_INDEX_BLOB_BYTES;
pub(super) const MAXIMUM_RECORD_PAYLOAD_BYTES: usize = 16 * 1024;
pub(super) const MAXIMUM_PURGE_RECORD_PAYLOAD_BYTES: usize = 64 * 1024;

pub(super) const PENDING_KEYS_SQL: &str = concat!(
    "SELECT record_key FROM store_records INDEXED BY pending_records WHERE ",
    pending_record!(),
    " AND record_key > ?1 || ?2 AND record_key < +?3 ORDER BY record_key LIMIT +?4"
);

pub(super) fn pending_ids<T>(
    connection: &Connection,
    prefix: &str,
    end: &str,
    after: &str,
    limit: i64,
    decode: impl Fn(&str) -> Result<T>,
) -> Result<Vec<T>> {
    let mut statement = connection
        .prepare_cached(PENDING_KEYS_SQL)
        .map_err(sql_error)?;
    rsi_counters::observe!(Budgets);
    let mut rows = statement
        .query(params![prefix, after, end, limit])
        .map_err(sql_error)?;
    let max = prefix.len() + rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES;
    let mut ids = Vec::new();
    while let Some(row) = rows.next().map_err(sql_error)? {
        let key = super::text::borrowed_text(row, 0, max).map_err(sql_error)?;
        ids.push(decode(strip_record_prefix(key, prefix)?)?);
    }
    Ok(ids)
}

pub(super) fn insert_if_absent(db: &Connection, key: &str, payload: &str) -> Result<bool> {
    db.prepare_cached("INSERT OR IGNORE INTO store_records (record_key, payload) VALUES (?1, ?2)")
        .and_then(|mut insert| insert.execute([key, payload]))
        .map(|changed| changed == 1)
        .map_err(sql_error)
}

pub(super) const OT_PREFIX: &str = "ot:";
pub(super) const MAXIMUM_OT_KEY_BYTES: usize =
    OT_PREFIX.len() + rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES + 1 + 16;
pub(super) const PM_PREFIX: &str = "pm:";
pub(super) const AN_PREFIX: &str = "an:";
pub(super) const AA_PREFIX: &str = "aa:";
pub(super) const AA_END: &str = "aa;";
pub(super) const DH_PREFIX: &str = "dh:";
pub(super) const PO_PREFIX: &str = "po:";
pub(super) const PO_END: &str = "po;";
pub(super) const ST_PREFIX: &str = "st:";
pub(super) const ST_END: &str = "st;";
pub(super) const FR_PREFIX: &str = "fr:";
pub(super) const FR_END: &str = "fr;";
pub(super) const CD_PREFIX: &str = "cd:";
pub(super) const CD_END: &str = "cd;";

pub(super) fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CatalogCheckpointMeta<T = String> {
    #[serde(rename = "gen")]
    pub generation: u64,
    pub fp: T,
    pub seq: u64,
    pub enc: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<u32>,
}

impl<T: AsRef<str>> CatalogCheckpointMeta<T> {
    pub(super) fn content_len(&self) -> usize {
        self.raw.unwrap_or(self.enc) as usize
    }

    pub(super) fn validate(&self) -> Result<()> {
        if self.enc == 0 {
            return Err(StoreError::Corrupt("empty context checkpoint".into()));
        }
        if self.generation == 0 || self.seq == 0 || self.fp.as_ref().len() != 64 {
            return Err(StoreError::Corrupt(
                "invalid session checkpoint metadata".into(),
            ));
        }
        if let Some(raw) = self.raw
            && raw <= self.enc
        {
            return Err(StoreError::Corrupt(
                "checkpoint uncompressed bytes must exceed encoded bytes".into(),
            ));
        }
        if rsi_counters::observe!(
            Budgets,
            self.content_len() > super::MAXIMUM_CONTEXT_CHECKPOINT_BYTES
        ) {
            return Err(StoreError::Corrupt(
                "checkpoint lengths are outside their durable bounds".into(),
            ));
        }
        Ok(())
    }
}

/// Compact scalar metadata stored in `sessions.meta_json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SessionMeta<T> {
    #[serde(default, skip_serializing_if = "is_default")]
    pub fs: u64,
    #[serde(default, skip_serializing_if = "is_default")]
    pub cs: u64,
    #[serde(default, skip_serializing_if = "is_default")]
    pub lb: u64,
    #[serde(default, skip_serializing_if = "is_default")]
    pub ls: u64,
    #[serde(rename = "p", default, skip_serializing_if = "is_default")]
    pub inbox_paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t: Option<T>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub ds: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wd: Option<T>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ck: Option<CatalogCheckpointMeta<T>>,
}

pub(super) type SessionCatalogMeta = SessionMeta<String>;
pub(super) type BorrowedSessionMeta<'a> = SessionMeta<MetaText<'a>>;

#[derive(Debug, Default, Deserialize)]
#[serde(transparent)]
pub(super) struct MetaText<'a>(#[serde(borrow)] pub Cow<'a, str>);

impl AsRef<str> for MetaText<'_> {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl SessionCatalogMeta {
    pub(super) fn encode(&self) -> Result<String> {
        rsi_counters::observe!(Verification);
        self.validate()?;
        rsi_counters::observe!(Serialization);
        let encoded = serde_json::to_string(self)
            .map_err(|error| StoreError::Invalid(format!("encoding session metadata: {error}")))?;
        if rsi_counters::observe!(Budgets, encoded.len() > MAXIMUM_SESSION_META_BYTES) {
            return Err(StoreError::Invalid(
                "session metadata exceeds byte bound".into(),
            ));
        }
        Ok(encoded)
    }
}

impl<T: AsRef<str>> SessionMeta<T> {
    pub(super) fn from_row<'a>(row: &'a rusqlite::Row<'_>) -> Result<Self>
    where
        Self: Deserialize<'a>,
    {
        Self::decode_bytes(
            super::text::optional_borrowed_bytes(row, 0, MAXIMUM_SESSION_META_BYTES)
                .map_err(sql_error)?,
        )
    }

    pub(super) fn validate(&self) -> Result<()> {
        if self.ls > self.cs {
            return Err(StoreError::Corrupt(
                "last_settled_control_seq exceeds control_seq".into(),
            ));
        }
        if let Some(title) = &self.t
            && (title.as_ref().is_empty()
                || rsi_counters::observe!(
                    Budgets,
                    title.as_ref().len()
                        > rsi_agent_session_protocol::MAXIMUM_IMPORTED_TITLE_BYTES
                            .max(rsi_agent_store_protocol::MAXIMUM_PROMPT_TITLE_BYTES)
                ))
        {
            return Err(StoreError::Corrupt(
                "prompt_title exceeds valid byte range".into(),
            ));
        }
        if let Some(wd) = &self.wd
            && rsi_counters::observe!(
                Budgets,
                wd.as_ref().len() > rsi_agent_session_protocol::MAXIMUM_WORKSPACE_PATH_BYTES
            )
        {
            return Err(StoreError::Corrupt(
                "working_directory exceeds byte bound".into(),
            ));
        }
        if let Some(ck) = &self.ck {
            ck.validate()?;
        }
        Ok(())
    }

    pub(super) fn decode<'a>(raw: Option<&'a str>) -> Result<Self>
    where
        Self: Deserialize<'a>,
    {
        Self::decode_bytes(raw.map(str::as_bytes))
    }

    pub(super) fn decode_bytes<'a>(raw: Option<&'a [u8]>) -> Result<Self>
    where
        Self: Deserialize<'a>,
    {
        let Some(raw) = raw else {
            return Err(StoreError::Corrupt(
                "session metadata exceeds byte bound".into(),
            ));
        };
        rsi_counters::observe!(Verification);
        rsi_counters::observe!(Serialization);
        let meta: Self = serde_json::from_slice(raw).map_err(|error| {
            StoreError::Corrupt(format!("invalid session metadata JSON: {error}"))
        })?;
        meta.validate()?;
        Ok(meta)
    }
}

pub(super) fn read_session_meta(
    connection: &Connection,
    session_id: &str,
) -> Result<Option<SessionCatalogMeta>> {
    query_session_meta(connection, session_id, false, |row| {
        SessionCatalogMeta::from_row(row)
    })
}

pub(super) fn with_live_session_meta<T>(
    connection: &Connection,
    session_id: &SessionId,
    read: impl FnOnce(BorrowedSessionMeta<'_>) -> Result<T>,
) -> Result<T> {
    query_session_meta(connection, session_id.as_str(), true, |row| {
        read(BorrowedSessionMeta::from_row(row)?)
    })?
    .ok_or_else(|| StoreError::NotFound(session_id.to_string()))
}

fn query_session_meta<T>(
    connection: &Connection,
    session_id: &str,
    live: bool,
    read: impl FnOnce(&rusqlite::Row<'_>) -> Result<T>,
) -> Result<Option<T>> {
    let mut statement = connection
        .prepare_cached(
            "SELECT CASE WHEN octet_length(meta_json) <= ?2 THEN meta_json END
             FROM sessions WHERE session_id = ?1
               AND (NOT ?3 OR NOT EXISTS (SELECT 1 FROM store_records WHERE record_key = 'st:' || ?1))",
        )
        .map_err(sql_error)?;
    let mut rows = statement
        .query(params![
            session_id,
            i64::try_from(MAXIMUM_SESSION_META_BYTES).expect("bounded session meta"),
            live
        ])
        .map_err(sql_error)?;
    rows.next().map_err(sql_error)?.map(read).transpose()
}

pub(super) fn write_session_meta(
    connection: &Connection,
    session_id: &str,
    meta: &SessionCatalogMeta,
) -> Result<()> {
    let encoded = meta.encode()?;
    connection
        .execute(
            "UPDATE sessions SET meta_json = ?2 WHERE session_id = ?1",
            params![session_id, encoded],
        )
        .map_err(sql_error)?;
    Ok(())
}

pub(super) fn decode_log_blob(blob: &[u8]) -> Result<(Option<&[u8]>, &[u8])> {
    if blob.is_empty() {
        return Ok((None, &[]));
    }
    let (length, frames) = blob
        .split_first_chunk()
        .ok_or_else(|| StoreError::Corrupt("sessions.log_blob lacks its tail length".into()))?;
    let tail_len = u32::from_le_bytes(*length) as usize;
    if rsi_counters::observe!(Budgets, tail_len > MAXIMUM_TAIL_FRAME_BLOB_BYTES)
        || tail_len > frames.len()
    {
        return Err(StoreError::Corrupt(
            "sessions.log_blob tail_frame length out of bounds".into(),
        ));
    }
    let (tail, index) = frames.split_at(tail_len);
    if rsi_counters::observe!(Budgets, index.len() > MAXIMUM_SESSION_INDEX_BLOB_BYTES) {
        return Err(StoreError::Corrupt(
            "sessions.log_blob session_index length out of bounds".into(),
        ));
    }
    Ok(((!tail.is_empty()).then_some(tail), index))
}

pub(super) fn session_prefix_bounds(prefix: &str, session_id: &str) -> (String, String) {
    (
        format!("{prefix}{session_id}\x01"),
        format!("{prefix}{session_id}\x02"),
    )
}

pub(super) fn split_session_suffix<'a>(key: &'a str, prefix: &str) -> Result<(&'a str, &'a str)> {
    let rest = key
        .strip_prefix(prefix)
        .ok_or_else(|| StoreError::Corrupt("record key prefix mismatch".into()))?;
    rest.split_once('\x01')
        .ok_or_else(|| StoreError::Corrupt("record key missing session separator".into()))
}

pub(super) fn strip_record_prefix<'a>(key: &'a str, prefix: &str) -> Result<&'a str> {
    key.strip_prefix(prefix)
        .ok_or_else(|| StoreError::Corrupt("record key prefix mismatch".into()))
}

pub(super) fn ot_key(session_id: &str, accepted_seq: u64) -> String {
    format!("{OT_PREFIX}{session_id}\x01{accepted_seq:016x}")
}

pub(super) fn parse_ot_key(key: &str) -> Result<(&str, u64)> {
    let (session, seq_hex) = split_session_suffix(key, OT_PREFIX)?;
    let seq = parse_position(seq_hex)?;
    if seq == 0 {
        return Err(StoreError::Corrupt("zero open_turn sequence".into()));
    }
    Ok((session, seq))
}

pub(super) fn pm_key(session_id: &str, message_id: &str) -> String {
    format!("{PM_PREFIX}{session_id}\x01{message_id}")
}

pub(super) fn an_key(session_id: &str) -> String {
    format!("{AN_PREFIX}{session_id}")
}

pub(super) fn aa_key(session_id: &str) -> String {
    format!("{AA_PREFIX}{session_id}")
}

pub(super) fn dh_key(session_id: &str, domain_id: &str) -> String {
    format!("{DH_PREFIX}{session_id}\x01{domain_id}")
}

pub(super) fn po_key(operation_id: &str) -> String {
    format!("{PO_PREFIX}{operation_id}")
}

pub(super) fn st_key(session_id: &str) -> String {
    format!("{ST_PREFIX}{session_id}")
}

pub(super) fn fr_key(session_id: &str, ckpt_gen: u64) -> String {
    format!("{FR_PREFIX}{session_id}\x01{ckpt_gen:016x}")
}

pub(super) fn parse_fr_key(key: &str) -> Result<(&str, u64)> {
    let (session, gen_hex) = split_session_suffix(key, FR_PREFIX)?;
    Ok((session, parse_position(gen_hex)?))
}

pub(super) fn parse_position(hex: &str) -> Result<u64> {
    let invalid = || StoreError::Corrupt("invalid catalog key position".into());
    if hex.len() != 16 {
        return Err(invalid());
    }
    let mut position = 0;
    for byte in hex.bytes() {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            _ => return Err(invalid()),
        };
        position = (position << 4) | u64::from(digit);
    }
    Ok(position)
}

pub(super) fn cd_key(operation_id: &str) -> String {
    format!("{CD_PREFIX}{operation_id}")
}

#[derive(Clone, Copy)]
pub(super) enum ReferenceSource {
    Header,
    Fact(u64),
    Control(u64),
}

impl ReferenceSource {
    pub(super) fn key(self, session: &str) -> String {
        let (code, seq) = match self {
            Self::Header => ('h', 0),
            Self::Fact(seq) => ('f', seq),
            Self::Control(seq) => ('c', seq),
        };
        format!("{session}\x01{code}{seq:016x}")
    }
}

pub(super) fn ref_source_session_bounds(session_id: &str) -> (String, String) {
    (format!("{session_id}\x01"), format!("{session_id}\x02"))
}

pub(super) fn parse_ref_source_session(source_key: &str) -> Result<&str> {
    let (session, suffix) = source_key
        .split_once('\x01')
        .ok_or_else(|| StoreError::Corrupt("reference source_key missing separator".into()))?;
    if session.is_empty() || session.len() > 256 || suffix.len() != 17 {
        return Err(StoreError::Corrupt("invalid reference source_key".into()));
    }
    Ok(session)
}

pub(super) fn ref_target_session(session_id: &str) -> String {
    format!("0:{session_id}")
}

pub(super) fn ref_target_cas(sha256: &str) -> String {
    format!("1:{sha256}")
}

pub(super) fn parse_ref_target(target_key: &str) -> Result<(&'static str, &str)> {
    if let Some(session_id) = target_key.strip_prefix("0:") {
        if session_id.is_empty() || session_id.len() > 256 {
            return Err(StoreError::Corrupt(
                "invalid session reference target".into(),
            ));
        }
        Ok(("session", session_id))
    } else if let Some(sha256) = target_key.strip_prefix("1:") {
        if sha256.len() != 64 {
            return Err(StoreError::Corrupt("invalid CAS reference target".into()));
        }
        Ok(("cas", sha256))
    } else {
        Err(StoreError::Corrupt("unknown reference target kind".into()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PendingMessageRecord<'a> {
    pub ac: u64,
    #[serde(borrow)]
    pub r: Cow<'a, str>,
    pub src: AgentMessageSourceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cmd: Option<DomainRequestId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rc: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rt: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub d: Option<MessageDelivery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bt: Option<TurnId>,
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<QueueSlot>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub o: bool,
}

impl<'a> PendingMessageRecord<'a> {
    pub(super) fn into_owned(self) -> PendingMessageRecord<'static> {
        PendingMessageRecord {
            r: Cow::Owned(self.r.into_owned()),
            ..self
        }
    }

    pub(super) fn command_request(source: &AgentMessageSource) -> Option<&DomainRequestId> {
        match source {
            AgentMessageSource::Command { source } => Some(&source.request_id),
            _ => None,
        }
    }

    pub(super) fn queue_slot<'s>(&'s self, id: &'s str) -> (&'s str, u64, u64) {
        match &self.slot {
            Some(slot) => (slot.id.as_str(), slot.timestamp_ms, slot.control_seq),
            None => (id, self.at, self.ac),
        }
    }

    pub(super) fn delivery(&self) -> MessageDelivery {
        self.d.unwrap_or(MessageDelivery::NextTurn)
    }

    pub(super) fn permits_promotion(&self) -> bool {
        rsi_agent_store_protocol::message_permits_promotion(
            self.src,
            self.delivery(),
            self.bt.as_ref(),
        )
    }

    pub(super) fn validate(&self) -> Result<()> {
        if self.r.is_empty()
            || self.r.len() > 256
            || self.cmd.is_some() != (self.src == AgentMessageSourceKind::Command)
            || self.ac == 0
            || self.at == 0
            || self
                .slot
                .as_ref()
                .is_some_and(|slot| slot.validate(self.ac).is_err())
            || self.rc.is_some() != self.rt.is_some()
            || self.rc == Some(0)
            || self.rt == Some(0)
        {
            return Err(StoreError::Corrupt(
                "invalid pending message catalog record".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn encode(&self) -> Result<String> {
        rsi_counters::observe!(Serialization);
        let encoded = serde_json::to_string(self)
            .map_err(|error| StoreError::Invalid(format!("encoding pending message: {error}")))?;
        if encoded.len() > MAXIMUM_RECORD_PAYLOAD_BYTES {
            return Err(StoreError::Invalid(
                "pending message record exceeds byte bound".into(),
            ));
        }
        Ok(encoded)
    }

    pub(super) fn decode(raw: Option<&'a str>) -> Result<Self> {
        let Some(raw) = raw else {
            return Err(StoreError::Corrupt(
                "pending message record exceeds byte bound".into(),
            ));
        };
        rsi_counters::observe!(Serialization);
        let record: Self = serde_json::from_str(raw).map_err(|error| {
            StoreError::Corrupt(format!("invalid pending message JSON: {error}"))
        })?;
        record.validate()?;
        Ok(record)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AgentNodeRecord {
    pub r: String,
    pub p: String,
    pub path: String,
    pub t: String,
    pub o: String,
}

impl AgentNodeRecord {
    pub(super) fn validate(&self) -> Result<()> {
        if self.r.is_empty()
            || self.r.len() > 256
            || self.p.is_empty()
            || self.p.len() > 256
            || self.path.len() > rsi_agent_session_protocol::AgentPath::MAXIMUM_JSON_BYTES
            || self.t.is_empty()
            || self.t.len() > 256
            || self.o.len() > MAXIMUM_INDEXED_EXECUTION_OWNER_BYTES
        {
            return Err(StoreError::Corrupt(
                "invalid agent_node catalog record".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn encode(&self) -> Result<String> {
        self.validate()?;
        rsi_counters::observe!(Serialization);
        let encoded = serde_json::to_string(self)
            .map_err(|error| StoreError::Invalid(format!("encoding agent node: {error}")))?;
        if encoded.len() > MAXIMUM_RECORD_PAYLOAD_BYTES {
            return Err(StoreError::Invalid(
                "agent node record exceeds byte bound".into(),
            ));
        }
        Ok(encoded)
    }

    pub(super) fn decode(raw: Option<&str>) -> Result<Self> {
        let Some(raw) = raw else {
            return Err(StoreError::Corrupt(
                "agent node record exceeds byte bound".into(),
            ));
        };
        rsi_counters::observe!(Serialization);
        let record: Self = serde_json::from_str(raw)
            .map_err(|error| StoreError::Corrupt(format!("invalid agent node JSON: {error}")))?;
        record.validate()?;
        Ok(record)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "StoreActivationPhase", rename_all = "lowercase")]
enum ActivationPhase {
    Running,
    Parked,
    #[serde(rename = "waiting")]
    WaitingForDescendants,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ActiveActivationRecord {
    pub a: ActivationId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t: Option<TurnId>,
    #[serde(with = "ActivationPhase")]
    pub ph: StoreActivationPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rb: Option<u64>,
}

impl From<ActiveActivationRecord> for StoreActiveActivation {
    fn from(record: ActiveActivationRecord) -> Self {
        Self {
            activation_id: record.a,
            parent_session_id: record.p,
            turn_id: record.t,
            phase: record.ph,
            completion_reserved_bytes: record.rb,
        }
    }
}

impl ActiveActivationRecord {
    pub(super) fn encode(&self) -> Result<String> {
        rsi_counters::observe!(Serialization);
        serde_json::to_string(self)
            .map_err(|error| StoreError::Invalid(format!("encoding active activation: {error}")))
    }

    pub(super) fn decode(raw: Option<&str>) -> Result<Self> {
        let Some(raw) = raw else {
            return Err(StoreError::Corrupt(
                "active activation record exceeds byte bound".into(),
            ));
        };
        rsi_counters::observe!(Serialization);
        let record: Self = serde_json::from_str(raw).map_err(|error| {
            StoreError::Corrupt(format!("invalid active activation JSON: {error}"))
        })?;
        if record.rb.is_some_and(|bytes| {
            !(1..=rsi_agent_session_protocol::MAXIMUM_AGENT_MESSAGE_BYTES as u64).contains(&bytes)
        }) {
            return Err(StoreError::Corrupt(
                "invalid active activation reservation".into(),
            ));
        }
        Ok(record)
    }

    fn from_row(row: &rusqlite::Row<'_>) -> Result<Self> {
        Self::decode(
            super::text::optional_borrowed_text(row, 0, MAXIMUM_RECORD_PAYLOAD_BYTES)
                .map_err(sql_error)?,
        )
    }
}

pub(super) fn read_live_activation(
    connection: &Connection,
    session_id: &SessionId,
) -> Result<Option<ActiveActivationRecord>> {
    let mut statement = connection
        .prepare_cached(
            "SELECT CASE WHEN octet_length(payload) <= ?2 THEN payload END, record_key IS NOT NULL
             FROM (SELECT ?1 AS id)
             LEFT JOIN store_records ON record_key = 'aa:' || id
             WHERE NOT EXISTS (SELECT 1 FROM store_records WHERE record_key = 'st:' || id)",
        )
        .map_err(sql_error)?;
    let mut rows = statement
        .query(params![
            session_id.as_str(),
            i64::try_from(MAXIMUM_RECORD_PAYLOAD_BYTES).expect("bounded activation")
        ])
        .map_err(sql_error)?;
    let row = rows
        .next()
        .map_err(sql_error)?
        .ok_or_else(|| StoreError::NotFound(session_id.to_string()))?;
    row.get::<_, bool>(1)
        .map_err(sql_error)?
        .then(|| ActiveActivationRecord::from_row(row))
        .transpose()
}

pub(super) fn read_active_activation(
    connection: &Connection,
    session_id: &SessionId,
) -> Result<Option<ActiveActivationRecord>> {
    let mut statement = connection
        .prepare_cached(
            "SELECT CASE WHEN octet_length(payload) <= ?2 THEN payload END
             FROM store_records WHERE record_key = ?1",
        )
        .map_err(sql_error)?;
    let mut rows = statement
        .query(params![
            aa_key(session_id.as_str()),
            i64::try_from(MAXIMUM_RECORD_PAYLOAD_BYTES).expect("bounded activation")
        ])
        .map_err(sql_error)?;
    rows.next()
        .map_err(sql_error)?
        .map(ActiveActivationRecord::from_row)
        .transpose()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct DomainHeadRecord(pub u64, pub usize, pub u32, pub u64, pub usize);

impl DomainHeadRecord {
    pub(super) fn validate(self) -> Result<()> {
        if self.0 == 0 || self.1 >= 64 || self.2 == 0 || self.3 == 0 || self.4 == 0 {
            return Err(StoreError::Corrupt(
                "invalid domain_head catalog record".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn encode(self) -> Result<String> {
        self.validate()?;
        rsi_counters::observe!(Serialization);
        serde_json::to_string(&self)
            .map_err(|error| StoreError::Invalid(format!("encoding domain head: {error}")))
    }

    pub(super) fn decode(raw: Option<&str>) -> Result<Self> {
        let Some(raw) = raw else {
            return Err(StoreError::Corrupt(
                "domain head record exceeds byte bound".into(),
            ));
        };
        rsi_counters::observe!(Serialization);
        let record: Self = serde_json::from_str(raw)
            .map_err(|error| StoreError::Corrupt(format!("invalid domain head JSON: {error}")))?;
        record.validate()?;
        Ok(record)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PurgeOperationRecord {
    pub req: String,
    pub loc: String,
    pub sha: String,
    pub c: u8,
    pub dr: u64,
    pub db: u64,
    pub rls: u64,
    pub rlb: u64,
}

impl PurgeOperationRecord {
    pub(super) fn validate(&self) -> Result<()> {
        if self.c > 1 || self.sha.len() != 64 || self.loc.len() > 256 * 1024 {
            return Err(StoreError::Corrupt(
                "invalid purge_operation catalog record".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn encode(&self) -> Result<String> {
        self.validate()?;
        rsi_counters::observe!(Serialization);
        let encoded = serde_json::to_string(self)
            .map_err(|error| StoreError::Invalid(format!("encoding purge operation: {error}")))?;
        if encoded.len() > MAXIMUM_PURGE_RECORD_PAYLOAD_BYTES {
            return Err(StoreError::Invalid(
                "purge operation record exceeds byte bound".into(),
            ));
        }
        Ok(encoded)
    }

    pub(super) fn decode(raw: Option<&str>) -> Result<Self> {
        let Some(raw) = raw else {
            return Err(StoreError::Corrupt(
                "purge operation record exceeds byte bound".into(),
            ));
        };
        rsi_counters::observe!(Serialization);
        let record: Self = serde_json::from_str(raw).map_err(|error| {
            StoreError::Corrupt(format!("invalid purge operation JSON: {error}"))
        })?;
        record.validate()?;
        Ok(record)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SessionTombstoneRecord {
    pub op: String,
    pub st: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub pf: u64,
    #[serde(default, skip_serializing_if = "is_default")]
    pub pc: u64,
}

impl SessionTombstoneRecord {
    pub(super) fn validate(&self) -> Result<()> {
        if self.op.is_empty()
            || self.op.len() > 256
            || !matches!(self.st.as_str(), "retiring" | "purged" | "retired_retained")
        {
            return Err(StoreError::Corrupt(
                "invalid session_tombstone catalog record".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn encode(&self) -> Result<String> {
        self.validate()?;
        rsi_counters::observe!(Serialization);
        serde_json::to_string(self)
            .map_err(|error| StoreError::Invalid(format!("encoding session tombstone: {error}")))
    }

    pub(super) fn decode(raw: Option<&str>) -> Result<Self> {
        let Some(raw) = raw else {
            return Err(StoreError::Corrupt(
                "session tombstone record exceeds byte bound".into(),
            ));
        };
        rsi_counters::observe!(Serialization);
        let record: Self = serde_json::from_str(raw).map_err(|error| {
            StoreError::Corrupt(format!("invalid session tombstone JSON: {error}"))
        })?;
        record.validate()?;
        Ok(record)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CasDeletionRecord {
    pub sha: String,
    pub len: u64,
    #[serde(rename = "gen")]
    pub generation: u64,
    pub st: String,
}

impl CasDeletionRecord {
    pub(super) fn validate(&self) -> Result<()> {
        if self.sha.len() != 64
            || self.len == 0
            || self.generation == 0
            || !matches!(self.st.as_str(), "deleting" | "deleted")
        {
            return Err(StoreError::Corrupt(
                "invalid cas_deletion catalog record".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn encode(&self) -> Result<String> {
        self.validate()?;
        rsi_counters::observe!(Serialization);
        serde_json::to_string(self)
            .map_err(|error| StoreError::Invalid(format!("encoding CAS deletion: {error}")))
    }

    pub(super) fn decode(raw: Option<&str>) -> Result<Self> {
        let Some(raw) = raw else {
            return Err(StoreError::Corrupt(
                "CAS deletion record exceeds byte bound".into(),
            ));
        };
        rsi_counters::observe!(Serialization);
        let record: Self = serde_json::from_str(raw)
            .map_err(|error| StoreError::Corrupt(format!("invalid CAS deletion JSON: {error}")))?;
        record.validate()?;
        Ok(record)
    }
}

#[cfg(test)]
mod scalar_meta_tests {
    use super::*;

    #[test]
    fn catalog_positions_match_the_exact_key_used_for_deletion() {
        for n in [1, 10, 0x0123_4567_89ab_cdef, u64::MAX] {
            assert_eq!(parse_ot_key(&ot_key("s", n)).unwrap(), ("s", n));
            assert_eq!(parse_fr_key(&fr_key("s", n)).unwrap(), ("s", n));
        }
        assert_eq!(parse_fr_key(&fr_key("s", 0)).unwrap(), ("s", 0));
        assert!(parse_ot_key(&ot_key("s", 0)).is_err());
        for alias in [
            "+000000000000001",
            "000000000000000A",
            "a",
            "00000000000000000",
        ] {
            assert!(parse_ot_key(&format!("ot:s\x01{alias}")).is_err());
            assert!(parse_fr_key(&format!("fr:s\x01{alias}")).is_err());
        }
    }

    #[test]
    fn the_p_key_is_only_an_inbox_pause() {
        let raw = r#"{"p":true}"#;
        let meta = SessionCatalogMeta::decode(Some(raw)).unwrap();
        assert!(meta.inbox_paused);
        assert_eq!(meta.encode().unwrap(), raw);
        assert!(!SessionCatalogMeta::decode(Some("{}")).unwrap().inbox_paused);
    }

    #[test]
    fn session_metadata_checks_the_same_schema_for_empty_scalar_and_titled_rows() {
        for raw in [
            "{}",
            r#"{"fs":120,"cs":45,"lb":8192,"ls":44,"ds":3}"#,
            r#"{"fs":120,"cs":45,"ls":44,"t":"Workbench"}"#,
        ] {
            let meta = SessionCatalogMeta::decode(Some(raw)).unwrap();
            assert_eq!(meta.encode().unwrap(), raw);
            let borrowed = BorrowedSessionMeta::decode(Some(raw)).unwrap();
            assert_eq!(borrowed.fs, meta.fs);
            if let Some(title) = meta.t {
                let Cow::Borrowed(value) = borrowed.t.unwrap().0 else {
                    panic!("the title fits the SQLite row lifetime");
                };
                assert_eq!(value, title);
            }
        }
        for raw in [
            r#"{"fs":1,"fs":2}"#,
            r#"{"fs":01}"#,
            r#"{"ls":8,"cs":7}"#,
            r#"{"t":""}"#,
            r#"{"t":"Title","extra":1}"#,
        ] {
            assert!(matches!(
                SessionCatalogMeta::decode(Some(raw)),
                Err(StoreError::Corrupt(_))
            ));
            assert!(matches!(
                BorrowedSessionMeta::decode(Some(raw)),
                Err(StoreError::Corrupt(_))
            ));
        }
    }
}
