//! Authenticated standard-product Files endpoints and shared native/Worker clients.
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_api_protocol::ApiError;
use rsi_files_protocol::{
    DirectoryPage, FileKind, FilePage, FileToken, FilesError, OpenedFile, RelativePath,
};
use rsi_session_protocol::SessionId;
use std::fmt;

mod client;
mod mutations;
mod plugin;
#[cfg(not(target_arch = "wasm32"))]
mod server;
mod wire;
mod workspace_query;
mod workspace_watch;

pub use client::SessionFilesClient;
pub use mutations::{
    CreateEntryKind, CreateFileRequest, DeleteEntryReceipt, DeleteEntryRequest,
    FileMutationReceipt, FilesMutationError, MAXIMUM_WRITE_FILE_BYTES, RenameEntryReceipt,
    RenameEntryRequest, SessionFilesMutationError, WriteFileRequest,
};
pub use plugin::SessionFilesClientFactory;
#[cfg(not(target_arch = "wasm32"))]
pub use server::{SessionFilesApi, SessionFilesApiFactory};
pub use wire::FilesOperation;
pub use workspace_query::{
    MAXIMUM_CACHED_REFERENCE_ROOTS, MAXIMUM_REFERENCE_COMPLETIONS, MAXIMUM_REFERENCE_QUERY_BYTES,
    MAXIMUM_SEARCH_MATCHES, MAXIMUM_SEARCH_PREVIEW_BYTES, MAXIMUM_SEARCH_QUERY_BYTES,
    MAXIMUM_SEARCH_SCAN_BYTES, MAXIMUM_SEARCH_SCAN_FILES, MAXIMUM_TREE_PAGE_ENTRIES,
    REFERENCE_CACHE_TTL, ReferenceCompletion, ReferenceCompletionPage, SearchMatch, SearchOptions,
    SearchPage, TreeEntry, TreeOptions, TreePage,
};
pub use workspace_watch::{
    MAXIMUM_WATCH_ENTRIES, MAXIMUM_WATCH_QUEUE_EVENTS, WatchEventKind, WatchFileEvent,
    WatchFilesFrame, WatchFilesRequest, WatchScope,
};

/// Read-domain failures preserve independent transport/authentication errors.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SessionFilesError {
    /// Files or Session binding failure.
    #[error(transparent)]
    Files(#[from] FilesError),
    /// Transport, authentication or API capacity failure.
    #[error(transparent)]
    Api(#[from] ApiError),
}
/// Session-bound file operation result.
pub type Result<T> = std::result::Result<T, SessionFilesError>;
/// One finite file opened for display.
#[derive(Debug)]
pub struct DisplayBody {
    /// Media type accepted for this operation.
    pub mime: String,
    /// Opened version for a locally observable document or workspace body.
    pub version: Option<String>,
    /// Complete payload held against the response budget.
    pub bytes: rsi_api_protocol::RetainedBytes,
}

/// Maximum UTF-8 source in a document preview.
pub const MAXIMUM_DOCUMENT_BYTES: usize = 1024 * 1024;
/// Maximum complete workspace file sent to a binary preview.
pub const MAXIMUM_PREVIEW_BYTES: usize = 16 * 1024 * 1024;

/// File reads for display under the Session's grant.
#[derive(Debug, serde::Serialize)]
#[serde(untagged)]
pub enum DisplayFile {
    /// A content-checked image on the execution host.
    Image(rsi_files_protocol::ReadPath),
    /// A content-checked image confined to the Session workspace.
    WorkspaceImage(RelativePath),
    /// A document confined to the Session workspace.
    Document {
        /// Exact execution host of the Session.
        location: rsi_execution_protocol::ExecutionLocation,
        /// File relative to the Session workspace.
        path: RelativePath,
    },
    /// Original bytes confined to the Session workspace.
    WorkspaceBody {
        /// Exact execution host of the Session.
        location: rsi_execution_protocol::ExecutionLocation,
        /// File relative to the Session workspace.
        path: RelativePath,
    },
}

/// A local Host image reference cannot select a network share or device namespace.
pub fn is_local_image_path(path: &[u8]) -> bool {
    !matches!(path, [b'/' | b'\\', b'/' | b'\\', ..])
        || matches!(path, [b'\\', b'\\', b'?', b'\\', drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
}

/// Human workspace browsing over one authenticated API connection generation.
#[async_trait]
pub trait SessionFiles: fmt::Debug + Send + Sync + 'static {
    /// Read one file for display through the Session and execution grants.
    async fn display(&self, target: SessionId, file: DisplayFile) -> Result<DisplayBody>;
    /// Open a new read snapshot for the currently bound Session workspace.
    async fn open(
        &self,
        target: SessionId,
        path: RelativePath,
        kind: FileKind,
    ) -> Result<OpenedFile>;
    /// Read exact bytes from a previously opened regular file.
    /// Successful pages satisfy [`FilePage::validate_for`] for this request.
    async fn read(
        &self,
        target: SessionId,
        file: OpenedFile,
        offset: u64,
        maximum: usize,
    ) -> Result<FilePage>;
    /// Read a bounded directory page from the captured snapshot.
    async fn list(
        &self,
        target: SessionId,
        file: OpenedFile,
        offset: usize,
        maximum: usize,
    ) -> Result<DirectoryPage>;
    /// Release a token early; absent tokens are already released.
    async fn release(&self, target: SessionId, token: FileToken) -> Result<()>;
    /// Read a bounded, gitignore-filtered workspace directory page.
    async fn tree(&self, target: SessionId, options: TreeOptions) -> Result<TreePage>;
    /// Stream workspace text files for bounded line/column matches.
    async fn search(&self, target: SessionId, options: SearchOptions) -> Result<SearchPage>;
    /// Check exact workspace names under live Session and execution authority.
    async fn presence(
        &self,
        target: SessionId,
        query: rsi_files_protocol::PresenceQuery,
    ) -> Result<Vec<rsi_files_protocol::PathPresence>>;
    /// Complete fuzzy `@file` / `@dir` candidates under live Session and execution authority.
    async fn complete_reference(
        &self,
        target: SessionId,
        query: String,
    ) -> Result<ReferenceCompletionPage>;
}
/// Nominal Local capability consumed by application UI plugins.
#[derive(Debug)]
pub struct SessionFilesContract;
impl rsi_meta::LocalContract for SessionFilesContract {
    const KEY: &'static str = "rsi.session.files";
    type Service = dyn SessionFiles;
}

/// Generated descriptor for admission before using this interface.
pub fn protocol_descriptor() -> rsi_api_protocol::ProtocolDescriptor {
    rsi_api_protocol::wire_contract!()
}
