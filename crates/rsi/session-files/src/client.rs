use crate::{
    CreateEntryKind, CreateFileRequest, DeleteEntryReceipt, DeleteEntryRequest,
    FileMutationReceipt, FilesMutationError, RenameEntryReceipt, RenameEntryRequest, Result,
    SessionFiles, SessionFilesError, SessionFilesMutationError, WatchFilesFrame, WatchFilesRequest,
    WriteFileRequest,
    mutations::{
        validate_create_request, validate_delete_request, validate_rename_request,
        validate_write_request,
    },
    wire::{self, FilesOperation, Input, Reply, Request},
    workspace_watch::validate_watch_request,
};
use async_trait::async_trait;
use futures_util::{Stream, StreamExt as _};
use rsi_api_protocol::{ApiClient, ApiError, ApiOutput, call_json};
use rsi_files_protocol::{
    DirectoryPage, FileKind, FilePage, FileToken, FilesError, OpenedFile, RelativePath,
};
use rsi_session_protocol::SessionId;
use serde::{Serialize, de::DeserializeOwned};
use std::{pin::Pin, sync::Arc};

/// Validating proxy over one negotiated API connection; usable in a Worker.
#[derive(Clone, Debug)]
pub struct SessionFilesClient {
    api: Arc<dyn ApiClient>,
}
impl FileMutationReceipt {
    fn matches_upload(&self, path: &str, kind: CreateEntryKind, encoded: &str) -> bool {
        self.path == path
            && self.kind == kind
            && self.version.is_some() == (kind == CreateEntryKind::File)
            && self.bytes == (encoded.trim_end_matches('=').len() * 3 / 4) as u64
    }
}

impl SessionFilesClient {
    /// Creates a typed proxy; availability is resolved when each operation is called.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self { api }
    }
    async fn call<
        I: Input + PartialEq + Serialize + DeserializeOwned + Send + Sync,
        O: DeserializeOwned,
    >(
        &self,
        operation: FilesOperation,
        target: SessionId,
        input: &I,
    ) -> Result<O> {
        input.validate()?;
        let request = Request { target, input };
        let reply =
            call_json::<_, Reply<I, O>, FilesError>(self.api.as_ref(), &operation.spec(), &request)
                .await??;
        if reply.request.target != request.target || &reply.request.input != input {
            return Err(malformed());
        }
        Ok(reply.body)
    }

    async fn call_mutation<I: Serialize + Sync, O: DeserializeOwned>(
        &self,
        operation: FilesOperation,
        target: SessionId,
        input: &I,
        matches: impl FnOnce(&O) -> bool,
    ) -> std::result::Result<O, SessionFilesMutationError> {
        let request = Request { target, input };
        match call_json::<_, wire::MutationReply<O>, FilesMutationError>(
            self.api.as_ref(),
            &operation.spec(),
            &request,
        )
        .await
        {
            Ok(Ok(reply)) if reply.target == request.target && matches(&reply.body) => {
                Ok(reply.body)
            }
            Ok(Ok(_)) | Err(ApiError::OutcomeUnknown) => {
                Err(FilesMutationError::OutcomeUnknown.into())
            }
            Ok(Err(domain)) => Err(domain.into()),
            Err(api_err) => Err(api_err.into()),
        }
    }

    /// Creates a new workspace-relative regular file or directory under Session write authority.
    pub async fn create_entry(
        &self,
        target: SessionId,
        input: CreateFileRequest,
    ) -> std::result::Result<FileMutationReceipt, SessionFilesMutationError> {
        validate_create_request(&input)?;
        self.call_mutation(
            FilesOperation::Create,
            target,
            &input,
            |receipt: &FileMutationReceipt| {
                receipt.matches_upload(
                    &input.path,
                    input.kind,
                    input.content_base64.as_deref().unwrap_or_default(),
                )
            },
        )
        .await
    }

    /// Atomically writes a workspace-relative regular file under Session write authority.
    pub async fn write_file(
        &self,
        target: SessionId,
        input: WriteFileRequest,
    ) -> std::result::Result<FileMutationReceipt, SessionFilesMutationError> {
        validate_write_request(&input)?;
        self.call_mutation(
            FilesOperation::Write,
            target,
            &input,
            |receipt: &FileMutationReceipt| {
                receipt.matches_upload(&input.path, CreateEntryKind::File, &input.content_base64)
            },
        )
        .await
    }

    /// Atomically renames or moves a workspace-relative entry under Session write authority.
    pub async fn rename_entry(
        &self,
        target: SessionId,
        input: RenameEntryRequest,
    ) -> std::result::Result<RenameEntryReceipt, SessionFilesMutationError> {
        validate_rename_request(&input)?;
        self.call_mutation(
            FilesOperation::Rename,
            target,
            &input,
            |receipt: &RenameEntryReceipt| {
                receipt.from == input.from
                    && receipt.to == input.to
                    && receipt.version.is_some() == (receipt.kind == CreateEntryKind::File)
            },
        )
        .await
    }

    /// Removes a workspace-relative entry in a single unretried call; lost receipts report
    /// [`FilesMutationError::OutcomeUnknown`] without replaying the delete.
    pub async fn delete_entry(
        &self,
        target: SessionId,
        input: DeleteEntryRequest,
    ) -> std::result::Result<DeleteEntryReceipt, SessionFilesMutationError> {
        validate_delete_request(&input)?;
        self.call_mutation(
            FilesOperation::Delete,
            target,
            &input,
            |receipt: &DeleteEntryReceipt| receipt.path == input.path,
        )
        .await
    }

    /// Subscribes to bounded live workspace change frames under Session authorization.
    pub async fn watch_files(
        &self,
        target: SessionId,
        input: WatchFilesRequest,
    ) -> std::result::Result<
        Pin<
            Box<
                dyn Stream<Item = std::result::Result<WatchFilesFrame, SessionFilesMutationError>>
                    + Send,
            >,
        >,
        SessionFilesMutationError,
    > {
        validate_watch_request(&input)?;
        let spec = FilesOperation::Watch.spec();
        let encoded = self.api.input_budget(spec.class).encode(
            &Request {
                target,
                input: &input,
            },
            spec.maximum_request_bytes,
        )?;
        match self.api.call(&spec, encoded).await {
            Ok(ApiOutput::Stream(mut stream)) => Ok(Box::pin(async_stream::stream! {
                while let Some(item) = stream.next().await {
                    match item {
                        Ok(message) => {
                            match serde_json::from_slice::<WatchFilesFrame>(message.json.as_bytes()) {
                                Ok(frame) => yield Ok(frame),
                                Err(_) => {
                                    yield Err(ApiError::Invalid("invalid workspace watch frame".into()).into());
                                    break;
                                }
                            }
                        }
                        Err(ApiError::Domain(reason)) => {
                            match serde_json::from_slice::<FilesMutationError>(reason.as_bytes()) {
                                Ok(domain) => yield Err(domain.into()),
                                Err(_) => yield Err(ApiError::Invalid("invalid workspace watch domain error".into()).into()),
                            }
                            break;
                        }
                        Err(error) => {
                            yield Err(error.into());
                            break;
                        }
                    }
                }
            })),
            Err(ApiError::Domain(reason)) => {
                rsi_counters::observe!(Serialization);
                let domain = serde_json::from_slice::<FilesMutationError>(reason.as_bytes())
                    .map_err(|_| {
                        ApiError::Invalid("invalid workspace watch domain error".into())
                    })?;
                Err(domain.into())
            }
            Err(error) => Err(error.into()),
            Ok(_) => Err(ApiError::Invalid("expected workspace watch stream".into()).into()),
        }
    }
}
fn malformed() -> SessionFilesError {
    ApiError::Invalid("invalid remote Files response".into()).into()
}
#[async_trait]
impl SessionFiles for SessionFilesClient {
    async fn display(
        &self,
        target: SessionId,
        file: crate::DisplayFile,
    ) -> Result<crate::DisplayBody> {
        use rsi_api_protocol::ApiOutput;
        let operation = match &file {
            crate::DisplayFile::Image(_) => FilesOperation::Image,
            crate::DisplayFile::WorkspaceImage(_) => FilesOperation::WorkspaceImage,
            crate::DisplayFile::Document { .. } => FilesOperation::ReadLines,
            crate::DisplayFile::WorkspaceBody { .. } => FilesOperation::ReadBytes,
        };
        let spec = operation.spec();
        let input = self.api.input_budget(spec.class).encode(
            &Request {
                target,
                input: &file,
            },
            spec.maximum_request_bytes,
        )?;
        match self.api.call(&spec, input).await {
            Ok(ApiOutput::Reply(message)) => {
                let bytes = message.binary.ok_or_else(malformed)?;
                rsi_counters::observe!(Serialization);
                let (mime, version) = match file {
                    crate::DisplayFile::Document { .. }
                    | crate::DisplayFile::WorkspaceBody { .. } => {
                        let page: wire::PreviewPage<String> =
                            serde_json::from_slice(message.json.as_bytes())
                                .map_err(|_| malformed())?;
                        let (mime, offset, maximum) = if operation == FilesOperation::ReadLines {
                            ("text/plain", 1, crate::MAXIMUM_DOCUMENT_BYTES)
                        } else {
                            ("application/octet-stream", 0, crate::MAXIMUM_PREVIEW_BYTES)
                        };
                        if !page.eof
                            || page.offset != offset
                            || page.total != bytes.len() as u64
                            || page.mime != mime
                            || bytes.len() > maximum
                        {
                            return Err(malformed());
                        }
                        (page.mime, page.version)
                    }
                    crate::DisplayFile::Image(_) | crate::DisplayFile::WorkspaceImage(_) => {
                        let json = message.json.as_bytes();
                        let (mime, version) = if operation == FilesOperation::WorkspaceImage {
                            let image: wire::WorkspaceImage<String> =
                                serde_json::from_slice(json).map_err(|_| malformed())?;
                            (image.mime, image.version)
                        } else {
                            (serde_json::from_slice(json).map_err(|_| malformed())?, None)
                        };
                        if bytes.is_empty()
                            || bytes.len() > rsi_files_protocol::MAXIMUM_FILE_BODY_BYTES
                            || !matches!(
                                mime.as_str(),
                                "image/png"
                                    | "image/jpeg"
                                    | "image/gif"
                                    | "image/webp"
                                    | "image/bmp"
                                    | "image/x-icon"
                                    | "image/svg+xml"
                            )
                        {
                            return Err(malformed());
                        }
                        (mime, version)
                    }
                };
                Ok(crate::DisplayBody {
                    mime,
                    version,
                    bytes,
                })
            }
            Err(ApiError::Domain(reason)) => Err(rsi_counters::observe!(
                Serialization,
                serde_json::from_slice::<FilesError>(reason.as_bytes())
            )
            .map_err(|_| malformed())?
            .into()),
            Err(error) => Err(error.into()),
            _ => Err(malformed()),
        }
    }
    async fn open(
        &self,
        target: SessionId,
        path: RelativePath,
        kind: FileKind,
    ) -> Result<OpenedFile> {
        let input = wire::Open { path, kind };
        let file: OpenedFile = self.call(FilesOperation::Open, target, &input).await?;
        file.validate_for(&input.path, kind)
            .map_err(|_| malformed())?;
        Ok(file)
    }
    async fn read(
        &self,
        target: SessionId,
        file: OpenedFile,
        offset: u64,
        maximum: usize,
    ) -> Result<FilePage> {
        let input = wire::Read {
            file,
            offset,
            maximum,
        };
        let page: FilePage = self.call(FilesOperation::Read, target, &input).await?;
        page.validate_for(&input.file, offset, maximum)
            .map_err(|_| malformed())?;
        Ok(page)
    }
    async fn list(
        &self,
        target: SessionId,
        file: OpenedFile,
        offset: usize,
        maximum: usize,
    ) -> Result<DirectoryPage> {
        let input = wire::List {
            file,
            offset,
            maximum,
        };
        let page: DirectoryPage = self.call(FilesOperation::List, target, &input).await?;
        page.validate_for(&input.file, offset, maximum)
            .map_err(|_| malformed())?;
        Ok(page)
    }
    async fn release(&self, target: SessionId, token: FileToken) -> Result<()> {
        self.call(FilesOperation::Release, target, &wire::Release { token })
            .await
    }
    async fn tree(
        &self,
        target: SessionId,
        options: crate::TreeOptions,
    ) -> Result<crate::TreePage> {
        let page: crate::TreePage = self.call(FilesOperation::Tree, target, &options).await?;
        page.validate_for(&options).map_err(|_| malformed())?;
        Ok(page)
    }
    async fn search(
        &self,
        target: SessionId,
        options: crate::SearchOptions,
    ) -> Result<crate::SearchPage> {
        let page: crate::SearchPage = self.call(FilesOperation::Search, target, &options).await?;
        page.validate_for(&options).map_err(|_| malformed())?;
        Ok(page)
    }
    async fn presence(
        &self,
        target: SessionId,
        query: rsi_files_protocol::PresenceQuery,
    ) -> Result<Vec<rsi_files_protocol::PathPresence>> {
        let items: Vec<_> = self.call(FilesOperation::Presence, target, &query).await?;
        if items.len() != query.paths().len() {
            return Err(malformed());
        }
        Ok(items)
    }
    async fn complete_reference(
        &self,
        target: SessionId,
        query: String,
    ) -> Result<crate::ReferenceCompletionPage> {
        let page: crate::ReferenceCompletionPage = self
            .call(
                FilesOperation::CompleteReference,
                target,
                &wire::CompleteReference {
                    query,
                    search: None,
                },
            )
            .await?;
        page.validate().map_err(|_| malformed())?;
        Ok(page)
    }
}
