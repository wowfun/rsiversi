use crate::{
    DomainIdentity, DomainSnapshot, DomainStateValue, ReferenceCollector, Result, SessionError,
};
use serde::{Deserialize, Serialize};

/// Canonical workspace review domain. Each revision describes one changed Turn.
pub const WORKSPACE_REVIEW_DOMAIN: &str = "rsi.workspace-review";
/// Maximum encoded bundle, including paths and line statistics.
pub const MAXIMUM_REVIEW_BYTES: usize = 2 * 1024 * 1024;

/// Small head with an opaque product summary and a single canonical CAS edge.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceReviewRef {
    /// Product-owned summary, excluding file paths and patches.
    pub summary: DomainStateValue,
    /// Store object identity.
    pub sha256: String,
    /// Exact encoded size.
    pub byte_len: u64,
}

impl WorkspaceReviewRef {
    /// Codec identity shared by composition and the settlement lane.
    #[must_use]
    pub fn identity() -> DomainIdentity {
        DomainIdentity::new(WORKSPACE_REVIEW_DOMAIN, 1).expect("static workspace review identity")
    }

    /// Validate the domain envelope and collect its edge during admission.
    pub fn references(&self, output: &mut ReferenceCollector) -> std::result::Result<(), String> {
        if !(1..=MAXIMUM_REVIEW_BYTES as u64).contains(&self.byte_len) {
            return Err("workspace review bundle size outside domain limits".into());
        }
        output.cas(&self.sha256, self.byte_len)
    }

    /// Build the complete replacement without copying any earlier patch.
    pub fn snapshot(&self) -> Result<DomainSnapshot> {
        let mut refs = ReferenceCollector::default();
        self.references(&mut refs).map_err(SessionError::Invalid)?;
        let state = serde_json::to_value(self)
            .map_err(|error| SessionError::Encoding(error.to_string()))?;
        Ok(
            DomainSnapshot::new(Self::identity(), DomainStateValue::new(state)?)
                .with_references(refs),
        )
    }
}
