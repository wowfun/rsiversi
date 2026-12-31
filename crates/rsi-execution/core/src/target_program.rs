//! Explicit target configuration, independent of any Service environment snapshot.
use crate::ExecutionLocation;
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
        Self::validate_parts(
            &self.command,
            self.environment
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str())),
        )
    }

    /// Checks a configured command and borrowed overrides before resolving credentials.
    pub fn validate_parts<'a>(
        command: &str,
        mut environment: impl ExactSizeIterator<Item = (&'a str, &'a str)> + Clone,
    ) -> Result<usize> {
        let invalid = || ProcessError::InvalidInput("invalid target program policy".into());
        if command.starts_with('/') {
            ExecutionLocation::Local
                .validate_path(command)
                .map_err(|_| invalid())?;
        } else if command.is_empty()
            || command.len() > 255
            || command.starts_with('-')
            || !command.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'+')
            })
            || matches!(command, "." | "..")
        {
            return Err(invalid());
        }
        let bytes = validate_target_environment(environment.clone())? + command.len();
        if bytes > rsi_process::MAXIMUM_PROCESS_ENVIRONMENT_BYTES {
            return Err(ProcessError::Capacity);
        }
        if environment.any(|(key, _)| matches!(key, "HOME" | "PATH" | "USER" | "LOGNAME")) {
            return Err(invalid());
        }
        Ok(bytes)
    }
}

/// Checks the common rules for remote programs and resolved target environments.
/// Account defaults belong to the target and may appear in its complete environment.
pub fn validate_target_environment<'a>(
    mut environment: impl ExactSizeIterator<Item = (&'a str, &'a str)> + Clone,
) -> Result<usize> {
    let bytes = rsi_process::validate_environment_pairs(environment.clone())?;
    if environment.any(|(key, _)| {
        matches!(key, "NOTIFY_SOCKET" | "SSH_AUTH_SOCK" | "SSH_AGENT_PID")
            || key.starts_with("LD_")
            || key.starts_with("WATCHDOG_")
            || key.starts_with("DBUS_")
    }) {
        return Err(ProcessError::InvalidInput(
            "invalid target program policy".into(),
        ));
    }
    Ok(bytes)
}
