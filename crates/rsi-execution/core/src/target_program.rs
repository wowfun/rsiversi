//! Explicit target configuration, independent of any Service environment snapshot.
use crate::{ExecutionCoordinates, ExecutionLocation};
use rsi_process::{ProcessError, Result};
use serde::{Deserialize, Serialize};

/// Operator-selected target executable and explicitly authorized extra environment.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetProgram {
    /// Absolute target path or basename resolved in the target's fixed PATH.
    pub command: String,
    /// Extra values; target account and lifecycle environment cannot be overridden.
    pub environment: Vec<(String, String)>,
}
impl std::fmt::Debug for TargetProgram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TargetProgram")
            .field("environment_entries", &self.environment.len())
            .finish_non_exhaustive()
    }
}
impl TargetProgram {
    /// Bounds and validates configuration before resolution or credential export.
    /// Returns the combined command and framed environment bytes.
    pub fn validate(&self) -> Result<usize> {
        let invalid = || ProcessError::InvalidInput("invalid target program policy".into());
        if self.command.starts_with('/') {
            ExecutionCoordinates::new(ExecutionLocation::Local, &self.command)
                .map_err(|_| invalid())?;
        } else if self.command.is_empty()
            || self.command.len() > 255
            || self.command.starts_with('-')
            || !self.command.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'+')
            })
            || matches!(self.command.as_str(), "." | "..")
        {
            return Err(invalid());
        }
        let bytes = validate_target_environment(&self.environment)? + self.command.len();
        if bytes > rsi_process::MAXIMUM_PROCESS_ENVIRONMENT_BYTES {
            return Err(ProcessError::Capacity);
        }
        if self
            .environment
            .iter()
            .any(|(key, _)| matches!(key.as_str(), "HOME" | "PATH" | "USER" | "LOGNAME"))
        {
            return Err(invalid());
        }
        Ok(bytes)
    }
}

/// Checks the common rules for remote programs and resolved target environments.
/// Account defaults belong to the target and may appear in its complete environment.
pub fn validate_target_environment(environment: &[(String, String)]) -> Result<usize> {
    let bytes = rsi_process::validate_environment_pairs(
        environment.iter().map(|(key, value)| (key, value)),
    )?;
    if environment.iter().any(|(key, _)| {
        matches!(
            key.as_str(),
            "NOTIFY_SOCKET" | "SSH_AUTH_SOCK" | "SSH_AGENT_PID"
        ) || key.starts_with("LD_")
            || key.starts_with("WATCHDOG_")
            || key.starts_with("DBUS_")
    }) {
        return Err(ProcessError::InvalidInput(
            "invalid target program policy".into(),
        ));
    }
    Ok(bytes)
}
