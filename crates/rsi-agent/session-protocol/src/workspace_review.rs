use crate::{
    DomainIdentity, DomainSnapshot, DomainStateValue, ReferenceCollector, Result, SessionError,
};
use serde::{Deserialize, Serialize};

/// Canonical workspace review domain. Each revision describes one changed Turn.
pub const WORKSPACE_REVIEW_DOMAIN: &str = "rsi.workspace-review";
/// Maximum encoded bundle, including paths and line statistics.
pub const MAXIMUM_REVIEW_BYTES: usize = 2 * 1024 * 1024;

/// Small head with a product summary and a single canonical CAS edge.
/// The kernel admits opaque state and the product codec reads its typed summary.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceReviewRef<T = DomainStateValue> {
    /// Product-owned summary, excluding file paths and patches.
    pub summary: T,
    /// Store object identity.
    pub sha256: String,
    /// Exact encoded size.
    pub byte_len: u64,
}

impl<T> WorkspaceReviewRef<T> {
    /// Validate the domain envelope and collect its edge when requested.
    pub fn check_references(
        &self,
        output: Option<&mut ReferenceCollector>,
    ) -> std::result::Result<(), String> {
        if !(1..=MAXIMUM_REVIEW_BYTES as u64).contains(&self.byte_len) {
            return Err("workspace review bundle size outside domain limits".into());
        }
        ReferenceCollector::check_cas(&self.sha256, self.byte_len, output)
    }
}

impl WorkspaceReviewRef {
    /// Build the complete replacement without copying any earlier patch.
    pub fn snapshot(&self) -> Result<DomainSnapshot> {
        let mut refs = ReferenceCollector::default();
        self.check_references(Some(&mut refs))
            .map_err(SessionError::Invalid)?;
        let state = serde_json::to_value(self)
            .map_err(|error| SessionError::Encoding(error.to_string()))?;
        Ok(DomainSnapshot::new(
            DomainIdentity::WORKSPACE_REVIEW,
            DomainStateValue::new(state)?,
        )
        .with_references(refs))
    }
}

#[test]
fn review_validation_checks_the_edge_without_collecting_it() {
    let mut review = WorkspaceReviewRef {
        summary: (),
        sha256: "a".repeat(64),
        byte_len: 1,
    };
    review.check_references(None).unwrap();
    review.sha256.pop();
    assert!(review.check_references(None).is_err());
    review.sha256.push('a');
    review.byte_len = MAXIMUM_REVIEW_BYTES as u64 + 1;
    assert!(review.check_references(None).is_err());
}

#[test]
fn settlement_only_replaces_the_registered_review_codec() {
    use crate::{
        DomainMutationSource, DomainRequestId, DomainRevision, DomainStateCommit,
        DomainStateUpdate, TurnId,
    };

    let publish = |id: DomainIdentity| {
        let snapshot =
            DomainSnapshot::new(id, DomainStateValue::new(serde_json::Value::Null).unwrap());
        DomainStateCommit::new(
            Some(DomainRequestId::new("review").unwrap()),
            DomainMutationSource::WorkspaceChangesRecorded {
                turn_id: TurnId::new("write").unwrap(),
            },
            vec![DomainStateUpdate::new(DomainRevision::new(1), snapshot).unwrap()],
        )
    };
    publish(DomainIdentity::new(WORKSPACE_REVIEW_DOMAIN, 1).unwrap()).unwrap();
    assert!(publish(DomainIdentity::new(WORKSPACE_REVIEW_DOMAIN, 2).unwrap()).is_err());
    assert!(publish(DomainIdentity::new("other", 1).unwrap()).is_err());
}
