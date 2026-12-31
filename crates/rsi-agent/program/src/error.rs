//! Typed engine failures survive RPC, process settlement and cancellation.
use std::fmt;

/// Program engine failure, independent of script-visible JSON replies.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProgramError {
    /// Known cancellation from a Tool boundary.
    Cancelled,
    /// A Tool service refused capacity admission.
    Capacity,
    /// A Tool service rejected the request as invalid.
    InvalidInput(String),
    /// Known script, protocol, admission or execution failure.
    Failed(String),
    /// An admitted effect has no verifiable outcome and must not be replayed.
    OutcomeUnknown,
}
impl fmt::Display for ProgramError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("program operation was cancelled"),
            Self::Capacity => f.write_str("program capacity is exhausted"),
            Self::InvalidInput(message) | Self::Failed(message) => f.write_str(message),
            Self::OutcomeUnknown => f.write_str("program outcome is unknown; do not replay"),
        }
    }
}
impl std::error::Error for ProgramError {}
impl From<String> for ProgramError {
    fn from(value: String) -> Self {
        Self::Failed(value)
    }
}
impl From<&str> for ProgramError {
    fn from(value: &str) -> Self {
        Self::Failed(value.into())
    }
}
impl From<rsi_process::ProcessError> for ProgramError {
    fn from(value: rsi_process::ProcessError) -> Self {
        match value {
            rsi_process::ProcessError::OutcomeUnknown
            | rsi_process::ProcessError::Api(rsi_api_protocol::ApiError::OutcomeUnknown) => {
                Self::OutcomeUnknown
            }
            error => Self::Failed(error.to_string()),
        }
    }
}
impl From<rsi_jobs::JobsError> for ProgramError {
    fn from(value: rsi_jobs::JobsError) -> Self {
        match value {
            rsi_jobs::JobsError::OutcomeUnknown => Self::OutcomeUnknown,
            error => Self::Failed(error.to_string()),
        }
    }
}
impl From<rsi_tools_protocol::ToolError> for ProgramError {
    fn from(value: rsi_tools_protocol::ToolError) -> Self {
        match value {
            rsi_tools_protocol::ToolError::Cancelled => Self::Cancelled,
            rsi_tools_protocol::ToolError::Capacity => Self::Capacity,
            rsi_tools_protocol::ToolError::InvalidInput(message) => Self::InvalidInput(message),
            rsi_tools_protocol::ToolError::OutcomeUnknown => Self::OutcomeUnknown,
            error => Self::Failed(error.to_string()),
        }
    }
}
impl From<ProgramError> for rsi_tools_protocol::ToolError {
    fn from(value: ProgramError) -> Self {
        match value {
            ProgramError::Cancelled => Self::Cancelled,
            ProgramError::Capacity => Self::Capacity,
            ProgramError::InvalidInput(message) => Self::InvalidInput(message),
            ProgramError::OutcomeUnknown => Self::OutcomeUnknown,
            ProgramError::Failed(message) => Self::Execution(message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dispatcher_failures_survive_program_and_tool_projection() {
        use rsi_tools_protocol::ToolError;
        for error in [
            ToolError::Cancelled,
            ToolError::Capacity,
            ToolError::InvalidInput("known refusal".into()),
            ToolError::OutcomeUnknown,
        ] {
            assert_eq!(ToolError::from(ProgramError::from(error.clone())), error);
        }
    }
    #[test]
    fn nested_process_uncertainty_survives_program_and_tool_projection() {
        for error in [
            rsi_process::ProcessError::OutcomeUnknown,
            rsi_process::ProcessError::Api(rsi_api_protocol::ApiError::OutcomeUnknown),
        ] {
            assert_eq!(
                rsi_tools_protocol::ToolError::from(ProgramError::from(error)),
                rsi_tools_protocol::ToolError::OutcomeUnknown
            );
        }
    }
}
