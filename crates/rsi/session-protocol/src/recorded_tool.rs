use crate::{Result, SessionError, SessionHandle};
use rsi_agent_session_protocol::{SessionFact, SessionFactBody};
use rsi_conversation::{FactField, FieldWindow, SourceRef};
use rsi_tools_protocol::ToolResult;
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

fn unavailable() -> SessionError {
    SessionError::Invalid("Recorded tool result is unavailable".into())
}

impl RecordedToolRead {
    /// Returns exclusive page cursors after checking both source coordinates.
    ///
    /// # Errors
    /// Rejects the wrong fields, invalid ordering and unaddressable sequences.
    pub fn cursors(&self) -> Result<(u64, u64)> {
        if self.intent.field != FactField::ToolArguments
            || self.result.field != FactField::ToolValue
            || self.intent.seq == 0
            || self.intent.seq >= self.result.seq
            || self.result.seq == u64::MAX
        {
            return Err(unavailable());
        }
        Ok((self.intent.seq + 1, self.result.seq + 1))
    }

    /// Reads the exact source pages on one attached handle for Tool-specific cards.
    ///
    /// # Errors
    /// Rejects invalid coordinates and propagates attachment and history failures.
    pub async fn facts(
        &self,
        session: &dyn SessionHandle,
    ) -> Result<(Vec<SessionFact>, Vec<SessionFact>)> {
        let (intent, result) = self.cursors()?;
        Ok((
            session.history_before(Some(intent), 1).await?.facts,
            session.history_before(Some(result), 1).await?.facts,
        ))
    }

    /// Borrows the name, arguments and result from the two requested pages.
    ///
    /// # Errors
    /// Rejects missing, mismatched or unrelated lifecycle Facts.
    pub fn resolve<'a>(
        &self,
        intent: &'a [SessionFact],
        result: &'a [SessionFact],
    ) -> Result<(&'a str, &'a serde_json::Value, &'a ToolResult)> {
        let ([intent], [result]) = (intent, result) else {
            return Err(unavailable());
        };
        let SessionFactBody::ToolIntent {
            name,
            arguments,
            turn_id,
            effect_id,
            identity,
            ..
        } = intent.body()
        else {
            return Err(unavailable());
        };
        let SessionFactBody::ToolResult {
            turn_id: turn,
            effect_id: effect,
            identity: owner,
            result: value,
            ..
        } = result.body()
        else {
            return Err(unavailable());
        };
        if intent.seq() != self.intent.seq
            || result.seq() != self.result.seq
            || (turn_id, effect_id, identity) != (turn, effect, owner)
        {
            return Err(unavailable());
        }
        Ok((name, arguments, value))
    }
}

#[test]
fn recorded_tool_cursors_are_exclusive_and_require_ordered_tool_sources() {
    let mut read = RecordedToolRead {
        intent: SourceRef {
            seq: 3,
            field: FactField::ToolArguments,
        },
        result: SourceRef {
            seq: 5,
            field: FactField::ToolValue,
        },
    };
    assert_eq!(read.cursors().unwrap(), (4, 6));
    read.intent.field = FactField::ToolValue;
    assert!(read.cursors().is_err());
    read.intent.field = FactField::ToolArguments;
    read.result.field = FactField::ToolArguments;
    assert!(read.cursors().is_err());
    read.result.field = FactField::ToolValue;
    for (intent, result) in [(0, 5), (3, 3), (5, 3), (3, u64::MAX)] {
        read.intent.seq = intent;
        read.result.seq = result;
        assert!(read.cursors().is_err());
    }
}
