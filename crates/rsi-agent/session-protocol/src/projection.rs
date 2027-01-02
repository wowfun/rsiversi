//! Bounded disposable extension views at one exact Session cut.

use crate::{ContributionId, DomainStateValue, Result, SessionError, SessionId};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::Arc};

/// Maximum distinct producer outcomes in one projection snapshot.
pub const MAXIMUM_SESSION_PROJECTIONS: usize = 64;
/// Maximum canonical JSON bytes in one producer's complete value.
pub const MAXIMUM_PROJECTION_VALUE_BYTES: usize = 64 * 1024;
/// Maximum complete encoded snapshot, including identities and failure entries.
pub const MAXIMUM_SESSION_PROJECTION_BYTES: usize = 5 * 1024 * 1024;

/// Exact captured draft revision or simultaneous durable watermarks.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProjectionCursor {
    /// An unpublished draft's actual initial values.
    Draft {
        /// Lease-local mutation revision.
        revision: u64,
    },
    /// A consistent durable Store read cut.
    Durable {
        /// Inclusive committed Fact watermark.
        fact_seq: u64,
        /// Inclusive committed control watermark.
        control_seq: u64,
    },
}
impl ProjectionCursor {
    /// Tests monotonic advancement, including the one-way publication boundary.
    pub const fn can_follow(self, previous: Self) -> bool {
        match (self, previous) {
            (Self::Draft { revision }, Self::Draft { revision: prior }) => revision >= prior,
            (Self::Durable { .. }, Self::Draft { .. }) => true,
            (Self::Draft { .. }, Self::Durable { .. }) => false,
            (
                Self::Durable {
                    fact_seq,
                    control_seq,
                },
                Self::Durable {
                    fact_seq: prior_fact,
                    control_seq: prior_control,
                },
            ) => fact_seq >= prior_fact && control_seq >= prior_control,
        }
    }
}

/// Validated opaque complete JSON view; shared values are immutable.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct ProjectionValue(DomainStateValue);
impl ProjectionValue {
    /// Validates JSON structure and canonical size at the producer boundary.
    pub fn new(value: serde_json::Value) -> Result<Self> {
        Self::try_from(DomainStateValue::new(value)?)
    }
    /// Converts a typed view whose producer already bounds all fields and collections.
    /// This allocates JSON directly and checks structure and canonical byte limits.
    /// Use [`Self::encode`] if output size is unknown before serialization.
    pub fn from_bounded<T: Serialize + ?Sized>(view: &T) -> Result<Self> {
        Self::try_from(DomainStateValue::from_bounded(view)?)
    }

    /// Encodes linked typed output through a bounded writer before JSON allocation.
    pub fn encode<T: Serialize + ?Sized>(value: &T) -> Result<Self> {
        Self::try_from(DomainStateValue::encode(value)?)
    }
    /// Borrows the complete value, without granting mutation authority.
    pub fn value(&self) -> &serde_json::Value {
        self.0.value()
    }
}

impl TryFrom<DomainStateValue> for ProjectionValue {
    type Error = SessionError;

    fn try_from(value: DomainStateValue) -> Result<Self> {
        if rsi_counters::observe!(
            Budgets,
            value.encoded_len() > MAXIMUM_PROJECTION_VALUE_BYTES
        ) {
            return Err(SessionError::TooLarge {
                kind: "projection value",
                maximum: MAXIMUM_PROJECTION_VALUE_BYTES,
                actual: value.encoded_len(),
            });
        }
        Ok(Self(value))
    }
}
impl<'de> Deserialize<'de> for ProjectionValue {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        Self::try_from(DomainStateValue::deserialize(deserializer)?)
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Content {
    Value { value: ProjectionValue },
    Failed { message: String },
}

/// A single producer's complete value or isolated failure.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ProjectionEntry {
    producer: ContributionId,
    content: Content,
}
impl ProjectionEntry {
    /// Attributes a validated view to the exact registered producer.
    pub const fn value(producer: ContributionId, value: ProjectionValue) -> Self {
        Self {
            producer,
            content: Content::Value { value },
        }
    }
    /// Validates one bounded diagnostic without discarding other producers' views.
    pub fn failed(producer: ContributionId, message: impl Into<String>) -> Result<Self> {
        let message = message.into();
        crate::validate_safe_diagnostic("projection failure", &message)?;
        Ok(Self {
            producer,
            content: Content::Failed { message },
        })
    }
    /// Returns stable registered identity.
    pub const fn producer(&self) -> &ContributionId {
        &self.producer
    }
    /// Borrows successful output; failure is available independently.
    pub const fn view(&self) -> Option<&ProjectionValue> {
        match &self.content {
            Content::Value { value } => Some(value),
            Content::Failed { .. } => None,
        }
    }
    fn encoded_len(&self) -> Result<usize> {
        match &self.content {
            // Producer identifiers are unescaped ASCII. The validated value already
            // owns its exact JSON size, even when it contains arbitrary strings.
            Content::Value { value } => Ok(
                br#"{"producer":"","content":{"kind":"value","value":}}"#.len()
                    + self.producer.as_str().len()
                    + value.0.encoded_len(),
            ),
            Content::Failed { .. } => crate::compact_json_len(self),
        }
    }
    /// Borrows a failed producer's bounded diagnostic.
    pub fn failure(&self) -> Option<&str> {
        match &self.content {
            Content::Failed { message } => Some(message),
            Content::Value { .. } => None,
        }
    }
}
impl<'de> Deserialize<'de> for ProjectionEntry {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            producer: ContributionId,
            content: Content,
        }
        let wire = Wire::deserialize(deserializer)?;
        match wire.content {
            Content::Value { value } => Ok(Self::value(wire.producer, value)),
            Content::Failed { message } => {
                Self::failed(wire.producer, message).map_err(serde::de::Error::custom)
            }
        }
    }
}

/// Complete disposable extension state bound to one Header and generation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SessionProjectionSnapshot {
    session_id: SessionId,
    header_sha256: String,
    generation_sha256: String,
    has_imported_exchange: bool,
    selected_preset: Option<crate::AgentPresetId>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    preset_selectable: bool,
    cursor: ProjectionCursor,
    generation_rejection: Option<String>,
    generation_rebuilding: bool,
    #[cfg_attr(any(test, feature = "schema"), schemars(with = "Vec<ProjectionEntry>"))]
    entries: Arc<[ProjectionEntry]>,
    #[serde(skip)]
    initial_bytes: usize,
}
impl SessionProjectionSnapshot {
    /// Validates unique producer identity and the complete encoded envelope.
    pub fn new(
        session_id: SessionId,
        header_sha256: impl Into<String>,
        generation_sha256: impl Into<String>,
        cursor: ProjectionCursor,
        entries: Vec<ProjectionEntry>,
    ) -> Result<Self> {
        Self::with_preset(
            session_id,
            header_sha256,
            generation_sha256,
            None,
            false,
            cursor,
            entries,
        )
    }

    /// Captures the effective preset when known, even when it matches the creation Header.
    pub fn with_preset(
        session_id: SessionId,
        header_sha256: impl Into<String>,
        generation_sha256: impl Into<String>,
        selected_preset: Option<crate::AgentPresetId>,
        preset_selectable: bool,
        cursor: ProjectionCursor,
        entries: Vec<ProjectionEntry>,
    ) -> Result<Self> {
        rsi_counters::observe!(Verification);
        if preset_selectable
            && (selected_preset.is_none()
                || !matches!(cursor, ProjectionCursor::Durable { fact_seq: 0, .. }))
        {
            return Err(SessionError::Invalid(
                "selectable preset needs an unstarted published Session".into(),
            ));
        }
        let header_sha256 = header_sha256.into();
        let generation_sha256 = generation_sha256.into();
        crate::validate_sha256("projection Header", &header_sha256)?;
        crate::validate_sha256("projection generation", &generation_sha256)?;
        if rsi_counters::observe!(Budgets, entries.len() > MAXIMUM_SESSION_PROJECTIONS) {
            return Err(SessionError::Invalid(
                "too many projection producers".into(),
            ));
        }
        let mut identities = BTreeSet::new();
        let mut content_bytes = entries.len().saturating_sub(1); // Commas inside the array.
        for entry in &entries {
            if !identities.insert(entry.producer()) {
                return Err(SessionError::Invalid(
                    "duplicate projection producer".into(),
                ));
            }
            content_bytes += entry.encoded_len()?;
        }
        let mut snapshot = Self {
            session_id,
            header_sha256,
            generation_sha256,
            has_imported_exchange: false,
            selected_preset,
            preset_selectable,
            cursor,
            generation_rejection: None,
            generation_rebuilding: false,
            entries: Arc::default(),
            initial_bytes: 0,
        };
        let bytes = crate::compact_json_len(&snapshot)? + content_bytes;
        if rsi_counters::observe!(Budgets, bytes > MAXIMUM_SESSION_PROJECTION_BYTES) {
            return Err(SessionError::TooLarge {
                kind: "projection snapshot",
                maximum: MAXIMUM_SESSION_PROJECTION_BYTES,
                actual: bytes,
            });
        }
        snapshot.initial_bytes = bytes;
        snapshot.entries = entries.into();
        Ok(snapshot)
    }
    /// Returns the selected Session identity.
    pub const fn session_id(&self) -> &SessionId {
        &self.session_id
    }
    /// Returns the exact Header fingerprint at capture.
    pub fn header_sha256(&self) -> &str {
        &self.header_sha256
    }
    /// Returns the immutable composition's source digest.
    pub fn generation_sha256(&self) -> &str {
        &self.generation_sha256
    }
    /// Attach the validated, immutable first Fact classification at this cursor.
    pub fn with_import_origin(mut self, imported: bool) -> Result<Self> {
        if imported && !matches!(self.cursor, ProjectionCursor::Durable { fact_seq: 1.., .. }) {
            return Err(SessionError::Invalid(
                "imported exchange requires a durable Fact".into(),
            ));
        }
        self.has_imported_exchange = imported;
        Ok(self)
    }
    /// Whether the first Fact is an imported exchange.
    pub const fn has_imported_exchange(&self) -> bool {
        self.has_imported_exchange
    }
    /// Returns the effective preset at this projection cut, if supplied.
    pub fn selected_preset(&self) -> Option<&crate::AgentPresetId> {
        self.selected_preset.as_ref()
    }
    /// Whether the owner may offer preset selection at this published cut.
    pub const fn preset_selectable(&self) -> bool {
        self.preset_selectable
    }
    /// Returns the shared cut reflected by every entry.
    pub const fn cursor(&self) -> ProjectionCursor {
        self.cursor
    }
    /// Borrows complete producer outcomes in frozen catalog order.
    pub fn entries(&self) -> &[ProjectionEntry] {
        &self.entries
    }
    /// Attaches bounded transient resident status, independent of the durable cut.
    pub fn with_generation_rejection(mut self, rejection: Option<String>) -> Result<Self> {
        if self.generation_rejection == rejection {
            return Ok(self);
        }
        if let Some(reason) = &rejection {
            crate::validate_safe_diagnostic("generation rejection", reason)?;
        }
        self.generation_rejection = rejection;
        let bytes = self.encoded_len()?;
        if rsi_counters::observe!(Budgets, bytes > MAXIMUM_SESSION_PROJECTION_BYTES) {
            return Err(SessionError::TooLarge {
                kind: "projection snapshot",
                maximum: MAXIMUM_SESSION_PROJECTION_BYTES,
                actual: bytes,
            });
        }
        Ok(self)
    }
    /// Attaches transient replay activity without re-encoding projection entries.
    #[must_use]
    pub fn with_generation_rebuilding(mut self, rebuilding: bool) -> Self {
        self.generation_rebuilding = rebuilding;
        self
    }
    /// Whether current candidate preparation is rebuilding Context.
    pub const fn generation_rebuilding(&self) -> bool {
        self.generation_rebuilding
    }
    /// Latest replacement failure; it is not a persisted producer failure.
    pub fn generation_rejection(&self) -> Option<&str> {
        self.generation_rejection.as_deref()
    }
    /// Counts canonical bytes for retained snapshot admission without encoding a second copy.
    pub fn encoded_len(&self) -> Result<usize> {
        // The initial status is null and false. Switching to true saves one byte.
        let bytes = self.initial_bytes - usize::from(self.generation_rebuilding);
        match &self.generation_rejection {
            Some(reason) => Ok(bytes - "null".len() + crate::compact_json_len(reason)?),
            None => Ok(bytes),
        }
    }
}
impl<'de> Deserialize<'de> for SessionProjectionSnapshot {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            session_id: SessionId,
            header_sha256: String,
            generation_sha256: String,
            has_imported_exchange: bool,
            selected_preset: Option<crate::AgentPresetId>,
            #[serde(default)]
            preset_selectable: bool,
            cursor: ProjectionCursor,
            generation_rejection: Option<String>,
            generation_rebuilding: bool,
            entries: Vec<ProjectionEntry>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Self::with_preset(
            wire.session_id,
            wire.header_sha256,
            wire.generation_sha256,
            wire.selected_preset,
            wire.preset_selectable,
            wire.cursor,
            wire.entries,
        )
        .and_then(|snapshot| {
            snapshot
                .with_import_origin(wire.has_imported_exchange)?
                .with_generation_rebuilding(wire.generation_rebuilding)
                .with_generation_rejection(wire.generation_rejection)
        })
        .map_err(serde::de::Error::custom)
    }
}
