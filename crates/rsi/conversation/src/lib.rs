//! Shared, renderer-independent conversation source semantics.
#![forbid(unsafe_code)]

mod bytes;
mod conversation;
pub use conversation::{
    ConversationCapabilities, ConversationIdentity, ConversationSource, ExternalSource,
};
mod entered;
mod identity;
pub use entered::{EnteredContent, EnteredInput, EnteredSource, InputPart, visit_inputs};
mod index;
mod media;
mod metrics;
mod request;
pub use request::{RecordedRetry, RequestPresentation, RetryState};
mod cost;
pub use cost::{ConfiguredCost, CurrencyCost};
pub use metrics::{
    AttemptMetrics, ContextUsage, MetricsReducer, SessionMetrics, SessionTiming, UsageTotals,
    sum_token_usage,
};
mod model_preview;
pub use model_preview::{
    LiveModelPreview, ModelBlockPreview, ModelPreviewState, compaction_preview, model_previews,
};
mod source;
mod source_path;
pub use source_path::{SourcePathError, ToolValuePath, select_tool_value_path};
mod tool;
mod window;
pub use bytes::hex_window;
pub use identity::{BlockIdentity, compaction_key};
pub use index::{MAXIMUM_BLOCK_SOURCES, SourceAdmission, SourceIndex, SourceIndexError};
pub use media::MediaSource;
pub use source::{FactField, FieldValue, SourceRef, select_field};
pub use tool::{OutputRef, ScheduleCadence, ScheduleCreation, ToolPhase, ToolState};
pub use window::{FieldWindow, MAXIMUM_WINDOW_BYTES, WindowError};

/// Distinguishes an execution error from a failed process returned by a Tool.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOutcome {
    /// The Tool's structured result reports no failure.
    Completed,
    /// The Tool itself reported an error.
    ToolFailed,
    /// The returned process exited unsuccessfully or was killed by a signal.
    ProcessFailed,
}
impl ToolOutcome {
    /// Classifies the complete validated outcome without parsing rendered text.
    pub fn from_result(result: &rsi_tools_protocol::ToolResult) -> Self {
        if result.is_error {
            Self::ToolFailed
        } else if result
            .value
            .get("exit_code")
            .and_then(serde_json::Value::as_i64)
            .is_some_and(|code| code != 0)
            || result
                .value
                .get("signal")
                .is_some_and(|value| !value.is_null())
        {
            Self::ProcessFailed
        } else {
            Self::Completed
        }
    }
}
