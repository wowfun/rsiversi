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
pub(super) const MAXIMUM_PURGE_RECORD_PAYLOAD_BYTES: usize = 1024 * 1024;

pub(super) const PENDING_KEYS_SQL: &str = concat!(
    "SELECT record_key FROM store_records INDEXED BY pending_records WHERE ",
    pending_record!(),
    " AND record_key > ?1 || ?2 AND record_key < ?3 ORDER BY record_key LIMIT ?4"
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

pub(super) const OT_PREFIX: &str = "ot:";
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
    pub enc: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<u64>,
}

impl<T: AsRef<str>> CatalogCheckpointMeta<T> {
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
pub(super) type ActivityMeta<'a> = SessionMeta<MetaText<'a>>;

#[derive(Debug, Default, Deserialize)]
#[serde(transparent)]
pub(super) struct MetaText<'a>(#[serde(borrow)] pub Cow<'a, str>);

impl AsRef<str> for MetaText<'_> {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl SessionCatalogMeta {
    pub(super) fn from_row(row: &rusqlite::Row<'_>) -> Result<Self> {
        Self::decode_bytes(
            super::text::optional_borrowed_bytes(row, 0, MAXIMUM_SESSION_META_BYTES)
                .map_err(sql_error)?,
        )
    }

    pub(super) fn encode(&self) -> Result<String> {
        self.validate()?;
        rsi_counters::observe!(Serialization);
        let encoded = serde_json::to_string(self)
            .map_err(|error| StoreError::Invalid(format!("encoding session metadata: {error}")))?;
        if encoded.len() > MAXIMUM_SESSION_META_BYTES {
            return Err(StoreError::Invalid(
                "session metadata exceeds byte bound".into(),
            ));
        }
        Ok(encoded)
    }
}

fn parse_scalar_session_meta<T>(raw: &[u8]) -> Option<SessionMeta<T>> {
    let mut inner = raw.strip_prefix(b"{")?.strip_suffix(b"}")?;
    let mut meta = SessionMeta {
        fs: 0,
        cs: 0,
        lb: 0,
        ls: 0,
        inbox_paused: false,
        t: None,
        ds: 0,
        wd: None,
        ck: None,
    };
    if inner.is_empty() {
        return Some(meta);
    }
    let mut seen = 0_u8;
    loop {
        inner = inner.strip_prefix(b"\"")?;
        let quote = inner.iter().position(|&b| b == b'"')?;
        let key = &inner[..quote];
        inner = inner[quote + 1..].strip_prefix(b":")?;
        let (bit, slot) = match key {
            b"fs" => (1_u8 << 0, &mut meta.fs),
            b"cs" => (1_u8 << 1, &mut meta.cs),
            b"lb" => (1_u8 << 2, &mut meta.lb),
            b"ls" => (1_u8 << 3, &mut meta.ls),
            b"ds" => (1_u8 << 4, &mut meta.ds),
            _ => return None,
        };
        if seen & bit != 0 {
            return None;
        }
        seen |= bit;
        let digits_len = inner.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits_len == 0 || (digits_len > 1 && inner[0] == b'0') {
            return None;
        }
        let mut val = 0_u64;
        for &d in &inner[..digits_len] {
            val = val.checked_mul(10)?.checked_add(u64::from(d - b'0'))?;
        }
        *slot = val;
        inner = &inner[digits_len..];
        if inner.is_empty() {
            return Some(meta);
        }
        inner = inner.strip_prefix(b",")?;
        if inner.is_empty() {
            return None;
        }
    }
}

impl<T: AsRef<str>> SessionMeta<T> {
    pub(super) fn validate(&self) -> Result<()> {
        if self.ls > self.cs {
            return Err(StoreError::Corrupt(
                "last_settled_control_seq exceeds control_seq".into(),
            ));
        }
        if let Some(title) = &self.t
            && (title.as_ref().is_empty()
                || title.as_ref().len()
                    > rsi_agent_session_protocol::MAXIMUM_IMPORTED_TITLE_BYTES
                        .max(rsi_agent_store_protocol::MAXIMUM_PROMPT_TITLE_BYTES))
        {
            return Err(StoreError::Corrupt(
                "prompt_title exceeds valid byte range".into(),
            ));
        }
        if let Some(wd) = &self.wd
            && wd.as_ref().len() > rsi_agent_session_protocol::MAXIMUM_WORKSPACE_PATH_BYTES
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
        if let Some(meta) = parse_scalar_session_meta(raw) {
            meta.validate()?;
            return Ok(meta);
        }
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
    query_session_meta(connection, session_id, false)
}

pub(super) fn read_live_session_meta(
    connection: &Connection,
    session_id: &super::SessionId,
) -> Result<SessionCatalogMeta> {
    query_session_meta(connection, session_id.as_str(), true)?
        .ok_or_else(|| StoreError::NotFound(session_id.to_string()))
}

fn query_session_meta(
    connection: &Connection,
    session_id: &str,
    live: bool,
) -> Result<Option<SessionCatalogMeta>> {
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
    rows.next()
        .map_err(sql_error)?
        .map(SessionCatalogMeta::from_row)
        .transpose()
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
    if blob.len() < 4 || blob.len() > MAXIMUM_LOG_BLOB_BYTES {
        return Err(StoreError::Corrupt(
            "sessions.log_blob size out of bounds".into(),
        ));
    }
    let tail_len = u32::from_le_bytes([blob[0], blob[1], blob[2], blob[3]]) as usize;
    if tail_len > MAXIMUM_TAIL_FRAME_BLOB_BYTES || 4 + tail_len > blob.len() {
        return Err(StoreError::Corrupt(
            "sessions.log_blob tail_frame length out of bounds".into(),
        ));
    }
    let tail = if tail_len == 0 {
        None
    } else {
        Some(&blob[4..4 + tail_len])
    };
    let index = &blob[4 + tail_len..];
    if index.len() > MAXIMUM_SESSION_INDEX_BLOB_BYTES {
        return Err(StoreError::Corrupt(
            "sessions.log_blob session_index length out of bounds".into(),
        ));
    }
    Ok((tail, index))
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
    if seq_hex.len() != 16 {
        return Err(StoreError::Corrupt("invalid open_turn key sequence".into()));
    }
    let seq = u64::from_str_radix(seq_hex, 16)
        .map_err(|_| StoreError::Corrupt("invalid open_turn key hex".into()))?;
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
    if gen_hex.len() != 16 {
        return Err(StoreError::Corrupt(
            "invalid file_reclamation key generation".into(),
        ));
    }
    let generation = u64::from_str_radix(gen_hex, 16)
        .map_err(|_| StoreError::Corrupt("invalid file_reclamation key hex".into()))?;
    Ok((session, generation))
}

pub(super) fn cd_key(operation_id: &str) -> String {
    format!("{CD_PREFIX}{operation_id}")
}

pub(super) fn ref_source_key(session_id: &str, stream: &str, seq: u64) -> Result<String> {
    let code = match stream {
        "header" => 'h',
        "fact" => 'f',
        "control" => 'c',
        _ => {
            return Err(StoreError::Invalid(format!(
                "invalid reference stream `{stream}`"
            )));
        }
    };
    Ok(format!("{session_id}\x01{code}{seq:016x}"))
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
        .map(|row| {
            ActiveActivationRecord::decode(
                super::text::optional_borrowed_text(row, 0, MAXIMUM_RECORD_PAYLOAD_BYTES)
                    .map_err(sql_error)?,
            )
        })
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
            || !matches!(self.st.as_str(), "retiring" | "purged")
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
    fn the_p_key_is_only_an_inbox_pause() {
        let raw = r#"{"p":true}"#;
        let meta = SessionCatalogMeta::decode(Some(raw)).unwrap();
        assert!(meta.inbox_paused);
        assert_eq!(meta.encode().unwrap(), raw);
        assert!(!SessionCatalogMeta::decode(Some("{}")).unwrap().inbox_paused);
    }

    #[test]
    fn scalar_session_meta_fast_path_matches_serde_and_falls_back_cleanly() {
        let scalar = SessionCatalogMeta {
            fs: 120,
            cs: 45,
            lb: 8192,
            ls: 44,
            inbox_paused: false,
            t: None,
            ds: 3,
            wd: None,
            ck: None,
        };
        let raw = scalar.encode().unwrap();
        assert_eq!(
            parse_scalar_session_meta::<String>(raw.as_bytes()),
            Some(scalar.clone())
        );
        assert_eq!(SessionCatalogMeta::decode(Some(&raw)).unwrap(), scalar);

        assert_eq!(
            parse_scalar_session_meta::<String>(b"{}"),
            Some(SessionCatalogMeta::default())
        );
        // Duplicate keys, leading zeros, and string/bool fields fall back to serde_json
        assert_eq!(
            parse_scalar_session_meta::<String>(br#"{"fs":1,"fs":2}"#),
            None
        );
        assert_eq!(parse_scalar_session_meta::<String>(br#"{"fs":01}"#), None);
        let with_title = SessionCatalogMeta {
            t: Some("Workbench".into()),
            ..scalar
        };
        let raw_title = with_title.encode().unwrap();
        assert_eq!(
            parse_scalar_session_meta::<String>(raw_title.as_bytes()),
            None
        );
        assert_eq!(
            SessionCatalogMeta::decode(Some(&raw_title)).unwrap(),
            with_title
        );
    }
}
