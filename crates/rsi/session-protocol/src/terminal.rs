//! Authenticated Session operations over generation-owned terminal scopes.
pub use rsi_pty_protocol::{
    Appearance, Attachment, InputReceipt, InputState, MAXIMUM_INPUT_BYTES,
    MAXIMUM_OUTPUT_PAGE_BYTES, Operation, OutputPage, Phase, PtyError, Reply, Size, Terminal,
};
use serde::{Deserialize, Serialize};
/// Persistent output stream over one live terminal attachment.
pub type TerminalOutputStream =
    std::pin::Pin<Box<dyn futures_util::Stream<Item = crate::Result<OutputPage>> + Send>>;
/// Live Agent shell openings available to this caller. No controller lease is transferred.
pub type AgentTerminalStream =
    std::pin::Pin<Box<dyn futures_util::Stream<Item = crate::Result<Vec<AgentShell>>> + Send>>;

/// Coordinates used to attach to a newly opened Agent terminal.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentShell {
    /// Original creation key, used to rename and close this shell.
    pub key: String,
    /// Live PTY identifier.
    pub id: String,
    /// Chosen shell.
    pub shell: String,
    /// Current title.
    pub title: String,
}

impl AgentShell {
    /// Check a complete notice at the remote boundary.
    pub fn validate_openings(rows: &[Self]) -> rsi_pty_protocol::Result<()> {
        if rows.is_empty() || rows.len() > rsi_pty_protocol::MAXIMUM_TERMINALS {
            return Err(PtyError::Invalid("invalid agent terminal count".into()));
        }
        for row in rows {
            validate_binding(&row.key, &row.shell, Some(&row.title))?;
            rsi_pty_protocol::validate_identifier(&row.id)?;
        }
        Ok(())
    }
}

/// One entry in a Workspace shell chooser, before a Session exists.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShellChoice {
    /// Stable shell identifier accepted by manual launch.
    pub id: String,
    /// Label to show in the chooser.
    pub label: String,
}
impl ShellChoice {
    /// Checks a complete remote Workspace preview.
    pub fn validate_list(choices: &[Self]) -> rsi_pty_protocol::Result<()> {
        validate_shells(choices, |choice| (&choice.id, &choice.label))
    }
}

/// One product-authorized shell option available on the Session's execution target.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShellOption {
    /// Stable lowercase shell identifier (for example `bash`, `zsh`, `powershell`, `pwsh`, `cmd`, `git-bash`).
    pub id: String,
    /// Human-readable label shown in shell pickers.
    pub label: String,
    /// Actual executable on the execution target.
    pub program: std::path::PathBuf,
    /// Default startup arguments for this manual shell.
    pub arguments: Vec<String>,
    /// Whether this shell is the default target choice.
    pub is_default: bool,
}
/// One live terminal visible under its creator's Session key.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    /// Original client-generated creation identity.
    pub key: String,
    /// Selected shell identifier for this live terminal.
    pub shell: String,
    /// Optional trimmed user title (1–120 non-control characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Current native screen and control coordinates.
    pub terminal: Terminal,
}
/// Selected manual shell, target policy, discovered shells, and this caller's current live terminals.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    /// Execution location (`Local` or `Ssh`) for this Session.
    pub location: rsi_workspace_protocol::ExecutionLocation,
    /// Actual terminal OS sandbox policy on this target.
    pub sandbox: rsi_sandbox::SandboxMode,
    /// Actual default executable on the execution target.
    pub program: std::path::PathBuf,
    /// Arguments used by the default manual shell.
    pub arguments: Vec<String>,
    /// Canonical Session workspace on that target.
    pub cwd: std::path::PathBuf,
    /// Discovered product-authorized shell options, default first.
    pub shells: Vec<ShellOption>,
    /// Active records in stable creation-key order.
    pub bindings: Vec<Binding>,
}
/// Validates and trims a terminal tab title (1–120 non-control Unicode scalars).
pub fn normalize_title(title: &str) -> rsi_pty_protocol::Result<&str> {
    let trimmed = title.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .enumerate()
            .any(|(index, c)| index == 120 || c.is_control())
    {
        return Err(PtyError::Invalid("invalid terminal title".into()));
    }
    Ok(trimmed)
}
fn validate_key(key: &str) -> rsi_pty_protocol::Result<()> {
    if key.is_empty()
        || key.len() > 128
        || !key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err(PtyError::Invalid("invalid terminal creation key".into()));
    }
    Ok(())
}
fn validate_shell_selector(shell: &str) -> rsi_pty_protocol::Result<()> {
    if shell.is_empty() || shell.len() > 512 || shell.chars().any(char::is_control) {
        return Err(PtyError::Invalid("invalid terminal shell selector".into()));
    }
    Ok(())
}
fn validate_binding(key: &str, shell: &str, title: Option<&str>) -> rsi_pty_protocol::Result<()> {
    validate_key(key)?;
    validate_shell_selector(shell)?;
    if let Some(title) = title
        && normalize_title(title)? != title
    {
        return Err(PtyError::Invalid("untrimmed terminal title".into()));
    }
    Ok(())
}

fn validate_shells<T>(
    shells: &[T],
    fields: impl Fn(&T) -> (&str, &str),
) -> rsi_pty_protocol::Result<()> {
    if shells.is_empty() || shells.len() > 16 {
        return Err(PtyError::Invalid("invalid terminal catalog bounds".into()));
    }
    for (index, shell) in shells.iter().enumerate() {
        let (id, label) = fields(shell);
        if id.is_empty()
            || id.len() > 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || label.is_empty()
            || label.len() > 120
            || label.chars().any(char::is_control)
            || shells[..index].iter().any(|other| fields(other).0 == id)
        {
            return Err(PtyError::Invalid("invalid terminal shell option".into()));
        }
    }
    Ok(())
}

impl Catalog {
    /// Validates remote catalog bounds and item invariants before presentation.
    pub fn validate(&self) -> rsi_pty_protocol::Result<()> {
        if self.bindings.len() > 64 {
            return Err(PtyError::Invalid("invalid terminal catalog bounds".into()));
        }
        validate_shells(&self.shells, |option| (&option.id, &option.label))?;
        for option in &self.shells {
            if option.program.as_os_str().is_empty() || option.arguments.len() > 16 {
                return Err(PtyError::Invalid("invalid terminal shell option".into()));
            }
        }
        for binding in &self.bindings {
            validate_binding(&binding.key, &binding.shell, binding.title.as_deref())?;
            binding.terminal.validate()?;
        }
        Ok(())
    }
}
/// A process-local owner of exactly one attachment. Drop relinquishes the
/// attachment, independent of the shell's lifetime and of transport authority.
pub trait AttachmentLease: std::fmt::Debug + Send + Sync {
    /// Original native attachment receipt.
    fn receipt(&self) -> &Attachment;
}
/// Trusted executor request. Neither the origin nor the stop token are wire values.
#[derive(Debug)]
pub struct AgentRequest {
    /// Unique creation key for this executor's shell.
    pub key: String,
    /// Shell selected from the target's catalog.
    pub shell: Option<String>,
    /// Initial tab title.
    pub title: String,
    /// Initial screen dimensions.
    pub size: Size,
    /// Executor policy including the invocation's delegated ceiling.
    pub sandbox: rsi_sandbox::SandboxMode,
    /// Cancellation of the owning executor withdraws input authority.
    pub stopped: tokio_util::sync::CancellationToken,
}

/// Original local controller. Dropping this lease permanently releases the Agent seat.
#[async_trait::async_trait]
pub trait AgentTerminal: std::fmt::Debug + Send + Sync {
    /// Current terminal state, including controller and current input epoch.
    fn status(&self) -> crate::Result<Terminal>;
    /// Reads the output even during a user's takeover.
    fn output(&self) -> TerminalOutputStream;
    /// Writes only at the exact observed epoch. Partial and uncertain receipts retain their normal meaning.
    async fn input(&self, epoch: u64, sequence: u64, bytes: Vec<u8>)
    -> crate::Result<InputReceipt>;
}

/// A Session selects its manual shell and policy; callers may pick only from discovered shells.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// Creates a manual shell and initial writer: restricted Unix shell or local Windows user access.
    Create {
        /// Caller-minted idempotency key for this allocation.
        key: String,
        /// Initial character dimensions.
        size: Size,
        /// Optional verified shell ID or exact discovered program path from the catalog.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shell: Option<String>,
        /// Optional initial display title (1–120 trimmed non-control characters).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    /// Updates the display title of a live terminal owned by the caller's creation key.
    Rename {
        /// The same caller-minted identity used by create.
        key: String,
        /// New trimmed display title (1–120 non-control characters).
        title: String,
    },
    /// Retires the caller's creation key and closes any allocation it owns.
    CloseKey {
        /// The same caller-minted identity used by create.
        key: String,
    },
    /// Operates an already issued live identity.
    Operate {
        /// Finite scope operation.
        operation: Operation,
    },
}

fn validate_create(
    key: &str,
    size: Size,
    shell: Option<&str>,
    title: Option<&str>,
) -> rsi_pty_protocol::Result<()> {
    validate_key(key)?;
    size.validate()?;
    if let Some(shell) = shell {
        validate_shell_selector(shell)?;
    }
    if let Some(title) = title {
        normalize_title(title)?;
    }
    Ok(())
}

impl AgentRequest {
    /// Checks the same selection and allocation bounds as manual creation.
    pub fn validate(&self) -> rsi_pty_protocol::Result<()> {
        validate_create(
            &self.key,
            self.size,
            self.shell.as_deref(),
            Some(&self.title),
        )
    }
}

impl Request {
    /// Validates domain framing before dispatch.
    pub fn validate(&self) -> rsi_pty_protocol::Result<()> {
        match self {
            Self::Operate { operation } => {
                if let Operation::Input { attachment, .. }
                | Operation::Resize { attachment, .. }
                | Operation::Read { attachment, .. }
                | Operation::Takeover { attachment, .. }
                | Operation::HandBack { attachment, .. }
                | Operation::Detach { attachment, .. } = operation
                    && attachment == rsi_pty_protocol::AGENT_ATTACHMENT
                {
                    return Err(PtyError::StaleController);
                }
                operation.validate()
            }
            Self::CloseKey { key } => validate_key(key),
            Self::Rename { key, title } => {
                validate_key(key)?;
                normalize_title(title)?;
                Ok(())
            }
            Self::Create {
                key,
                size,
                shell,
                title,
            } => validate_create(key, *size, shell.as_deref(), title.as_deref()),
        }
    }
    /// Byte-array input has its own bounded data admission.
    #[must_use]
    pub const fn is_input(&self) -> bool {
        matches!(
            self,
            Self::Operate {
                operation: Operation::Input { .. }
            }
        )
    }
    /// Output polling has independent admission from terminal mutations.
    #[must_use]
    pub const fn is_output(&self) -> bool {
        matches!(
            self,
            Self::Operate {
                operation: Operation::Read { .. }
            }
        )
    }
    /// Validates the exact reply coordinates at an untrusted receiving boundary.
    #[allow(clippy::too_many_lines)] // Keep each closed request variant beside its exact response-coordinate checks.
    pub fn validate_reply(&self, reply: &Reply) -> rsi_pty_protocol::Result<()> {
        reply.validate()?;
        let valid = match (self, reply) {
            (Self::Create { size, .. }, Reply::Attached(value)) => {
                value.id != rsi_pty_protocol::AGENT_ATTACHMENT
                    && value.terminal.size == *size
                    && value.terminal.controller.as_deref() == Some(&value.id)
                    && matches!(value.terminal.phase, Phase::Running)
            }
            (
                Self::Operate {
                    operation: Operation::Attach { terminal },
                },
                Reply::Attached(value),
            ) => {
                value.id != rsi_pty_protocol::AGENT_ATTACHMENT
                    && value.terminal.id == *terminal
                    && value.terminal.controller.as_deref() != Some(&value.id)
            }
            (
                Self::Operate {
                    operation:
                        Operation::Read {
                            terminal,
                            attachment,
                            stream_epoch,
                            cursor,
                            ..
                        },
                },
                Reply::Output(value),
            ) => value.follows(terminal, attachment, *stream_epoch, *cursor),
            (
                Self::Operate {
                    operation:
                        Operation::Input {
                            epoch,
                            sequence,
                            bytes,
                            ..
                        },
                },
                Reply::Input(value),
            ) => {
                value.epoch == *epoch
                    && value.sequence == *sequence
                    && !matches!(value.result,InputState::Accepted{bytes:accepted} if accepted>bytes.len())
            }
            (
                Self::Operate {
                    operation:
                        Operation::Receipt {
                            epoch, sequence, ..
                        },
                },
                Reply::Input(value),
            ) => value.epoch == *epoch && value.sequence == *sequence,
            (
                Self::Operate {
                    operation:
                        Operation::Takeover {
                            terminal,
                            attachment,
                        },
                },
                Reply::Terminal(value),
            ) => value.id == *terminal && value.controller.as_deref() == Some(attachment),
            (
                Self::Operate {
                    operation:
                        Operation::HandBack {
                            terminal, epoch, ..
                        },
                },
                Reply::Terminal(value),
            ) => {
                value.id == *terminal
                    && value.controller.as_deref() == Some(rsi_pty_protocol::AGENT_ATTACHMENT)
                    && epoch.checked_add(1) == Some(value.controller_epoch)
                    && matches!(value.phase, Phase::Running)
            }
            (
                Self::Operate {
                    operation:
                        Operation::Resize {
                            terminal,
                            attachment,
                            epoch,
                            size,
                        },
                },
                Reply::Terminal(value),
            ) => {
                value.id == *terminal
                    && value.controller.as_deref() == Some(attachment)
                    && value.controller_epoch == *epoch
                    && value.size == *size
            }
            (
                Self::CloseKey { .. }
                | Self::Rename { .. }
                | Self::Operate {
                    operation:
                        Operation::Detach { .. } | Operation::Close { .. } | Operation::CloseAll,
                },
                Reply::Done,
            )
            | (
                Self::Operate {
                    operation: Operation::List,
                },
                Reply::List(_),
            ) => true,
            _ => false,
        };
        if valid {
            Ok(())
        } else {
            Err(PtyError::Invalid(
                "terminal reply does not match the request".into(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terminal() -> Terminal {
        Terminal {
            sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
            id: "pty".into(),
            size: Size {
                rows: 24,
                columns: 80,
            },
            phase: Phase::Running,
            controller: Some("writer".into()),
            controller_epoch: 3,
            can_hand_back: false,
        }
    }

    #[test]
    fn hand_back_requires_a_user_epoch_and_a_receipt_for_the_original_executor() {
        let hand_back = |attachment: &str, epoch| Request::Operate {
            operation: Operation::HandBack {
                terminal: "pty".into(),
                attachment: attachment.into(),
                epoch,
            },
        };
        let agent = rsi_pty_protocol::AGENT_ATTACHMENT;
        assert!(hand_back(agent, 2).validate().is_err());
        assert!(hand_back("writer", 0).validate().is_err());
        let request = hand_back("writer", 2);
        request.validate().unwrap();
        let mut status = terminal();
        assert!(
            request
                .validate_reply(&Reply::Terminal(status.clone()))
                .is_err()
        );
        status.controller = Some(agent.into());
        request
            .validate_reply(&Reply::Terminal(status.clone()))
            .unwrap();
        for epoch in [1, 3, u64::MAX] {
            assert!(
                hand_back("writer", epoch)
                    .validate_reply(&Reply::Terminal(status.clone()))
                    .is_err()
            );
        }
        status.can_hand_back = true;
        assert!(request.validate_reply(&Reply::Terminal(status)).is_err());
    }

    #[test]
    fn receiving_boundary_rejects_wrong_output_identity_and_cursor() {
        let request = Request::Operate {
            operation: Operation::Read {
                terminal: "pty".into(),
                attachment: "writer".into(),
                stream_epoch: 2,
                cursor: 7,
                wait_for_output: false,
            },
        };
        let page = OutputPage {
            terminal: terminal(),
            attachment: "writer".into(),
            stream_epoch: 2,
            reset: false,
            cursor: 7,
            next_cursor: 10,
            appearance: None,
            text: "界".into(),
        };
        assert!(request.validate_reply(&Reply::Output(page.clone())).is_ok());
        for changed in [
            OutputPage {
                attachment: "other".into(),
                ..page.clone()
            },
            OutputPage {
                cursor: 6,
                next_cursor: 9,
                ..page.clone()
            },
            OutputPage {
                stream_epoch: 3,
                ..page.clone()
            },
            OutputPage {
                next_cursor: 11,
                ..page.clone()
            },
        ] {
            assert!(request.validate_reply(&Reply::Output(changed)).is_err());
        }
        let reset = OutputPage {
            stream_epoch: 3,
            reset: true,
            cursor: 0,
            next_cursor: 3,
            ..page
        };
        assert!(
            request
                .validate_reply(&Reply::Output(reset.clone()))
                .is_ok()
        );
        assert!(
            request
                .validate_reply(&Reply::Output(OutputPage {
                    stream_epoch: 2,
                    ..reset
                }))
                .is_err()
        );
    }

    #[test]
    fn receiving_boundary_rejects_writer_attach_and_mismatched_input_receipt() {
        let attach = Request::Operate {
            operation: Operation::Attach {
                terminal: "pty".into(),
            },
        };
        assert!(
            attach
                .validate_reply(&Reply::Attached(Attachment {
                    terminal: terminal(),
                    id: "writer".into(),
                    stream_epoch: 1
                }))
                .is_err()
        );
        let request = Request::Operate {
            operation: Operation::Input {
                terminal: "pty".into(),
                attachment: "writer".into(),
                epoch: 3,
                sequence: 4,
                bytes: vec![0xe7, 0x95, 0x8c],
            },
        };
        let receipt = InputReceipt {
            epoch: 3,
            sequence: 4,
            result: InputState::Accepted { bytes: 2 },
        };
        assert!(
            request
                .validate_reply(&Reply::Input(receipt.clone()))
                .is_ok()
        );
        for changed in [
            InputReceipt {
                epoch: 2,
                ..receipt.clone()
            },
            InputReceipt {
                sequence: 5,
                ..receipt.clone()
            },
            InputReceipt {
                result: InputState::Accepted { bytes: 4 },
                ..receipt
            },
        ] {
            assert!(request.validate_reply(&Reply::Input(changed)).is_err());
        }
    }

    #[test]
    fn terminal_opening_notices_share_binding_and_identifier_validation() {
        let mut row = AgentShell {
            key: "run-build".into(),
            id: "pty-1".into(),
            shell: "bash".into(),
            title: "Build".into(),
        };
        assert!(AgentShell::validate_openings(&[]).is_err());
        assert!(AgentShell::validate_openings(std::slice::from_ref(&row)).is_ok());
        row.id.push('!');
        assert!(AgentShell::validate_openings(std::slice::from_ref(&row)).is_err());
        row.id.pop();
        row.title.push(' ');
        assert!(AgentShell::validate_openings(&[row]).is_err());
    }

    #[test]
    fn rename_and_create_validate_shell_and_title_bounds() {
        let rename = Request::Rename {
            key: "tab-1".into(),
            title: "  Build logs  ".into(),
        };
        assert!(rename.validate().is_ok());
        assert!(rename.validate_reply(&Reply::Done).is_ok());
        assert!(rename.validate_reply(&Reply::List(vec![])).is_err());
        let title = "  Build logs  ";
        let normalized = normalize_title(title).unwrap();
        assert_eq!(normalized, "Build logs");
        assert_eq!(normalized.as_ptr(), title.trim().as_ptr());
        assert!(normalize_title(&"界".repeat(120)).is_ok());
        assert!(normalize_title(&"界".repeat(121)).is_err());
        for bad in ["", "   ", "bad\nline", &"a".repeat(121)] {
            assert!(
                Request::Rename {
                    key: "tab-1".into(),
                    title: bad.into(),
                }
                .validate()
                .is_err()
            );
        }
        assert!(
            Request::Create {
                key: "tab-2".into(),
                size: Size {
                    rows: 24,
                    columns: 80
                },
                shell: Some("bash".into()),
                title: Some("Server".into()),
            }
            .validate()
            .is_ok()
        );
        assert!(
            Request::Create {
                key: "tab-2".into(),
                size: Size {
                    rows: 24,
                    columns: 80
                },
                shell: Some(String::new()),
                title: None,
            }
            .validate()
            .is_err()
        );
        let catalog = Catalog {
            location: rsi_workspace_protocol::ExecutionLocation::Local,
            sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
            program: "/bin/bash".into(),
            arguments: vec!["--noprofile".into(), "--norc".into(), "-i".into()],
            cwd: "/workspace".into(),
            shells: vec![ShellOption {
                id: "bash".into(),
                label: "Bash".into(),
                program: "/bin/bash".into(),
                arguments: vec!["--noprofile".into(), "--norc".into(), "-i".into()],
                is_default: true,
            }],
            bindings: vec![Binding {
                key: "tab-1".into(),
                shell: "bash".into(),
                title: Some("Server".into()),
                terminal: terminal(),
            }],
        };
        assert!(catalog.validate().is_ok());
    }
}
