use crate::{
    Result, SessionFiles, SessionFilesError,
    wire::{self, FilesOperation, Input, Reply, Request},
};
use async_trait::async_trait;
use rsi_api_protocol::{ApiClient, ApiError, call_json};
use rsi_files_protocol::{
    DirectoryPage, FileKind, FilePage, FileToken, FilesError, OpenedFile, RelativePath,
};
use rsi_session_protocol::SessionTarget;
use serde::{Serialize, de::DeserializeOwned};
use std::sync::Arc;

/// Validating proxy over one negotiated API connection; usable in a Worker.
#[derive(Clone, Debug)]
pub struct SessionFilesClient {
    api: Arc<dyn ApiClient>,
}
impl SessionFilesClient {
    /// Creates a typed proxy; availability is resolved when each operation is called.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self { api }
    }
    async fn call<
        I: Input + Clone + PartialEq + Serialize + DeserializeOwned + Send + Sync,
        O: DeserializeOwned,
    >(
        &self,
        operation: FilesOperation,
        target: SessionTarget,
        input: I,
    ) -> Result<O> {
        target.validate().map_err(|_| FilesError::Invalid)?;
        input.validate()?;
        let request = Request { target, input };
        let reply =
            call_json::<_, Reply<I, O>, FilesError>(self.api.as_ref(), &operation.spec(), &request)
                .await??;
        if reply.request != request {
            return Err(malformed());
        }
        Ok(reply.body)
    }
}
fn malformed() -> SessionFilesError {
    ApiError::Invalid("invalid remote Files response".into()).into()
}
#[async_trait]
impl SessionFiles for SessionFilesClient {
    async fn display(
        &self,
        target: SessionTarget,
        file: crate::DisplayFile,
    ) -> Result<crate::DisplayBody> {
        use rsi_api_protocol::ApiOutput;
        let operation = match &file {
            crate::DisplayFile::Image(_) => FilesOperation::Image,
            crate::DisplayFile::Document(_) => FilesOperation::Document,
            crate::DisplayFile::WorkspaceBody(_) => FilesOperation::WorkspaceBody,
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
                let mime = serde_json::from_slice::<String>(message.json.as_bytes())
                    .map_err(|_| malformed())?;
                let bytes = message.binary.ok_or_else(malformed)?;
                let valid = match file {
                    crate::DisplayFile::Document(_) => {
                        mime == "text/plain" && bytes.len() <= crate::MAXIMUM_DOCUMENT_BYTES
                    }
                    crate::DisplayFile::WorkspaceBody(_) => {
                        mime == "application/octet-stream"
                            && bytes.len() <= crate::MAXIMUM_PREVIEW_BYTES
                    }
                    crate::DisplayFile::Image(_) => {
                        !bytes.is_empty()
                            && bytes.len() <= rsi_files_protocol::MAXIMUM_FILE_BODY_BYTES
                            && matches!(
                                mime.as_str(),
                                "image/png"
                                    | "image/jpeg"
                                    | "image/gif"
                                    | "image/webp"
                                    | "image/bmp"
                                    | "image/x-icon"
                                    | "image/svg+xml"
                            )
                    }
                };
                if !valid {
                    return Err(malformed());
                }
                Ok((mime, bytes))
            }
            Err(ApiError::Domain(reason)) => {
                Err(serde_json::from_slice::<FilesError>(reason.as_bytes())
                    .map_err(|_| malformed())?
                    .into())
            }
            Err(error) => Err(error.into()),
            _ => Err(malformed()),
        }
    }
    async fn open(
        &self,
        target: SessionTarget,
        path: RelativePath,
        kind: FileKind,
    ) -> Result<OpenedFile> {
        let file: OpenedFile = self
            .call(
                FilesOperation::Open,
                target,
                wire::Open {
                    path: path.clone(),
                    kind,
                },
            )
            .await?;
        file.validate_for(&path, kind).map_err(|_| malformed())?;
        Ok(file)
    }
    async fn read(
        &self,
        target: SessionTarget,
        file: OpenedFile,
        offset: u64,
        maximum: usize,
    ) -> Result<FilePage> {
        let expected = file.clone();
        let page: FilePage = self
            .call(
                FilesOperation::Read,
                target,
                wire::Read {
                    file,
                    offset,
                    maximum,
                },
            )
            .await?;
        page.validate_for(&expected, offset, maximum)
            .map_err(|_| malformed())?;
        Ok(page)
    }
    async fn list(
        &self,
        target: SessionTarget,
        file: OpenedFile,
        offset: usize,
        maximum: usize,
    ) -> Result<DirectoryPage> {
        let expected = file.clone();
        let page: DirectoryPage = self
            .call(
                FilesOperation::List,
                target,
                wire::List {
                    file,
                    offset,
                    maximum,
                },
            )
            .await?;
        page.validate_for(&expected, offset, maximum)
            .map_err(|_| malformed())?;
        Ok(page)
    }
    async fn release(&self, target: SessionTarget, token: FileToken) -> Result<()> {
        self.call(FilesOperation::Release, target, wire::Release { token })
            .await
    }
    async fn tree(
        &self,
        target: SessionTarget,
        options: crate::TreeOptions,
    ) -> Result<crate::TreePage> {
        let expected = options.clone();
        let page: crate::TreePage = self.call(FilesOperation::Tree, target, options).await?;
        page.validate_for(&expected).map_err(|_| malformed())?;
        Ok(page)
    }
    async fn search(
        &self,
        target: SessionTarget,
        options: crate::SearchOptions,
    ) -> Result<crate::SearchPage> {
        let expected = options.clone();
        let page: crate::SearchPage = self.call(FilesOperation::Search, target, options).await?;
        page.validate_for(&expected).map_err(|_| malformed())?;
        Ok(page)
    }
    async fn complete_reference(
        &self,
        target: SessionTarget,
        query: String,
    ) -> Result<crate::ReferenceCompletionPage> {
        let page: crate::ReferenceCompletionPage = self
            .call(
                FilesOperation::CompleteReference,
                target,
                wire::CompleteReference { query },
            )
            .await?;
        page.validate().map_err(|_| malformed())?;
        Ok(page)
    }
}
