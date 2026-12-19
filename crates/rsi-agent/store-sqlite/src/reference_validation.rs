//! Store-generation coverage proof maintained on demand for reference maintenance.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    changes: u64,
    external: i64,
}

pub(super) struct ReferenceAudit {
    commits: Arc<AtomicU64>,
    pub(super) cached: Mutex<Option<Stamp>>,
}

impl ReferenceAudit {
    fn install(connection: &mut Connection) -> Result<Self> {
        let commits = Arc::new(AtomicU64::new(0));
        let observed = Arc::clone(&commits);
        connection
            .commit_hook(Some(move || {
                observed.fetch_add(1, Ordering::Relaxed);
                false
            }))
            .map_err(sql_error)?;
        Ok(Self {
            commits,
            cached: Mutex::new(None),
        })
    }

    pub(super) fn stamp(&self, connection: &Connection) -> Result<Stamp> {
        rsi_counters::observe!(Fingerprinting);
        Ok(Stamp {
            changes: self.commits.load(Ordering::Relaxed),
            external: connection
                .query_row("PRAGMA data_version", [], |row| row.get(0))
                .map_err(sql_error)?,
        })
    }

    pub(super) fn check_cached(&self, connection: &Connection) -> Result<bool> {
        rsi_counters::observe!(Verification);
        rsi_counters::observe!(Locking);
        let mut proof = self.cached.lock().expect("reference proof");
        if let Some(current) = *proof {
            rsi_counters::observe!(Verification);
            if current == self.stamp(connection)? {
                return Ok(true);
            }
            *proof = None;
        }
        Ok(false)
    }

    pub(super) fn after_write(&self, connection: &Connection, success: bool) -> Result<()> {
        rsi_counters::observe!(Locking);
        let mut proof = self.cached.lock().expect("reference proof");
        if let Some(current) = *proof {
            let after = self.stamp(connection)?;
            *proof = (current.external == after.external
                && (current.changes == after.changes || success))
                .then_some(after);
        }
        Ok(())
    }

    /// The immediate writer transaction excludes foreign commits between proof and admission.
    pub(super) fn ensure(&self, owner: &StoreInner, transaction: &Transaction<'_>) -> Result<()> {
        rsi_counters::observe!(Verification);
        if self.check_cached(transaction)? {
            return Ok(());
        }
        #[cfg(test)]
        owner.reference_audits.fetch_add(1, Ordering::Relaxed);
        reference_index::validate_all(&owner.root, transaction)?;
        *rsi_counters::observe!(Locking, self.cached.lock()).expect("reference proof") =
            Some(self.stamp(transaction)?);
        Ok(())
    }
}

impl StoreInner {
    pub(super) fn track_references(&self, writer: &mut Connection) -> Result<&ReferenceAudit> {
        if let Some(audit) = self.reference_audit.get() {
            return Ok(audit);
        }
        let audit = ReferenceAudit::install(writer)?;
        Ok(self.reference_audit.get_or_init(|| audit))
    }
}

impl SqliteStore {
    pub(super) async fn validate_references(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        let owner = self.inner.clone();
        self.with_writer(move |connection| {
            let audit = owner.track_references(connection)?;
            rsi_counters::observe!(Locking);
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sql_error)?;
            audit.ensure(&owner, &transaction)?;
            drop(transaction);
            Ok(())
        })
        .await
    }
}
