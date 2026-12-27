use super::{CancellationToken, Hit, ProductHistorySearch, Reply, Result, Scope, check, invalid};
use rsi_acp_protocol::observation::{ConversationId, ObservationHead, RecordKind};
use rsi_agent_session_protocol::{
    MAXIMUM_REFERENCE_SCAN_BYTES, MAXIMUM_REFERENCE_TEXT_BYTES, ReferenceBinding,
    ReferenceContentKind, ReferenceRecord, ReferenceSelection, ReferenceSource,
};
use rsi_conversation::ConversationIdentity;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::{collections::BTreeMap, sync::Arc};

pub(super) struct Admissions<'a> {
    pub authority: &'a super::HistoryAuthority,
    pub held: BTreeMap<rsi_execution::ExecutionLocation, rsi_execution::ExecutionOperation>,
}

impl<'a> Admissions<'a> {
    pub fn new(authority: &'a super::HistoryAuthority) -> Self {
        Self {
            authority,
            held: BTreeMap::new(),
        }
    }
}

pub(super) type NativeMetadata =
    BTreeMap<rsi_agent_session_protocol::SessionId, Arc<CachedNativeMeta>>;

#[derive(Clone, Debug)]
pub(super) struct CachedNativeMeta {
    pub header_sha256: String,
    pub coordinates: rsi_workspace_protocol::ExecutionCoordinates,
    pub protection: Option<rsi_agent_session_protocol::SessionProtectionScope>,
    pub label: String,
    pub durable_fact_seq: u64,
    pub observed_epoch: Option<u64>,
}

pub(super) fn format_coordinates_label(
    coordinates: &rsi_workspace_protocol::ExecutionCoordinates,
) -> String {
    let mut label = format!("{:?}:{}", coordinates.location(), coordinates.path());
    label.truncate(label.floor_char_boundary(512));
    label
}

pub(super) struct Source {
    pub identity: ReferenceSource,
    pub through: u64,
    pub coordinates: rsi_workspace_protocol::ExecutionCoordinates,
    pub protection: Option<CancellationToken>,
}

impl Source {
    pub fn observed(
        workspace: &rsi_workspace_protocol::WorkspaceRecord,
        id: &ConversationId,
        head: &ObservationHead,
    ) -> Result<Self> {
        if workspace.coordinates.location() != &rsi_execution::ExecutionLocation::Local
            || workspace.coordinates.path() != head.cwd
        {
            return Err(invalid("history source is outside the requested workspace"));
        }
        Ok(Self {
            identity: ReferenceSource::Observed {
                owner: "acp".into(),
                id: id.as_str().into(),
                epoch: head.epoch,
            },
            through: head.through,
            coordinates: workspace.coordinates.clone(),
            protection: None,
        })
    }
}

pub(super) fn check_protection(protection: Option<&CancellationToken>) -> Result<()> {
    if protection.is_some_and(CancellationToken::is_cancelled) {
        return Err(super::ApiError::Unauthorized);
    }
    Ok(())
}

pub(super) struct Document {
    pub metadata_json: String,
    pub text: String,
}
#[derive(Default)]
pub(super) struct Batch {
    pub documents: Vec<Document>,
    pub through: u64,
    pub horizon: u64,
    pub omissions: u64,
    pub has_more: bool,
    pub retained: usize,
}
impl Batch {
    pub(super) fn append_native(
        &mut self,
        identity: &ReferenceSource,
        window: &rsi_agent_store_protocol::StoreHistoryWindow,
    ) -> Result<()> {
        self.through = window.through_seq;
        self.horizon = window.durable_seq;
        self.has_more = self.through < self.horizon;
        for fact in &window.facts {
            let fields =
                rsi_agent_references::reference_texts(fact).map(|field| (field.record, field.text));
            if !self.append_original(identity, fields, fact.encoded_len())? {
                self.through = fact.seq() - 1;
                self.has_more = true;
                break;
            }
        }
        if !window.omitted.is_empty() {
            self.omissions += rsi_counters::observe!(
                Counting,
                window
                    .omitted
                    .iter()
                    .filter(|record| record.seq <= self.through)
                    .count()
            ) as u64;
        }
        Ok(())
    }

    fn append_original<T: AsRef<str> + Into<String>>(
        &mut self,
        source: &ReferenceSource,
        fields: impl Iterator<Item = (ReferenceRecord, T)>,
        encoded: usize,
    ) -> Result<bool> {
        let start = self.documents.len();
        let mut bytes = 0;
        let mut omissions = 0;
        for (record, text) in fields {
            if text.as_ref().is_empty()
                || (record.kind == ReferenceContentKind::ToolEvidence
                    && !visible_tool_text(text.as_ref()))
            {
                continue;
            }
            if text.as_ref().len() > MAXIMUM_REFERENCE_TEXT_BYTES || record.validate().is_err() {
                omissions += 1;
                continue;
            }
            let document = document(source, &record, text, self.horizon, encoded);
            bytes += document.metadata_json.len() + document.text.len() + 128;
            self.documents.push(document);
        }
        if self.retained + bytes > 64 * 1024 * 1024 || self.documents.len() > 8192 {
            let fields = self.documents.len() - start;
            self.documents.truncate(start);
            if bytes > 64 * 1024 * 1024 || fields > 8192 {
                return Err(invalid("one original exceeds the derived indexing budget"));
            }
            return Ok(false);
        }
        self.retained += bytes;
        self.omissions += omissions;
        Ok(true)
    }
}

fn visible_tool_text(text: &str) -> bool {
    // Only explicit display text can be indexed. A serialized payload in that
    // field is still a Tool envelope, even if an adapter labeled it as prose.
    let trimmed = text.trim();
    if trimmed.is_empty() || text.bytes().any(|b| matches!(b,0..=8|11..=12|14..=31|127)) {
        return false;
    }
    !trimmed.starts_with(['{', '['])
        || serde_json::from_str::<serde::de::IgnoredAny>(trimmed).is_err()
}

fn text_digest(text: &str) -> String {
    rsi_counters::observe!(Fingerprinting);
    hex::encode(rsi_counters::observe!(
        Hashing,
        Sha256::digest(text.as_bytes())
    ))
}

fn encode_kind(kind: ReferenceContentKind) -> &'static str {
    match kind {
        ReferenceContentKind::Human => "h",
        ReferenceContentKind::Assistant => "a",
        ReferenceContentKind::ToolEvidence => "t",
    }
}

fn decode_kind(tag: &str) -> Result<ReferenceContentKind> {
    match tag {
        "h" => Ok(ReferenceContentKind::Human),
        "a" => Ok(ReferenceContentKind::Assistant),
        "t" => Ok(ReferenceContentKind::ToolEvidence),
        _ => Err(invalid("invalid cached reference kind")),
    }
}

pub(super) fn document(
    source: &ReferenceSource,
    record: &ReferenceRecord,
    text: impl Into<String>,
    through: u64,
    encoded: usize,
) -> Document {
    let text = text.into();
    let digest = (text.len() > 4096).then(|| text_digest(&text));
    let digest_str = digest.as_deref().unwrap_or("");
    let kind_str = encode_kind(record.kind);
    let metadata_json = match source {
        ReferenceSource::Native { binding } => format!(
            "v1\nn\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            binding.session_id.as_str(),
            binding.header_sha256,
            record.sequence,
            kind_str,
            record.content_index,
            through,
            text.len(),
            encoded,
            digest_str,
        ),
        ReferenceSource::Observed { owner, id, epoch } => format!(
            "v1\no\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            owner,
            id,
            epoch,
            record.sequence,
            kind_str,
            record.content_index,
            through,
            text.len(),
            encoded,
            digest_str,
        ),
    };
    Document {
        metadata_json,
        text,
    }
}

pub(super) fn indexed_selection(
    metadata: &[u8],
    text: &str,
    expected: &ReferenceSource,
) -> Result<(ReferenceSource, ReferenceSelection)> {
    let (source, record, through_seq, end, scanned_bytes, digest) = if let Some(rest) =
        metadata.strip_prefix(b"v1\n")
    {
        let raw = std::str::from_utf8(rest).map_err(invalid)?;
        let mut parts = raw.split('\n');
        let source = match parts.next().ok_or_else(|| invalid("truncated metadata"))? {
            "n" => {
                let sid = parts.next().ok_or_else(|| invalid("missing session_id"))?;
                let sha = parts
                    .next()
                    .ok_or_else(|| invalid("missing header_sha256"))?;
                let binding = ReferenceBinding {
                    session_id: rsi_agent_session_protocol::SessionId::new(sid).map_err(invalid)?,
                    header_sha256: sha.to_owned(),
                };
                binding.validate().map_err(invalid)?;
                ReferenceSource::Native { binding }
            }
            "o" => {
                let owner = parts
                    .next()
                    .ok_or_else(|| invalid("missing owner"))?
                    .to_owned();
                let id = parts
                    .next()
                    .ok_or_else(|| invalid("missing id"))?
                    .to_owned();
                let epoch: u64 = parts
                    .next()
                    .ok_or_else(|| invalid("missing epoch"))?
                    .parse()
                    .map_err(invalid)?;
                let src = ReferenceSource::Observed { owner, id, epoch };
                src.validate().map_err(invalid)?;
                src
            }
            _ => return Err(invalid("unknown metadata source tag")),
        };
        let sequence: u64 = parts
            .next()
            .ok_or_else(|| invalid("missing sequence"))?
            .parse()
            .map_err(invalid)?;
        let kind = decode_kind(parts.next().ok_or_else(|| invalid("missing kind"))?)?;
        let content_index: usize = parts
            .next()
            .ok_or_else(|| invalid("missing content_index"))?
            .parse()
            .map_err(invalid)?;
        let record = ReferenceRecord {
            sequence,
            kind,
            content_index,
        };
        record.validate().map_err(invalid)?;
        let through_seq: u64 = parts
            .next()
            .ok_or_else(|| invalid("missing through_seq"))?
            .parse()
            .map_err(invalid)?;
        let end: usize = parts
            .next()
            .ok_or_else(|| invalid("missing length"))?
            .parse()
            .map_err(invalid)?;
        let scanned_bytes: usize = parts
            .next()
            .ok_or_else(|| invalid("missing scanned_bytes"))?
            .parse()
            .map_err(invalid)?;
        let digest_raw = parts.next().ok_or_else(|| invalid("missing digest"))?;
        if parts.next().is_some() {
            return Err(invalid("trailing metadata fields"));
        }
        let digest = (!digest_raw.is_empty()).then(|| digest_raw.to_owned());
        (source, record, through_seq, end, scanned_bytes, digest)
    } else {
        return Err(invalid("obsolete history metadata encoding"));
    };
    if &source != expected {
        return Err(invalid("cached source identity mismatch"));
    }
    if end != text.len() {
        return Err(invalid("invalid cached body length"));
    }
    let selection = ReferenceSelection {
        record,
        through_seq,
        start: 0,
        end,
        text_sha256: digest.unwrap_or_else(|| text_digest(text)),
        scanned_bytes,
    };
    Ok((source, selection))
}

fn observed(source: &ReferenceSource) -> Result<(ConversationId, u64)> {
    match source {
        ReferenceSource::Observed { owner, id, epoch } if owner == "acp" => {
            Ok((ConversationId::new(id).map_err(invalid)?, *epoch))
        }
        _ => Err(invalid("unsupported observed history source")),
    }
}
/// Preserve source positions, including hidden items, for exact selections.
fn external_parts(
    kind: RecordKind,
    value: &mut Value,
) -> Option<(ReferenceContentKind, &mut [Value])> {
    use ReferenceContentKind::{Assistant, Human, ToolEvidence};
    let (role, parts) = match kind {
        RecordKind::User => (Human, value.as_array_mut()?.as_mut_slice()),
        RecordKind::Update => match value.get("sessionUpdate")?.as_str()? {
            "user_message_chunk" => (Human, std::slice::from_mut(value.get_mut("content")?)),
            "agent_message_chunk" => (Assistant, std::slice::from_mut(value.get_mut("content")?)),
            "tool_call" | "tool_call_update" => (
                ToolEvidence,
                value.get_mut("content")?.as_array_mut()?.as_mut_slice(),
            ),
            _ => return None,
        },
        RecordKind::Permission => return None,
    };
    Some((role, parts))
}

fn take_text(kind: ReferenceContentKind, part: &mut Value) -> Option<String> {
    let block = if kind == ReferenceContentKind::ToolEvidence {
        if part["type"] != "content" {
            return None;
        }
        part.get_mut("content")?
    } else {
        part
    };
    if block["type"] != "text" {
        return None;
    }
    let Value::String(text) = block.get_mut("text")?.take() else {
        return None;
    };
    Some(text)
}

impl ProductHistorySearch {
    pub(super) fn cache_native_sources(
        &self,
        entries: impl IntoIterator<Item = rsi_agent_store_protocol::StoreHistorySource>,
        observed_epoch: Option<u64>,
        output: &mut NativeMetadata,
    ) {
        let mut missing = Vec::new();
        {
            let mut cache = self.native_meta.lock().expect("native history metadata");
            for entry in entries {
                if !entry.header.is_before_first_turn(entry.durable_fact_seq)
                    && let Some(meta) = cache.get_mut(entry.header.session_id())
                {
                    if meta.durable_fact_seq != entry.durable_fact_seq
                        || observed_epoch.is_some() && observed_epoch != meta.observed_epoch
                    {
                        let current = Arc::make_mut(meta);
                        current.durable_fact_seq = entry.durable_fact_seq;
                        current.observed_epoch = observed_epoch;
                    }
                    output.insert(entry.header.session_id().clone(), Arc::clone(meta));
                } else {
                    missing.push(entry);
                }
            }
        }
        if missing.is_empty() {
            return;
        }
        // Header fingerprinting can encode a cold Header. Keep it outside the shared lock.
        let mut additions = Vec::with_capacity(missing.len());
        for entry in missing {
            let header = entry.header;
            let meta = Arc::new(CachedNativeMeta {
                header_sha256: header.fingerprint().to_owned(),
                coordinates: header.coordinates().clone(),
                protection: header.protection().cloned(),
                label: format_coordinates_label(header.coordinates()),
                durable_fact_seq: entry.durable_fact_seq,
                observed_epoch,
            });
            if !header.is_before_first_turn(entry.durable_fact_seq) {
                additions.push((header.session_id().clone(), Arc::clone(&meta)));
            }
            output.insert(header.session_id().clone(), meta);
        }
        let mut cache = self.native_meta.lock().expect("native history metadata");
        if cache.len() + additions.len() > 8192 {
            cache.clear();
        }
        cache.extend(additions);
    }

    pub(super) fn admit_location(
        &self,
        access: &mut Admissions<'_>,
        coordinates: &rsi_execution::ExecutionCoordinates,
    ) -> Result<()> {
        let location = coordinates.location();
        if access.held.contains_key(location) {
            return access
                .authority
                .recheck(self.resolver.as_ref(), coordinates);
        }
        let permit = access.authority.admit(
            self.resolver.as_ref(),
            coordinates,
            rsi_execution::ExecutionAdmissionKind::Scope,
        )?;
        access.held.insert(location.clone(), permit);
        Ok(())
    }

    pub(super) fn admit_protection(
        &self,
        authority: &super::HistoryAuthority,
        protection: Option<&rsi_agent_session_protocol::SessionProtectionScope>,
    ) -> Result<Option<CancellationToken>> {
        match (protection, authority) {
            (None, _) => Ok(None),
            (Some(scope), super::HistoryAuthority::Caller(origin)) => self
                .protection
                .as_ref()
                .ok_or(super::ApiError::Unauthorized)?
                .view(scope, origin)
                .map(Some)
                .map_err(|_| super::ApiError::Unauthorized),
            (Some(_), _) => Err(super::ApiError::Unauthorized),
        }
    }

    pub(super) fn admit_cached_native_meta(
        &self,
        access: &mut Admissions<'_>,
        workspace: &rsi_workspace_protocol::WorkspaceRecord,
        session_id: &rsi_agent_session_protocol::SessionId,
        meta: &CachedNativeMeta,
    ) -> Result<Source> {
        if workspace.coordinates != meta.coordinates {
            return Err(invalid("history source is outside the requested workspace"));
        }
        let protection = self.admit_protection(access.authority, meta.protection.as_ref())?;
        self.admit_location(access, &workspace.coordinates)?;
        Ok(Source {
            identity: ReferenceSource::Native {
                binding: ReferenceBinding {
                    session_id: session_id.clone(),
                    header_sha256: meta.header_sha256.clone(),
                },
            },
            through: meta.durable_fact_seq,
            coordinates: meta.coordinates.clone(),
            protection,
        })
    }

    pub(super) async fn authorize(
        &self,
        access: &mut Admissions<'_>,
        scope: &Scope,
        stop: &CancellationToken,
    ) -> Result<Source> {
        let workspace = self
            .workspaces
            .find(&scope.workspace)
            .await
            .map_err(invalid)?
            .ok_or_else(|| invalid("Workspace is not registered"))?;
        check(stop)?;
        self.admit_location(access, &workspace.coordinates)?;
        let source = match &scope.conversation {
            ConversationIdentity::Native(id) => {
                let summary = self.store.session_summary(id).await.map_err(invalid)?;
                if summary.is_blank() || summary.header.coordinates() != &workspace.coordinates {
                    return Err(invalid(
                        "native history source is unavailable for this workspace",
                    ));
                }
                let protection =
                    self.admit_protection(access.authority, summary.header.protection())?;
                Source {
                    identity: ReferenceSource::Native {
                        binding: ReferenceBinding {
                            session_id: id.clone(),
                            header_sha256: summary.header.fingerprint().to_owned(),
                        },
                    },
                    through: summary.durable_fact_seq,
                    coordinates: workspace.coordinates,
                    protection,
                }
            }
            ConversationIdentity::External(id) => {
                let (_, head) = self
                    .external
                    .heads(vec![id.clone()])
                    .await
                    .map_err(invalid)?
                    .pop()
                    .ok_or_else(|| invalid("observed history source is unavailable"))?;
                Source::observed(&workspace, id, &head)?
            }
        };
        check(stop)?;
        Ok(source)
    }

    pub(super) async fn native_window(
        &self,
        session: &rsi_agent_session_protocol::SessionId,
        after: u64,
    ) -> Result<rsi_agent_store_protocol::StoreHistoryWindow> {
        self.store
            .read_history_fact_windows(
                vec![(session.clone(), after)],
                rsi_agent_store_protocol::MAXIMUM_STORE_WINDOW_FACTS,
                MAXIMUM_REFERENCE_SCAN_BYTES,
            )
            .await
            .map_err(invalid)?
            .pop()
            .expect("nonempty history selection")
            .map_err(invalid)
    }

    pub(super) async fn batch(
        &self,
        source: &Source,
        after: u64,
        stop: &CancellationToken,
    ) -> Result<Batch> {
        let mut batch = Batch {
            through: after,
            horizon: after,
            ..Batch::default()
        };
        match &source.identity {
            ReferenceSource::Native { binding } => {
                check(stop)?;
                let window = self.native_window(&binding.session_id, after).await?;
                check(stop)?;
                batch.append_native(&source.identity, &window)?;
            }
            ReferenceSource::Observed { .. } => {
                let (id, epoch) = observed(&source.identity)?;
                let (page, inline) = self
                    .external
                    .page(&id, epoch, after)
                    .await
                    .map_err(invalid)?;
                check(stop)?;
                batch.horizon = page.records.last().map_or(after, |r| r.sequence);
                batch.has_more = page.has_more;
                // The page may include later small records past a non-inline one.
                let mut remaining = MAXIMUM_REFERENCE_SCAN_BYTES - inline;
                for record in page.records {
                    let sequence = record.sequence;
                    let kind = record.kind;
                    let encoded = record.bytes;
                    let mut value = if let Some(value) = record.value {
                        value
                    } else {
                        if encoded > remaining {
                            batch.has_more = true;
                            break;
                        }
                        remaining -= encoded;
                        let original = self
                            .external
                            .original(&id, epoch, sequence, sequence)
                            .await
                            .map_err(invalid)?;
                        check(stop)?;
                        original.value
                    };
                    if let Some((kind, parts)) = external_parts(kind, &mut value) {
                        let fields =
                            parts
                                .iter_mut()
                                .enumerate()
                                .filter_map(|(content_index, part)| {
                                    Some((
                                        ReferenceRecord {
                                            sequence,
                                            kind,
                                            content_index,
                                        },
                                        take_text(kind, part)?,
                                    ))
                                });
                        if !batch.append_original(&source.identity, fields, encoded)? {
                            batch.has_more = true;
                            break;
                        }
                    }
                    batch.through = sequence;
                }
            }
        }
        Ok(batch)
    }
    pub(super) async fn read_original(
        &self,
        hit: &Hit,
        offset: usize,
        stop: &CancellationToken,
    ) -> Result<Reply> {
        let selected = &hit.original;
        let window;
        let text = match &hit.source {
            ReferenceSource::Native { binding } => {
                window = self
                    .store
                    .read_fact_window(
                        &binding.session_id,
                        selected.record.sequence - 1,
                        1,
                        MAXIMUM_REFERENCE_SCAN_BYTES,
                    )
                    .await
                    .map_err(invalid)?;
                check(stop)?;
                rsi_agent_references::selected_native_text(&window, selected, selected.end)
                    .map_err(invalid)?
            }
            ReferenceSource::Observed { .. } => {
                std::borrow::Cow::Owned(self.observed_original(&hit.source, selected, stop).await?)
            }
        };
        if text_digest(&text) != selected.text_sha256 {
            return Err(invalid("indexed candidate does not match the original"));
        }
        let start = text.floor_char_boundary(offset);
        let end = text.floor_char_boundary((start + 65536).min(text.len()));
        Ok(Reply::Original {
            hit: hit.clone(),
            offset: start,
            next_offset: end,
            has_more: end < text.len(),
            text: if start == 0 && end == text.len() {
                text.into_owned()
            } else {
                text[start..end].to_owned()
            },
        })
    }

    pub(super) async fn observed_original(
        &self,
        source: &ReferenceSource,
        selected: &ReferenceSelection,
        stop: &CancellationToken,
    ) -> Result<String> {
        let (id, epoch) = observed(source)?;
        let mut original = self
            .external
            .original(&id, epoch, selected.record.sequence, selected.through_seq)
            .await
            .map_err(invalid)?;
        check(stop)?;
        let record = &selected.record;
        let text = external_parts(original.kind, &mut original.value)
            .filter(|(kind, _)| *kind == record.kind)
            .and_then(|(kind, parts)| take_text(kind, parts.get_mut(record.content_index)?))
            .ok_or_else(|| invalid("observed content is not exportable"))?;
        if original.bytes != selected.scanned_bytes || text.len() != selected.end {
            return Err(invalid("indexed candidate does not match the original"));
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[tokio::test]
    #[expect(
        clippy::too_many_lines,
        reason = "Keep one indexing and pagination workflow together across unchanged and changed durable cuts"
    )]
    async fn unchanged_indexing_preserves_a_query_page_but_new_content_expires_it() {
        use super::super::{Coverage, Reply, cache::Cache};
        use rsi_history_api::{QueryProgress, QueryScope, SourceCoverage};
        let directory = tempfile::tempdir().unwrap();
        let cache = Cache::open(directory.path().join("cache")).await.unwrap();
        let identity = ReferenceSource::Observed {
            owner: "acp".into(),
            id: "source".into(),
            epoch: 1,
        };
        let scope: Scope = serde_json::from_value(
            json!({"workspace":"a".repeat(64),"conversation":{"kind":"external","id":"source"}}),
        )
        .unwrap();
        let key = super::super::cache::key(&scope);
        let mut batch = Batch {
            documents: vec![],
            through: 65,
            horizon: 65,
            omissions: 0,
            has_more: false,
            retained: 0,
        };
        for sequence in 1..=65 {
            assert!(
                batch
                    .append_original(
                        &identity,
                        std::iter::once((
                            ReferenceRecord {
                                sequence,
                                kind: ReferenceContentKind::Human,
                                content_index: 0
                            },
                            "needle"
                        )),
                        128
                    )
                    .unwrap()
            );
        }
        let previous = cache
            .coverage(key.clone(), identity.clone(), CancellationToken::new())
            .await
            .unwrap();
        let Reply::Coverage { coverage } = cache
            .advance(key.clone(), previous, batch, CancellationToken::new())
            .await
            .unwrap()
        else {
            panic!("indexed coverage")
        };
        let query = |after, coverage: Coverage| {
            cache.query(
                QueryScope::AccessibleHost,
                "needle".into(),
                after,
                crate::authority::Principal::Local,
                vec![(
                    key.clone(),
                    SourceCoverage {
                        scope: scope.clone(),
                        label: "source".into(),
                        coverage,
                        unavailable: false,
                        reference_allowed: true,
                    },
                )],
                QueryProgress::default(),
                CancellationToken::new(),
            )
        };
        let Reply::Matches {
            next: Some(cursor), ..
        } = query(None, coverage.clone()).await.unwrap()
        else {
            panic!("first page")
        };
        let empty = Batch {
            documents: vec![],
            through: 65,
            horizon: 65,
            omissions: 0,
            has_more: false,
            retained: 0,
        };
        cache
            .advance(
                key.clone(),
                coverage.clone(),
                empty,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            matches!(query(Some(cursor.clone()), coverage.clone()).await.unwrap(), Reply::Matches { matches, .. } if matches.len()==1)
        );
        let mut changed = Batch {
            documents: vec![],
            through: 66,
            horizon: 66,
            omissions: 0,
            has_more: false,
            retained: 0,
        };
        changed
            .append_original(
                &identity,
                std::iter::once((
                    ReferenceRecord {
                        sequence: 66,
                        kind: ReferenceContentKind::Human,
                        content_index: 0,
                    },
                    "needle",
                )),
                128,
            )
            .unwrap();
        cache
            .advance(
                key.clone(),
                coverage.clone(),
                changed,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(matches!(
            query(Some(cursor), coverage).await.unwrap(),
            Reply::Stale { .. }
        ));
        cache.close().await;
    }
    #[test]
    fn observed_fields_keep_source_indices_and_transfer_their_text() {
        let mut value =
            json!([{"type":"image","text":"private"},{"type":"text","text":"z".repeat(65536)}]);
        let buffer = value[1]["text"].as_str().unwrap().as_ptr();
        let (kind, parts) = external_parts(RecordKind::User, &mut value).unwrap();
        assert_eq!(kind, ReferenceContentKind::Human);
        assert!(take_text(kind, &mut parts[0]).is_none());
        let text = take_text(kind, &mut parts[1]).unwrap();
        assert_eq!(text.len(), 65536);
        assert!(text.as_ptr() == buffer, "copied the decoded observed text");
    }

    #[test]
    fn external_text_export_excludes_thoughts_permissions_and_raw_tool_json() {
        let mut visible = json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"可见🦀"}});
        assert!(external_parts(RecordKind::Permission, &mut visible).is_none());
        let (kind, parts) = external_parts(RecordKind::Update, &mut visible).unwrap();
        assert_eq!(kind, ReferenceContentKind::Assistant);
        assert_eq!(take_text(kind, &mut parts[0]).as_deref(), Some("可见🦀"));
        let mut thought = json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"hidden"}});
        assert!(external_parts(RecordKind::Update, &mut thought).is_none());
        let mut tool = json!({"sessionUpdate":"tool_call_update","rawInput":{"private":"secret"},"rawOutput":{"private":"secret"},"content":[
            {"type":"diff","path":"secret","newText":"excluded","content":{"type":"text","text":"hidden"}},
            {"type":"content","content":{"type":"text","text":"explicit evidence"}},
            {"type":"content","content":{"type":"image","text":"excluded"}}
        ]});
        let (kind, parts) = external_parts(RecordKind::Update, &mut tool).unwrap();
        assert_eq!(kind, ReferenceContentKind::ToolEvidence);
        assert_eq!(parts.len(), 3);
        assert!(take_text(kind, &mut parts[0]).is_none());
        assert_eq!(
            take_text(kind, &mut parts[1]).as_deref(),
            Some("explicit evidence")
        );
        assert!(take_text(kind, &mut parts[2]).is_none());
    }
    #[test]
    fn many_small_fields_pause_before_the_original_without_losing_progress_or_omitting_text() {
        let source = ReferenceSource::Observed {
            owner: "acp".into(),
            id: "source".into(),
            epoch: 1,
        };
        let mut batch = Batch {
            documents: vec![],
            through: 0,
            horizon: 10,
            omissions: 0,
            has_more: true,
            retained: 0,
        };
        let fields = |sequence| {
            (0..1024).map(move |content_index| {
                (
                    ReferenceRecord {
                        sequence,
                        kind: ReferenceContentKind::Human,
                        content_index,
                    },
                    "x",
                )
            })
        };
        for sequence in 1..=8 {
            assert!(
                batch
                    .append_original(&source, fields(sequence), 8192)
                    .unwrap()
            );
        }
        let retained = batch.retained;
        assert!(!batch.append_original(&source, fields(9), 8192).unwrap());
        assert_eq!(batch.documents.len(), 8192);
        assert_eq!(batch.retained, retained);
        assert_eq!(batch.omissions, 0);
        let mut next = Batch {
            documents: vec![],
            through: 8,
            horizon: 10,
            omissions: 0,
            has_more: true,
            retained: 0,
        };
        assert!(next.append_original(&source, fields(9), 8192).unwrap());
        assert_eq!(
            indexed_selection(
                next.documents[0].metadata_json.as_bytes(),
                &next.documents[0].text,
                &source,
            )
            .unwrap()
            .1
            .record
            .sequence,
            9
        );
    }
}
