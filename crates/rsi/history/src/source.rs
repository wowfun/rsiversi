use super::{CancellationToken, Hit, ProductHistorySearch, Result, Scope, check, invalid};
use rsi_acp_protocol::observation::{ConversationId, Record, RecordKind};
use rsi_agent_session_protocol::{
    MAXIMUM_REFERENCE_SCAN_BYTES, MAXIMUM_REFERENCE_TEXT_BYTES, ReferenceBinding,
    ReferenceContentKind, ReferenceRecord, ReferenceSelection, ReferenceSource,
};
use rsi_conversation::ConversationIdentity;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::{collections::BTreeMap, sync::Arc};

pub(super) type Admissions =
    BTreeMap<rsi_execution::ExecutionLocation, Arc<rsi_execution::ExecutionOperation>>;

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
    let label = format!("{:?}:{}", coordinates.location(), coordinates.path());
    label[..label.floor_char_boundary(label.len().min(512))].to_owned()
}

pub(super) fn build_native_batch(
    identity: &ReferenceSource,
    window: &rsi_agent_store_protocol::StoreHistoryWindow,
) -> Result<Batch> {
    let mut batch = Batch {
        documents: Vec::new(),
        through: window.through_seq,
        horizon: window.durable_seq,
        omissions: 0,
        has_more: window.through_seq < window.durable_seq,
        retained: 0,
    };
    for fact in &window.facts {
        let texts = rsi_agent_references::reference_texts(fact);
        let fields = texts
            .iter()
            .map(|field| (field.record.clone(), field.text.as_ref()));
        if !batch.append_original(identity, fields, fact.encoded_len())? {
            batch.through = fact.seq() - 1;
            batch.has_more = true;
            break;
        }
    }
    batch.omissions += window
        .omitted
        .iter()
        .filter(|record| record.seq <= batch.through)
        .count() as u64;
    Ok(batch)
}

pub(super) struct Source {
    pub identity: ReferenceSource,
    pub coordinates: rsi_workspace_protocol::ExecutionCoordinates,
    _admission: Arc<rsi_execution::ExecutionOperation>,
    pub protection: CancellationToken,
    pub protected: bool,
}
pub(super) struct Original {
    pub text: String,
}
pub(super) struct Document {
    pub metadata_json: String,
    pub text: String,
}
pub(super) struct Batch {
    pub documents: Vec<Document>,
    pub through: u64,
    pub horizon: u64,
    pub omissions: u64,
    pub has_more: bool,
    pub retained: usize,
}
impl Batch {
    fn append_original<'a>(
        &mut self,
        source: &ReferenceSource,
        fields: impl Iterator<Item = (ReferenceRecord, &'a str)>,
        encoded: usize,
    ) -> Result<bool> {
        let mut documents = Vec::new();
        let mut bytes = 0;
        let mut omissions = 0;
        for (record, text) in fields {
            if text.is_empty() {
                continue;
            }
            if text.len() > MAXIMUM_REFERENCE_TEXT_BYTES || record.validate().is_err() {
                omissions += 1;
                continue;
            }
            let document = document(source, record, text, self.horizon, encoded)?;
            bytes += document.metadata_json.len() + document.text.len() + 128;
            documents.push(document);
        }
        if bytes > 64 * 1024 * 1024 || documents.len() > 8192 {
            return Err(invalid("one original exceeds the derived indexing budget"));
        }
        if self.retained + bytes > 64 * 1024 * 1024 || self.documents.len() + documents.len() > 8192
        {
            return Ok(false);
        }
        self.retained += bytes;
        self.documents.extend(documents);
        self.omissions += omissions;
        Ok(true)
    }
}

fn document(
    source: &ReferenceSource,
    record: ReferenceRecord,
    text: &str,
    through: u64,
    encoded: usize,
) -> Result<Document> {
    let hit = Hit {
        source: source.clone(),
        original: ReferenceSelection {
            record,
            through_seq: through,
            start: 0,
            end: text.len(),
            text_sha256: hex::encode(Sha256::digest(text.as_bytes())),
            scanned_bytes: encoded,
        },
        preview: text[..text.floor_char_boundary(text.len().min(2048))].into(),
    };
    hit.validate()?;
    let metadata_json = serde_json::to_string(&hit).map_err(invalid)?;
    Ok(Document {
        metadata_json,
        text: text.into(),
    })
}
fn observed(source: &ReferenceSource) -> Result<(ConversationId, u64)> {
    match source {
        ReferenceSource::Observed { owner, id, epoch } if owner == "acp" => {
            Ok((ConversationId::new(id).map_err(invalid)?, *epoch))
        }
        _ => Err(invalid("unsupported observed history source")),
    }
}
/// Closed, explicitly visible external text fields. No rawInput/rawOutput or thoughts.
fn external_texts(kind: RecordKind, value: &Value) -> Vec<(ReferenceContentKind, usize, &str)> {
    fn text(part: &Value) -> Option<&str> {
        part.get("text").and_then(Value::as_str)
    }
    match kind {
        RecordKind::User => value
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(index, part)| {
                if part["type"] == "text" {
                    text(part).map(|s| (ReferenceContentKind::Human, index, s))
                } else {
                    None
                }
            })
            .collect(),
        RecordKind::Update => match value["sessionUpdate"].as_str() {
            Some("agent_message_chunk" | "user_message_chunk")
                if value["content"]["type"] == "text" =>
            {
                text(&value["content"])
                    .map(|s| {
                        vec![(
                            if value["sessionUpdate"] == "user_message_chunk" {
                                ReferenceContentKind::Human
                            } else {
                                ReferenceContentKind::Assistant
                            },
                            0,
                            s,
                        )]
                    })
                    .unwrap_or_default()
            }
            Some("tool_call" | "tool_call_update") => value["content"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .filter_map(|(index, part)| {
                    if part["type"] == "content" && part["content"]["type"] == "text" {
                        text(&part["content"])
                            .map(|s| (ReferenceContentKind::ToolEvidence, index, s))
                    } else {
                        None
                    }
                })
                .collect(),
            _ => Vec::new(),
        },
        RecordKind::Permission => Vec::new(),
    }
}
impl ProductHistorySearch {
    pub(super) fn cache_native_sources(
        &self,
        entries: &[&rsi_agent_store_protocol::StoreHistorySource],
        observed_epoch: Option<u64>,
    ) -> Result<Vec<CachedNativeMeta>> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let mut resolved: Vec<Option<CachedNativeMeta>> = vec![None; entries.len()];
        let mut missing_indices: Vec<usize> = Vec::new();
        {
            let mut cache = self
                .native_meta
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (idx, entry) in entries.iter().enumerate() {
                if !entry.header.is_before_first_turn(entry.durable_fact_seq)
                    && let Some(cached) = cache.get_mut(entry.header.session_id())
                {
                    cached.durable_fact_seq = entry.durable_fact_seq;
                    if observed_epoch.is_some() {
                        cached.observed_epoch = observed_epoch;
                    }
                    resolved[idx] = Some(cached.clone());
                    continue;
                }
                missing_indices.push(idx);
            }
        }
        if !missing_indices.is_empty() {
            let build_one = |entry: &rsi_agent_store_protocol::StoreHistorySource| -> Result<CachedNativeMeta> {
                Ok(CachedNativeMeta {
                    header_sha256: entry.header.fingerprint().map_err(invalid)?,
                    coordinates: entry.header.coordinates().clone(),
                    protection: entry.header.protection().cloned(),
                    label: format_coordinates_label(entry.header.coordinates()),
                    durable_fact_seq: entry.durable_fact_seq,
                    observed_epoch,
                })
            };
            let computed: Vec<(usize, CachedNativeMeta)> = if missing_indices.len() >= 32 {
                let workers = missing_indices.len().min(4);
                let chunk_size = missing_indices.len().div_ceil(workers);
                let mut results: Vec<Result<Vec<(usize, CachedNativeMeta)>>> =
                    Vec::with_capacity(workers);
                std::thread::scope(|scope| {
                    let mut handles = Vec::with_capacity(workers);
                    for chunk in missing_indices.chunks(chunk_size) {
                        handles.push(scope.spawn(move || {
                            let mut part = Vec::with_capacity(chunk.len());
                            for &idx in chunk {
                                part.push((idx, build_one(entries[idx])?));
                            }
                            Ok::<_, super::ApiError>(part)
                        }));
                    }
                    for handle in handles {
                        results.push(
                            handle
                                .join()
                                .unwrap_or_else(|_| Err(invalid("header fingerprint worker panicked"))),
                        );
                    }
                });
                let mut merged = Vec::with_capacity(missing_indices.len());
                for part in results {
                    merged.extend(part?);
                }
                merged
            } else {
                let mut out = Vec::with_capacity(missing_indices.len());
                for idx in missing_indices {
                    out.push((idx, build_one(entries[idx])?));
                }
                out
            };
            let mut cache = self
                .native_meta
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if cache.len().saturating_add(computed.len()) > 8192 {
                cache.clear();
            }
            for (idx, meta) in computed {
                let entry = entries[idx];
                if !entry.header.is_before_first_turn(entry.durable_fact_seq) {
                    cache.insert(entry.header.session_id().clone(), meta.clone());
                }
                resolved[idx] = Some(meta);
            }
        }
        Ok(resolved
            .into_iter()
            .map(|item| item.expect("resolved native metadata"))
            .collect())
    }

    pub(super) fn admit_cached_native_meta(
        &self,
        authority: &super::HistoryAuthority,
        workspace: &rsi_workspace_protocol::WorkspaceRecord,
        session_id: &rsi_agent_session_protocol::SessionId,
        meta: &CachedNativeMeta,
        admissions: &mut Admissions,
    ) -> Result<Source> {
        let current = authority.admit(self.resolver.as_ref(), &workspace.coordinates)?;
        let admission = admissions
            .entry(workspace.coordinates.location().clone())
            .or_insert_with(|| Arc::new(current))
            .clone();
        if workspace.coordinates != meta.coordinates {
            return Err(invalid("history source is outside the requested workspace"));
        }
        let protection = match (&meta.protection, authority) {
            (None, _) => CancellationToken::new(),
            (Some(scope), super::HistoryAuthority::Caller(origin)) => self
                .protection
                .as_ref()
                .ok_or(rsi_api_protocol::ApiError::Unauthorized)?
                .view(scope, origin)
                .map_err(|_| rsi_api_protocol::ApiError::Unauthorized)?,
            _ => return Err(rsi_api_protocol::ApiError::Unauthorized),
        };
        Ok(Source {
            identity: ReferenceSource::Native {
                binding: ReferenceBinding {
                    session_id: session_id.clone(),
                    header_sha256: meta.header_sha256.clone(),
                },
            },
            coordinates: meta.coordinates.clone(),
            _admission: admission,
            protection,
            protected: meta.protection.is_some(),
        })
    }

    pub(super) async fn authorize(
        &self,
        authority: &super::HistoryAuthority,
        scope: &Scope,
        stop: &CancellationToken,
    ) -> Result<Source> {
        self.authorize_shared(authority, scope, stop, &mut Admissions::new())
            .await
    }
    pub(super) async fn authorize_shared(
        &self,
        authority: &super::HistoryAuthority,
        scope: &Scope,
        stop: &CancellationToken,
        admissions: &mut Admissions,
    ) -> Result<Source> {
        let workspace = self
            .workspaces
            .find(&scope.workspace)
            .await
            .map_err(invalid)?
            .ok_or_else(|| invalid("Workspace is not registered"))?;
        check(stop)?;
        // A fresh check never substitutes for the pin retained through accepted work.
        let current = authority.admit(self.resolver.as_ref(), &workspace.coordinates)?;
        let admission = admissions
            .entry(workspace.coordinates.location().clone())
            .or_insert_with(|| Arc::new(current))
            .clone();
        let source = match &scope.conversation {
            ConversationIdentity::Native(id) => {
                let header = self.store.header(id).await.map_err(invalid)?;
                let protection = match (header.protection(), authority) {
                    (None, _) => CancellationToken::new(),
                    (Some(scope), super::HistoryAuthority::Caller(origin)) => self
                        .protection
                        .as_ref()
                        .ok_or(rsi_api_protocol::ApiError::Unauthorized)?
                        .view(scope, origin)
                        .map_err(|_| rsi_api_protocol::ApiError::Unauthorized)?,
                    _ => return Err(rsi_api_protocol::ApiError::Unauthorized),
                };
                Source {
                    identity: ReferenceSource::Native {
                        binding: ReferenceBinding {
                            session_id: id.clone(),
                            header_sha256: header.fingerprint().map_err(invalid)?,
                        },
                    },
                    coordinates: header.coordinates().clone(),
                    _admission: admission,
                    protection,
                    protected: header.protection().is_some(),
                }
            }
            ConversationIdentity::External(id) => {
                let view = self.external.view(id).await.map_err(invalid)?;
                Source {
                    identity: ReferenceSource::Observed {
                        owner: "acp".into(),
                        id: id.as_str().into(),
                        epoch: view.snapshot.epoch,
                    },
                    coordinates: rsi_workspace_protocol::ExecutionCoordinates::new(
                        rsi_workspace_protocol::ExecutionLocation::Local,
                        view.snapshot.cwd,
                    )
                    .map_err(invalid)?,
                    _admission: admission,
                    protection: CancellationToken::new(),
                    protected: false,
                }
            }
        };
        check(stop)?;
        if workspace.coordinates != source.coordinates {
            return Err(invalid("history source is outside the requested workspace"));
        }
        Ok(source)
    }
    pub(super) async fn horizon(
        &self,
        source: &Source,
        after: u64,
        stop: &CancellationToken,
    ) -> Result<(u64, bool)> {
        let result = match &source.identity {
            ReferenceSource::Native { binding } => {
                let page = self
                    .store
                    .read_watermarks(&binding.session_id)
                    .await
                    .map_err(invalid)?;
                (page.durable_fact_seq, page.durable_fact_seq > after)
            }
            ReferenceSource::Observed { .. } => {
                let (id, epoch) = observed(&source.identity)?;
                let page = self
                    .external
                    .page(&id, epoch, after)
                    .await
                    .map_err(invalid)?;
                (
                    page.records.last().map_or(after, |r| r.sequence),
                    !page.records.is_empty(),
                )
            }
        };
        check(stop)?;
        Ok(result)
    }
    async fn external_value(
        &self,
        id: &ConversationId,
        epoch: u64,
        record: Record,
        stop: &CancellationToken,
    ) -> Result<Value> {
        if record.bytes == 0 || record.bytes > MAXIMUM_REFERENCE_SCAN_BYTES || record.epoch != epoch
        {
            return Err(invalid("observed original exceeds source limits"));
        }
        if let Some(value) = record.value {
            return Ok(value);
        }
        let mut bytes = Vec::with_capacity(record.bytes);
        while bytes.len() < record.bytes {
            check(stop)?;
            let part = self
                .external
                .window(id, epoch, record.sequence, bytes.len())
                .await
                .map_err(invalid)?;
            check(stop)?;
            if part.is_empty() || part.len() > 65536 || part.len() > record.bytes - bytes.len() {
                return Err(invalid("invalid observed original window"));
            }
            bytes.extend(part);
        }
        serde_json::from_slice(&bytes).map_err(invalid)
    }
    pub(super) async fn batch(
        &self,
        source: &Source,
        after: u64,
        stop: &CancellationToken,
    ) -> Result<Batch> {
        let mut batch = Batch {
            documents: Vec::new(),
            through: after,
            horizon: after,
            omissions: 0,
            has_more: false,
            retained: 0,
        };
        match &source.identity {
            ReferenceSource::Native { binding } => {
                let _validation = self
                    .store
                    .prepare_session(&binding.session_id)
                    .await
                    .map_err(invalid)?;
                check(stop)?;
                let window = self
                    .store
                    .read_fact_window(
                        &binding.session_id,
                        after,
                        256,
                        MAXIMUM_REFERENCE_SCAN_BYTES,
                    )
                    .await
                    .map_err(invalid)?;
                check(stop)?;
                batch = build_native_batch(&source.identity, &window.into())?;
            }
            ReferenceSource::Observed { .. } => {
                let (id, epoch) = observed(&source.identity)?;
                let page = self
                    .external
                    .page(&id, epoch, after)
                    .await
                    .map_err(invalid)?;
                check(stop)?;
                batch.horizon = page.records.last().map_or(after, |r| r.sequence);
                batch.has_more = page.has_more;
                let mut bytes = 256 * 1024;
                for record in page.records {
                    if record.bytes > MAXIMUM_REFERENCE_SCAN_BYTES {
                        batch.omissions += 1;
                        batch.through = record.sequence;
                        continue;
                    }
                    if bytes + record.bytes > MAXIMUM_REFERENCE_SCAN_BYTES {
                        batch.has_more = true;
                        break;
                    }
                    bytes += record.bytes;
                    let sequence = record.sequence;
                    let kind = record.kind;
                    let encoded = record.bytes;
                    let value = self.external_value(&id, epoch, record, stop).await?;
                    let fields =
                        external_texts(kind, &value)
                            .into_iter()
                            .map(|(kind, index, text)| {
                                (
                                    ReferenceRecord {
                                        sequence,
                                        kind,
                                        content_index: index,
                                    },
                                    text,
                                )
                            });
                    if !batch.append_original(&source.identity, fields, encoded)? {
                        batch.has_more = true;
                        break;
                    }
                    batch.through = sequence;
                }
            }
        }
        Ok(batch)
    }
    pub(super) async fn original(
        &self,
        source: &Source,
        hit: &Hit,
        stop: &CancellationToken,
    ) -> Result<Original> {
        hit.validate()?;
        if hit.source != source.identity {
            return Err(invalid("history source Header or observed epoch changed"));
        }
        let selected = &hit.original;
        let (text, encoded) = match &source.identity {
            ReferenceSource::Native { binding } => {
                let window = self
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
                if window.durable_seq < selected.through_seq {
                    return Err(invalid("original cutoff is unavailable"));
                }
                let fact = window
                    .facts
                    .first()
                    .ok_or_else(|| invalid("original was omitted by the scan budget"))?;
                let field = rsi_agent_references::reference_texts(fact)
                    .into_iter()
                    .find(|field| field.record == selected.record)
                    .ok_or_else(|| invalid("original content is not exportable"))?;
                if field.text.len() > MAXIMUM_REFERENCE_TEXT_BYTES {
                    return Err(invalid("original text exceeds limit"));
                }
                (field.text.into_owned(), window.encoded_bytes)
            }
            ReferenceSource::Observed { .. } => {
                let (id, epoch) = observed(&source.identity)?;
                let page = self
                    .external
                    .page(&id, epoch, selected.record.sequence - 1)
                    .await
                    .map_err(invalid)?;
                check(stop)?;
                let record = page
                    .records
                    .into_iter()
                    .next()
                    .filter(|r| r.sequence == selected.record.sequence)
                    .ok_or_else(|| invalid("observed original is unavailable"))?;
                if record.bytes > MAXIMUM_REFERENCE_SCAN_BYTES - 512 * 1024 {
                    return Err(invalid("original exceeds retained read budget"));
                }
                if selected.through_seq != selected.record.sequence {
                    let horizon = self
                        .external
                        .page(&id, epoch, selected.through_seq - 1)
                        .await
                        .map_err(invalid)?;
                    check(stop)?;
                    if horizon
                        .records
                        .first()
                        .is_none_or(|r| r.sequence != selected.through_seq)
                    {
                        return Err(invalid("observed original cutoff is unavailable"));
                    }
                }
                let bytes = record.bytes;
                let kind = record.kind;
                let value = self.external_value(&id, epoch, record, stop).await?;
                let text = external_texts(kind, &value)
                    .into_iter()
                    .find(|(kind, index, _)| {
                        *kind == selected.record.kind && *index == selected.record.content_index
                    })
                    .map(|(_, _, text)| text)
                    .ok_or_else(|| invalid("observed content is not exportable"))?;
                if text.len() > MAXIMUM_REFERENCE_TEXT_BYTES {
                    return Err(invalid("original text exceeds limit"));
                }
                (text.to_owned(), bytes)
            }
        };
        if encoded != selected.scanned_bytes
            || text.len() != selected.end
            || hex::encode(Sha256::digest(text.as_bytes())) != selected.text_sha256
        {
            return Err(invalid("indexed candidate does not match the original"));
        }
        Ok(Original { text })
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
                "a".repeat(64),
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
            .advance(key.clone(), coverage.clone(), changed, CancellationToken::new())
            .await
            .unwrap();
        assert!(matches!(
            query(Some(cursor), coverage).await.unwrap(),
            Reply::Stale { .. }
        ));
        cache.close().await;
    }
    #[test]
    fn external_text_export_excludes_thoughts_permissions_and_raw_tool_json() {
        let visible = json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"可见🦀"}});
        assert_eq!(
            external_texts(RecordKind::Update, &visible),
            vec![(ReferenceContentKind::Assistant, 0, "可见🦀")]
        );
        let thought = json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"hidden"}});
        assert!(external_texts(RecordKind::Update, &thought).is_empty());
        assert!(external_texts(RecordKind::Permission, &visible).is_empty());
        let tool = json!({"sessionUpdate":"tool_call_update","rawInput":{"private":"secret"},"rawOutput":{"private":"secret"},"content":[{"type":"content","content":{"type":"text","text":"explicit evidence"}},{"type":"diff","path":"secret","newText":"excluded"}]});
        assert_eq!(
            external_texts(RecordKind::Update, &tool),
            vec![(ReferenceContentKind::ToolEvidence, 0, "explicit evidence")]
        );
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
            serde_json::from_str::<Hit>(&next.documents[0].metadata_json)
                .unwrap()
                .original
                .record
                .sequence,
            9
        );
    }
}
