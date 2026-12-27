use rsi_api_protocol::{
    OperationAccess, OperationClass, OperationEffect, OperationId, OperationSpec, RequestEncoding,
};
use rsi_files_protocol::{
    FileKind, FileToken, FilesError, MAXIMUM_DIRECTORY_ENTRIES, MAXIMUM_DIRECTORY_PAGE_ENTRIES,
    MAXIMUM_FILE_PAGE_BYTES, MAXIMUM_FILE_PATH_BYTES, OpenedFile, RelativePath,
};
use rsi_session_protocol::SessionId;
use serde::{Deserialize, Serialize};

pub(super) const MAXIMUM_REQUEST_BYTES: usize = 2 * MAXIMUM_FILE_PATH_BYTES + 4096;
pub(super) const MAXIMUM_RESPONSE_BYTES: usize = 256 * 1024;

/// Exact operation metadata owned by this product adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FilesOperation {
    /// Capture a regular file or directory.
    Open,
    /// Read exact file bytes.
    Read,
    /// Page directory entries.
    List,
    /// Release a token early.
    Release,
    /// Read a displayable image on the Session's execution host.
    Image,
    /// Read a content-checked image confined to the Session workspace.
    WorkspaceImage,
    /// Read a UTF-8 document inside the Session workspace.
    Document,
    /// Read the original bytes of a workspace file for a viewer.
    WorkspaceBody,
    /// Read UTF-8 lines from one Session file.
    ReadLines,
    /// Read bytes from one Session file.
    ReadBytes,
    /// Page filtered workspace directory entries.
    Tree,
    /// Stream workspace text files for bounded matches.
    Search,
    /// Check the presence and kinds of specific workspace names.
    Presence,
    /// Fuzzy-complete `@file` and `@dir` workspace references.
    CompleteReference,
    /// Create a new workspace-relative regular file or directory.
    Create,
    /// Atomically write a workspace-relative regular file.
    Write,
    /// Atomically rename or move a workspace-relative regular file or directory.
    Rename,
    /// Remove a workspace-relative regular file or directory.
    Delete,
    /// Stream bounded live workspace change notifications.
    Watch,
}
impl FilesOperation {
    /// Registered authentication, cancellation and wire-budget policy.
    #[allow(clippy::missing_panics_doc)] // All operation identifiers are compile-time constants.
    pub fn spec(self) -> OperationSpec {
        let (name, version) = match self {
            Self::Open => ("open", 2),
            Self::Read => ("read", 2),
            Self::List => ("list", 2),
            Self::Release => ("release", 2),
            Self::Image => ("image", 2),
            Self::WorkspaceImage => ("workspace-image", 1),
            Self::Document => ("document", 3),
            Self::WorkspaceBody => ("workspace-body", 2),
            Self::ReadLines => ("read-lines", 1),
            Self::ReadBytes => ("read-bytes", 1),
            Self::Tree => ("tree", 1),
            Self::Search => ("search", 1),
            Self::Presence => ("presence", 1),
            Self::CompleteReference => ("complete-reference", 2),
            Self::Create => ("create", 2),
            Self::Write => ("write", 2),
            Self::Rename => ("rename", 2),
            Self::Delete => ("delete", 2),
            Self::Watch => ("watch", 2),
        };
        let (class, effect) = match self {
            Self::Create | Self::Write | Self::Rename | Self::Delete => {
                (OperationClass::Data, OperationEffect::Mutation)
            }
            Self::Watch => (OperationClass::Subscription, OperationEffect::Read),
            _ => (OperationClass::Data, OperationEffect::Read),
        };
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new("files", name, version).expect("constant Files operation"),
            access: OperationAccess::Authenticated,
            class,
            effect,
            encoding: RequestEncoding::Json,
            maximum_request_bytes: match self {
                Self::Create | Self::Write => {
                    crate::mutations::MAXIMUM_WRITE_BASE64_BYTES + MAXIMUM_REQUEST_BYTES
                }
                _ => MAXIMUM_REQUEST_BYTES,
            },
            maximum_response_bytes: match self {
                Self::Image | Self::WorkspaceImage => {
                    rsi_files_protocol::MAXIMUM_FILE_BODY_BYTES + 1024
                }
                Self::Document | Self::ReadLines => crate::MAXIMUM_DOCUMENT_BYTES + 1024,
                Self::WorkspaceBody | Self::ReadBytes => crate::MAXIMUM_PREVIEW_BYTES + 1024,
                Self::Presence
                | Self::CompleteReference
                | Self::Create
                | Self::Write
                | Self::Rename
                | Self::Delete => 64 * 1024,
                _ => MAXIMUM_RESPONSE_BYTES,
            },
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PreviewMetadata<T> {
    pub mime: T,
    pub version: Option<T>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request<T> {
    pub target: SessionId,
    pub input: T,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reply<I, O> {
    pub request: Request<I>,
    pub body: O,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MutationReply<O> {
    pub target: SessionId,
    pub body: O,
}

pub(super) trait Input {
    fn validate(&self) -> rsi_files_protocol::Result<()>;
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Open {
    pub path: RelativePath,
    pub kind: FileKind,
}
impl Input for Open {
    fn validate(&self) -> rsi_files_protocol::Result<()> {
        Ok(())
    }
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Read {
    pub file: OpenedFile,
    pub offset: u64,
    pub maximum: usize,
}
impl Input for Read {
    fn validate(&self) -> rsi_files_protocol::Result<()> {
        if self.file.kind != FileKind::File
            || self.maximum == 0
            || self.maximum > MAXIMUM_FILE_PAGE_BYTES
            || self.offset > self.file.length
        {
            return Err(FilesError::Invalid);
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct List {
    pub file: OpenedFile,
    pub offset: usize,
    pub maximum: usize,
}
impl Input for List {
    fn validate(&self) -> rsi_files_protocol::Result<()> {
        if self.file.kind != FileKind::Directory
            || self.file.length > MAXIMUM_DIRECTORY_ENTRIES as u64
            || self.maximum == 0
            || self.maximum > MAXIMUM_DIRECTORY_PAGE_ENTRIES
            || self.offset as u64 > self.file.length
        {
            return Err(FilesError::Invalid);
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Release {
    pub token: FileToken,
}
impl Input for Release {
    fn validate(&self) -> rsi_files_protocol::Result<()> {
        Ok(())
    }
}
impl Input for rsi_files_protocol::PresenceQuery {
    fn validate(&self) -> rsi_files_protocol::Result<()> {
        Ok(())
    }
}
impl Input for crate::TreeOptions {
    fn validate(&self) -> rsi_files_protocol::Result<()> {
        Self::validate(self)
    }
}
impl Input for crate::SearchOptions {
    fn validate(&self) -> rsi_files_protocol::Result<()> {
        Self::validate(self)
    }
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PathSearch {
    pub include_hidden: bool,
    pub respect_gitignore: bool,
    pub excluded_paths: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompleteReference {
    pub query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search: Option<PathSearch>,
}
impl Input for CompleteReference {
    fn validate(&self) -> rsi_files_protocol::Result<()> {
        if self.query.len() > crate::MAXIMUM_REFERENCE_QUERY_BYTES
            || self.query.contains('\0')
            || self.search.as_ref().is_some_and(|options| {
                options.excluded_paths.len() > 128
                    || options.excluded_paths.iter().any(|path| {
                        path.contains(['\0', '\\', '*', '?', '[', ']', '{', '}', '!'])
                            || path.split('/').any(|part| matches!(part, "" | "." | ".."))
                    })
            })
        {
            return Err(FilesError::Invalid);
        }
        Ok(())
    }
}
