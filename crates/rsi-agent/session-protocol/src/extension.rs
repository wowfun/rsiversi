//! Built-in mechanical envelope; extension-specific event meaning stays with its adapter.
use crate::{DomainStateValue, ReferenceCollector, SessionId};
use serde::{Deserialize, Serialize};

/// Built-in domain identity. Its reference meaning survives plugin removal.
pub const EXTENSION_JOURNAL_DOMAIN: &str = "rsi.extension-journal";
/// Current mechanical envelope, independent of executable code selection.
pub const EXTENSION_JOURNAL_VERSION: u32 = 2;
/// Maximum encoded bytes across the journal's immutable CAS segments.
pub const MAXIMUM_EXTENSION_JOURNAL_BYTES: usize = 64 * 1024 * 1024;
/// Packing target for ordinary events; a larger event occupies one segment.
pub const EXTENSION_SEGMENT_TARGET_BYTES: usize = 256 * 1024;

/// One immutable contiguous event segment in Agent CAS.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ExtensionSegment {
    /// First zero-based event position.
    pub first: u64,
    /// Nonzero event count.
    pub count: u64,
    /// Lowercase content hash of the complete encoded segment.
    pub sha256: String,
    /// Exact encoded byte length.
    pub byte_len: u64,
}

/// Typed bounded journal roots and recovery metadata; publication uses ordinary domains.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ExtensionJournal {
    /// Immutable contiguous CAS roots, in event order.
    pub segments: Vec<ExtensionSegment>,
    /// Explicit Session edges used by the extension data.
    pub sessions: Vec<SessionId>,
    /// Recovery metadata without implicit Agent references.
    pub checkpoint: DomainStateValue,
}

impl ExtensionJournal {
    /// Checks mechanical bounds before canonical admission or reference maintenance.
    pub fn validate(&self) -> Result<(), String> {
        rsi_counters::observe!(Verification);
        self.check_references(None)
    }

    /// Validates the envelope and optionally emits its complete durable roots.
    pub fn check_references(
        &self,
        mut output: Option<&mut ReferenceCollector>,
    ) -> Result<(), String> {
        rsi_counters::observe!(Verification);
        if rsi_counters::observe!(Budgets, self.segments.len() > 256)
            || rsi_counters::observe!(Budgets, self.sessions.len() > 64)
            || self.checkpoint.encoded_len() > 64 * 1024
        {
            return Err("extension journal capacity exceeded".into());
        }
        let mut cursor = 0_u64;
        let mut bytes = 0_u64;
        for segment in &self.segments {
            if segment.first != cursor
                || segment.count == 0
                || segment.count > 4096
                || (segment.byte_len > EXTENSION_SEGMENT_TARGET_BYTES as u64 && segment.count != 1)
            {
                return Err("extension journal segment gap, overlap or empty range".into());
            }
            // At most 256 segments, each with <= 4,096 events and a checked CAS length.
            cursor += segment.count;
            if cursor > 100_000 {
                return Err("extension event capacity exceeded".into());
            }
            ReferenceCollector::check_cas(
                &segment.sha256,
                segment.byte_len,
                output.as_deref_mut(),
            )?;
            bytes += segment.byte_len;
            rsi_counters::observe!(Budgets);
            if bytes > MAXIMUM_EXTENSION_JOURNAL_BYTES as u64 {
                return Err("extension journal byte capacity exceeded".into());
            }
        }
        ReferenceCollector::check_sessions(
            &self.sessions,
            output,
            "duplicate extension Session reference",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn journal() -> ExtensionJournal {
        ExtensionJournal {
            segments: vec![ExtensionSegment {
                first: 0,
                count: 2,
                sha256: "b".repeat(64),
                byte_len: 20,
            }],
            sessions: vec![SessionId::new("source").unwrap()],
            checkpoint: DomainStateValue::new(serde_json::json!({"intent":null})).unwrap(),
        }
    }
    #[test]
    fn references_are_explicit_and_ranges_are_contiguous() {
        let mut value = journal();
        let mut references = ReferenceCollector::default();
        value.check_references(Some(&mut references)).unwrap();
        assert_eq!(references.iter().count(), 2);
        value.segments.push(ExtensionSegment {
            first: 3,
            ..value.segments[0].clone()
        });
        assert!(value.validate().is_err());
        value.segments[1].first = 2;
        value.validate().unwrap();
        value.segments[1].count = u64::MAX;
        assert!(value.validate().is_err());
    }
    #[test]
    fn scalar_and_session_errors_do_not_depend_on_reference_collection() {
        let mut bad_hash = journal();
        bad_hash.segments[0].sha256 = "A".repeat(64);
        let mut no_bytes = journal();
        no_bytes.segments[0].byte_len = 0;
        let mut huge = journal();
        huge.segments[0].count = 1;
        huge.segments[0].byte_len = u64::MAX;
        let mut duplicate = journal();
        duplicate.sessions.push(duplicate.sessions[0].clone());
        for invalid in [bad_hash, no_bytes, huge, duplicate] {
            let error = invalid.validate().unwrap_err();
            assert_eq!(
                invalid
                    .check_references(Some(&mut ReferenceCollector::default()))
                    .unwrap_err(),
                error
            );
        }
    }

    #[test]
    fn recovery_metadata_cannot_exhaust_the_domain_budget() {
        let mut value = journal();
        value.checkpoint = DomainStateValue::new(serde_json::json!("x".repeat(64 * 1024))).unwrap();
        assert!(value.validate().is_err());
    }

    #[test]
    fn large_events_are_standalone_within_the_aggregate_byte_bound() {
        let mut value = journal();
        value.segments[0].count = 1;
        value.segments[0].byte_len = MAXIMUM_EXTENSION_JOURNAL_BYTES as u64;
        value.validate().unwrap();
        value.segments[0].count = 2;
        assert!(value.validate().is_err());
        value.segments[0].count = 1;
        value.segments[0].byte_len += 1;
        assert!(value.validate().is_err());
    }
}
