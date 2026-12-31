use super::{
    ApiError, Counts, Document, Domain, DomainSpec, NAVIGATION_STORAGE_VERSION, Result, Schema,
    SessionId, StoredMetadata, WorkspaceAccount, WorkspaceId, storage_error,
};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, sync::Arc};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(super) struct Revision {
    pub revision: u64,
}

pub(super) fn domain_spec(backend: String) -> DomainSpec {
    DomainSpec {
        id: "rsi.navigation".into(),
        backend,
        version: NAVIGATION_STORAGE_VERSION,
        maximum_records: 8192 * 2 + 1,
        maximum_bytes: 8_519_808,
        ..DomainSpec::default()
    }
}

pub(super) fn domain_schema() -> std::result::Result<Schema, rsi_storage::StorageError> {
    Schema::default()
        .global::<Revision>()?
        .table::<StoredMetadata>("metadata")?
        .table::<WorkspaceAccount>("orders")
}

pub(super) fn load_document(domain: &Domain) -> Result<Document> {
    if !domain.capabilities().atomic_batch {
        return Err(ApiError::Invalid(
            "navigation requires atomic storage batches".into(),
        ));
    }
    let revision = domain
        .global::<Revision>()
        .and_then(|value| value.get())
        .map_err(storage_error)?;
    let records = domain
        .table::<StoredMetadata>("metadata")
        .and_then(|table| table.snapshot())
        .map_err(storage_error)?;
    let orders = domain
        .table::<WorkspaceAccount>("orders")
        .and_then(|table| table.snapshot())
        .map_err(storage_error)?;
    if revision.is_none() && (!records.is_empty() || !orders.is_empty()) {
        return Err(ApiError::Invalid("navigation revision is missing".into()));
    }
    let mut document = Document {
        revision: revision.map_or(0, |value| value.revision),
        ..Document::default()
    };
    for (key, value) in records.shared_entries() {
        let key = SessionId::new(key)
            .map_err(|_| ApiError::Invalid("invalid metadata identity".into()))?;
        document.records.insert(key, value);
    }
    for (key, value) in orders.shared_entries() {
        let key = WorkspaceId::parse(key)
            .map_err(|_| ApiError::Invalid("invalid account identity".into()))?;
        document.workspace_orders.insert(key, value);
    }
    document.validate()?;
    Ok(document)
}

/// A bounded projection under the Navigation writer, published only after one
/// atomic durable batch. Unrelated records are neither copied nor encoded here.
#[derive(Default)]
pub(super) struct DocumentChange {
    pub prepends_only: bool,
    pub revision: u64,
    pub counts: Counts,
    pub records: Vec<(SessionId, Option<Arc<StoredMetadata>>)>,
    pub orders: Vec<(WorkspaceId, Option<Arc<WorkspaceAccount>>)>,
}

impl DocumentChange {
    pub fn apply(self, document: &mut Document) {
        for (id, value) in self.records {
            if let Some(value) = value {
                document.records.insert(id, value);
            } else {
                document.records.remove(&id);
            }
        }
        if !self.orders.is_empty() {
            let mut extend = document
                .members
                .get_mut()
                .filter(|_| self.prepends_only)
                .and_then(Arc::get_mut);
            for (id, account) in self.orders {
                if let Some(account) = account {
                    if let Some(index) = &mut extend {
                        let (key, existing) = document
                            .workspace_orders
                            .get_key_value(&id)
                            .map_or((&id, 0), |(key, old)| (key, old.members.len()));
                        account.index_from(key, existing, index);
                    }
                    document.workspace_orders.insert(id, account);
                } else {
                    document.workspace_orders.remove(&id);
                }
            }
            if extend.is_none() {
                document.members.take();
            }
        }
        document.revision = self.revision;
        document.counts = self.counts;
    }

    pub fn purge(
        document: &Document,
        targets: &[rsi_agent_store_protocol::PurgeTarget],
    ) -> Result<Option<Self>> {
        let removed: HashSet<_> = targets.iter().map(|target| &target.session_id).collect();
        let mut change = Self {
            revision: document.revision,
            counts: document.counts,
            ..Self::default()
        };
        for (id, previous) in &document.workspace_orders {
            if !previous.members.iter().any(|id| removed.contains(id)) {
                continue;
            }
            let members: Vec<_> = previous
                .members
                .iter()
                .filter(|id| !removed.contains(id))
                .cloned()
                .collect();
            let account = WorkspaceAccount {
                updated_at_ms: super::workspace_account::account_time()?,
                members,
            };
            change.set_account(document, id.clone(), Some(account));
        }
        for id in removed {
            if let Some(previous) = document.records.get(id) {
                change.counts.pins -= usize::from(previous.pinned);
                change.records.push((id.clone(), None));
            }
        }
        if change.records.is_empty() && change.orders.is_empty() {
            return Ok(None);
        }
        // Preserve the existing revision advance for each affected metadata/order
        // entry while publishing all of them in one transaction.
        change.revision = change
            .revision
            .checked_add((change.records.len() + change.orders.len()) as u64)
            .ok_or_else(|| ApiError::Invalid("navigation revision exhausted".into()))?;
        Ok(Some(change))
    }
}

#[cfg(test)]
impl Document {
    pub(super) fn edit(
        &mut self,
        id: &SessionId,
        metadata: &rsi_navigation_api::SessionMetadata,
    ) -> Result<()> {
        self.project_metadata(id, metadata)?.apply(self);
        Ok(())
    }
    pub(super) fn edit_order(&mut self, id: &WorkspaceId, members: Vec<SessionId>) -> Result<()> {
        self.project_orders(vec![(id.clone(), Some(members))])?
            .apply(self);
        Ok(())
    }
}
