use super::{
    ForkTurnSelection, SessionHeader, SessionId, SessionStore, SessionValidationLease, StoreError,
};

/// One validated parent interval. The source Header owns the exact selected cut.
#[derive(Debug)]
pub struct InheritedInterval {
    /// Session whose immutable origin specifies this interval.
    pub source: SessionHeader,
    /// Parent Header authenticated against the source's immutable origin.
    pub parent: SessionHeader,
    /// Retains the parent's validation proof throughout the consumer's operation.
    /// Does not prevent retirement; readers still check current availability.
    pub lease: Option<SessionValidationLease>,
    /// Sealed authority for pages within this one interval.
    pub access: InheritedAccess,
}

/// Failure to bind an inherited history read to its original selection.
#[derive(Debug, thiserror::Error)]
pub enum InheritedReadError {
    /// The immutable lineage exceeds the Session depth bound.
    #[error("inherited chain exceeds lineage depth")]
    Depth,
    /// The Header or Fact/control prefix no longer matches the origin.
    #[error("inherited history binding changed")]
    Binding,
    /// Store validation or lookup failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// Captures only the immutable inherited intervals of the caller's authorized Header.
pub async fn capture_inherited_intervals(
    store: &dyn SessionStore,
    header: &SessionHeader,
) -> Result<Vec<InheritedInterval>, InheritedReadError> {
    let mut intervals = Vec::new();
    if header.history_origin().is_none() {
        return Ok(intervals);
    }
    let mut source = header.clone();
    while let Some(origin) = source.history_origin() {
        if intervals.len() >= rsi_agent_session_protocol::MAXIMUM_FORK_HISTORY_DEPTH {
            return Err(InheritedReadError::Depth);
        }
        let access = InheritedAccess {
            descendant: header.session_id().clone(),
            source: source.clone(),
        };
        let (parent, lease) = store.read_inherited_header(&access).await?;
        if parent.fingerprint() != origin.parent_header_fingerprint {
            return Err(InheritedReadError::Binding);
        }
        let next = (matches!(origin.requested_turns, ForkTurnSelection::All)
            && parent.history_origin().is_some())
        .then(|| parent.clone());
        intervals.push(InheritedInterval {
            source,
            parent,
            lease,
            access,
        });
        let Some(next) = next else { break };
        source = next;
    }
    intervals.reverse();
    Ok(intervals)
}

/// Constructed only while walking an authenticated descendant's All chain.
#[derive(Debug, Clone)]
pub struct InheritedAccess {
    descendant: SessionId,
    source: SessionHeader,
}

/// Exclusive coordinate of an inherited page.
#[derive(Clone, Copy, Debug)]
pub enum InheritedCursor {
    /// Forward in Fact order.
    After(u64),
    /// Backward, with results still in ascending order.
    Before(u64),
}
impl InheritedAccess {
    /// Live owner authorizing the read.
    pub fn descendant(&self) -> &SessionId {
        &self.descendant
    }
    /// Immediate child with the recorded cut.
    pub fn source(&self) -> &SessionHeader {
        &self.source
    }
    /// Contiguous parent Fact interval.
    pub fn origin(&self) -> &rsi_agent_session_protocol::HistoryOrigin {
        self.source
            .history_origin()
            .expect("constructed for a history origin")
    }
    /// Validate the caller's cursor before reading and clamp the page to the selected cut.
    pub fn limit(
        &self,
        cursor: InheritedCursor,
        limit: usize,
        maximum_bytes: usize,
    ) -> super::Result<usize> {
        super::validate_page_limits(limit, maximum_bytes)?;
        let origin = self.origin();
        let available = match cursor {
            InheritedCursor::After(seq) if seq >= origin.resolved_after_seq => {
                origin.resolved_fact_seq.checked_sub(seq)
            }
            InheritedCursor::Before(seq) if seq <= origin.resolved_fact_seq + 1 => {
                seq.checked_sub(origin.resolved_after_seq + 1)
            }
            _ => None,
        }
        .ok_or_else(|| StoreError::Invalid("outside inherited interval".into()))?;
        Ok(available.min(limit as u64) as usize)
    }
    /// Stores without retained ancestors authenticate the live boundary directly.
    pub async fn live<S: SessionStore + ?Sized>(
        &self,
        store: &S,
    ) -> Result<(SessionHeader, Option<SessionValidationLease>), InheritedReadError> {
        let origin = self.origin();
        let id = &origin.parent_session_id;
        let lease = store.prepare_session(id).await?;
        let parent = store.header(id).await?;
        let cut = store
            .resolve_fork_boundary(id, &origin.point, origin.requested_turns)
            .await?;
        if cut.resolved_after_seq != origin.resolved_after_seq
            || cut.resolved_fact_seq != origin.resolved_fact_seq
            || cut.resolved_control_seq != origin.resolved_control_seq
            || cut.effective_turns != origin.effective_turns
        {
            return Err(InheritedReadError::Binding);
        }
        Ok((parent, Some(lease)))
    }
}
