use rsi_conversation::{FieldWindow, SourceRef};
use serde::{Deserialize, Serialize};

/// Exact local source coordinates for a historical Tool invocation.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordedToolRead {
    /// Arguments of the Tool intent.
    pub intent: SourceRef,
    /// Value of the settled Tool result.
    pub result: SourceRef,
}

/// Interpretation using only declarations saved with the Session.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RecordedToolContract {
    /// The canonical value matches the declaration in force at the intent.
    Matched {
        /// Stable output contract identifier.
        id: String,
        /// Declared output version.
        version: u32,
        /// Literal labels paired with bounded JSON field previews.
        fields: Vec<(String, String)>,
    },
    /// The recorded generation had no declaration for this Tool.
    Opaque,
    /// The relevant generation is missing or cannot be decoded.
    Unavailable,
    /// A declaration was found but did not describe this value.
    Mismatch,
    /// Error results do not use the success declaration.
    Error,
}

/// A presentation-independent result for explicit historical inspection.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordedToolResult {
    /// Interpretation at the original invocation.
    pub contract: RecordedToolContract,
    /// Bounded literal JSON, including on error or mismatch.
    pub raw: FieldWindow,
}
