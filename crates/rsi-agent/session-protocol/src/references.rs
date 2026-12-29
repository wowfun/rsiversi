//! Bounded canonical references, independent of plugin execution.

use crate::SessionId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Maximum distinct durable references in one canonical record.
pub const MAXIMUM_RECORD_REFERENCES: usize = 1024;
const TOO_MANY_REFERENCES: &str = "canonical record exceeds its durable reference limit";

/// A typed durable edge; arbitrary strings and Media addresses are not Agent-CAS roots.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(
    tag = "kind",
    content = "reference",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum DurableReference {
    /// Another Session retained by this record.
    Session(SessionId),
    /// An exact immutable Agent-CAS object.
    Cas {
        /// Lowercase SHA-256 of the complete object.
        sha256: String,
        /// Exact nonzero encoded byte length.
        byte_len: u64,
    },
}

/// Bounded deduplicating output owned by the canonical record reader.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct ReferenceCollector(BTreeSet<DurableReference>);
impl ReferenceCollector {
    /// Adds one typed Session edge, rejecting overflow before allocation.
    pub fn session(&mut self, session: &SessionId) -> Result<(), String> {
        self.insert(DurableReference::Session(session.clone()))
    }
    pub(crate) fn check_sessions(
        sessions: &[SessionId],
        mut output: Option<&mut Self>,
        duplicate: &'static str,
    ) -> Result<(), String> {
        // Session edges are unique per producer, even when the output spans producers.
        let mut seen = BTreeSet::new();
        for session in sessions {
            if sessions.len() > 1 && !seen.insert(session) {
                return Err(duplicate.into());
            }
            if let Some(output) = output.as_deref_mut() {
                output.session(session)?;
            }
        }
        Ok(())
    }
    /// Adds one typed CAS edge after validating its durable scalar bounds.
    pub fn cas(&mut self, sha256: &str, byte_len: u64) -> Result<(), String> {
        Self::check_cas(sha256, byte_len, Some(self))
    }
    pub(crate) fn check_cas(
        sha256: &str,
        byte_len: u64,
        output: Option<&mut Self>,
    ) -> Result<(), String> {
        crate::validate_sha256("durable CAS reference", sha256).map_err(|e| e.to_string())?;
        if byte_len == 0 || byte_len > 64 * 1024 * 1024 {
            return Err("durable CAS reference length exceeds its bound".into());
        }
        if let Some(output) = output {
            output.insert(DurableReference::Cas {
                sha256: sha256.into(),
                byte_len,
            })?;
        }
        Ok(())
    }
    fn insert(&mut self, reference: DurableReference) -> Result<(), String> {
        if self.0.len() == MAXIMUM_RECORD_REFERENCES && !self.0.contains(&reference) {
            return Err(TOO_MANY_REFERENCES.into());
        }
        self.0.insert(reference);
        Ok(())
    }
    /// Iterates exact sorted edges without materializing a second collection.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &DurableReference> {
        self.0.iter()
    }

    fn encoded_len(&self) -> usize {
        // Both identity grammars exclude JSON escapes. CAS byte lengths are positive.
        let mut bytes = b"[]".len() + self.0.len().saturating_sub(1);
        for edge in &self.0 {
            bytes += match edge {
                DurableReference::Session(id) => {
                    br#"{"kind":"session","reference":""}"#.len() + id.as_str().len()
                }
                DurableReference::Cas { sha256, byte_len } => {
                    br#"{"kind":"cas","reference":{"sha256":"","byte_len":}}"#.len()
                        + sha256.len()
                        + byte_len.ilog10() as usize
                        + 1
                }
            };
        }
        bytes
    }
    pub(crate) fn check_union<'a>(sets: impl Iterator<Item = &'a Self>) -> Result<(), String> {
        let mut unique = BTreeSet::new();
        for edge in sets.flat_map(Self::iter) {
            unique.insert(edge);
            if unique.len() > MAXIMUM_RECORD_REFERENCES {
                return Err(TOO_MANY_REFERENCES.into());
            }
        }
        Ok(())
    }

    /// Combines already validated canonical references, preserving the record bound.
    pub fn extend(&mut self, other: &Self) -> Result<(), String> {
        for reference in other.iter() {
            self.insert(reference.clone())?;
        }
        Ok(())
    }
}

// Only complete snapshots share their edges. Transient collectors stay mutable.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(from = "ReferenceCollector")]
pub(crate) struct SnapshotReferences {
    edges: Option<std::sync::Arc<ReferenceCollector>>,
    pub(crate) encoded_len: usize,
}

impl From<ReferenceCollector> for SnapshotReferences {
    fn from(edges: ReferenceCollector) -> Self {
        Self {
            encoded_len: edges.encoded_len(),
            edges: (!edges.0.is_empty()).then(|| std::sync::Arc::new(edges)),
        }
    }
}

impl SnapshotReferences {
    pub(crate) fn edges(&self) -> &ReferenceCollector {
        static EMPTY: ReferenceCollector = ReferenceCollector(BTreeSet::new());
        self.edges.as_deref().unwrap_or(&EMPTY)
    }
}

impl Serialize for SnapshotReferences {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.edges().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ReferenceCollector {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct CanonicalReferences;
        impl<'de> serde::de::Visitor<'de> for CanonicalReferences {
            type Value = ReferenceCollector;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a bounded sorted unique set of durable references")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut sequence: A,
            ) -> Result<Self::Value, A::Error> {
                let mut output = ReferenceCollector::default();
                while let Some(value) = sequence.next_element::<DurableReference>()? {
                    if output.0.len() == MAXIMUM_RECORD_REFERENCES
                        || output.0.last().is_some_and(|previous| previous >= &value)
                    {
                        return Err(serde::de::Error::custom(
                            "canonical references require a bounded sorted unique set",
                        ));
                    }
                    if let DurableReference::Cas { sha256, byte_len } = &value {
                        ReferenceCollector::check_cas(sha256, *byte_len, None)
                            .map_err(serde::de::Error::custom)?;
                    }
                    output.0.insert(value);
                }
                Ok(output)
            }
        }
        deserializer.deserialize_seq(CanonicalReferences)
    }
}
