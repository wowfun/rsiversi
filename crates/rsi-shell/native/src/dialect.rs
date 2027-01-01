/// Command language and stable Tool/Jobs identity for one native shell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShellKind {
    /// Bash command syntax.
    Bash,
    /// PowerShell 5 or 7 command syntax.
    PowerShell,
}

impl ShellKind {
    /// Model-facing tool name and target program selector.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::PowerShell => "pwsh",
        }
    }
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) const fn producer(self) -> &'static str {
        match self {
            Self::Bash => "rsi.coding.bash",
            Self::PowerShell => "rsi.coding.pwsh",
        }
    }
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) const fn description(self) -> &'static str {
        match self {
            Self::Bash => {
                "Run an exact Bash command. Describe the intent. After foreground_wait_ms a running command moves to a Session job, even inside run_code. Set hard_execution_limit_ms to terminate it, or run_in_background for immediate return."
            }
            Self::PowerShell => {
                "Run a PowerShell command in a fresh native process. Use PowerShell syntax, native paths and $env:NAME for environment variables. Do not assign to automatic variables such as $HOME; names are case-insensitive. Describe the intent. After foreground_wait_ms a running command moves to a Session job, even inside run_code. Set hard_execution_limit_ms to terminate it, or run_in_background for immediate return."
            }
        }
    }
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) fn arguments(self, command: &str) -> Vec<String> {
        match self {
            Self::Bash => vec![
                "--noprofile".into(),
                "--norc".into(),
                "-c".into(),
                command.into(),
            ],
            Self::PowerShell => vec![
                "-NoLogo".into(),
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                format!(
                    "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); $OutputEncoding = [System.Text.UTF8Encoding]::new($false); {command}"
                ),
            ],
        }
    }
}
