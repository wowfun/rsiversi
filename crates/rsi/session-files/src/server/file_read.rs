//! Read authority and one-version continuation shared by Mux windows and HTTP.
use super::{Services, session_error};
use crate::{
    MAXIMUM_DOCUMENT_BYTES, MAXIMUM_PREVIEW_BYTES, SessionFilesError,
    wire::{PreviewPage, Request},
};
use async_trait::async_trait;
use rsi_api_protocol::{
    ApiContext, ApiError, ApiHandler, ApiMessage, ApiOutput, ApiResponseCapacity, CallOrigin,
    RetainedBytes, StreamingDownload, StreamingDownloadHandler,
};
use rsi_execution::ExecutionLocation;
use rsi_files_protocol::{
    FileKind, Files, FilesBinding, FilesError, MAXIMUM_FILE_PAGE_BYTES, OpenedFile, RelativePath,
};
use rsi_session_protocol::SessionReadFence;
use serde::Deserialize;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const MAX_LINES: usize = 5_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selector {
    location: ExecutionLocation,
    path: RelativePath,
    range: Option<Window>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Window {
    offset: Option<u64>,
    limit: Option<usize>,
    length: Option<usize>,
}

#[derive(Debug)]
struct Source<F> {
    files: F,
    binding: FilesBinding,
    fence: SessionReadFence,
    stop: CancellationToken,
}

impl<F> Drop for Source<F> {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

#[derive(Debug)]
struct Open<F: Files> {
    source: Source<F>,
    file: OpenedFile,
}

impl<F: Files> Drop for Open<F> {
    fn drop(&mut self) {
        let _ = self
            .source
            .files
            .release(&self.source.binding, &self.file.token);
    }
}

impl Services {
    async fn file(
        &self,
        origin: CallOrigin,
        request: Request<Selector>,
        stop: CancellationToken,
        scratch_bytes: usize,
    ) -> Result<(Source<impl Files + use<>>, RelativePath), SessionFilesError> {
        let grant = self
            .reads
            .acquire_file(
                origin.clone(),
                &request.target,
                &request.input.location,
                request.input.path,
            )
            .await
            .map_err(session_error)?;
        let (lease, path) = grant.into_parts();
        let execution = self
            .resolver
            .lease(origin, lease.header().coordinates().location())?;
        let binding = FilesBinding::new(
            self.caller.clone(),
            request.target.as_str(),
            "",
            lease.header().canonical_cwd().into(),
        )?;
        let fence = lease.fence().clone();
        let scratch = if scratch_bytes == 0 {
            None
        } else {
            Some(tokio::select! {
                biased;
                ()=stop.cancelled()=>return Err(FilesError::Cancelled.into()),
                ()=fence.retired()=>return Err(FilesError::Cancelled.into()),
                result=self.scratch.clone().acquire_many_owned(u32::try_from(scratch_bytes).expect("bounded window"))=>result.map_err(|_|ApiError::ShuttingDown)?,
            })
        };
        let files = execution
            .guarded_files(Arc::new((lease, scratch)))
            .map_err(|_| FilesError::Cancelled)?;
        Ok((
            Source {
                files,
                binding,
                fence,
                stop,
            },
            path,
        ))
    }
}

impl<F: Files> Source<F> {
    async fn open(self, path: RelativePath) -> rsi_files_protocol::Result<Open<F>> {
        let file = tokio::select! {
            biased;
            () = self.stop.cancelled() => return Err(FilesError::Cancelled),
            () = self.fence.retired() => return Err(FilesError::Cancelled),
            file = self.files.open(self.binding.clone(), path, FileKind::File, self.stop.clone()) => file?,
        };
        Ok(Open { source: self, file })
    }
}

impl<F: Files> Open<F> {
    async fn page(&self, offset: u64, count: usize) -> rsi_files_protocol::Result<Box<[u8]>> {
        let source = &self.source;
        tokio::select! {
            biased;
            () = source.stop.cancelled() => Err(FilesError::Cancelled),
            () = source.fence.retired() => Err(FilesError::Cancelled),
            result = source.files.read(source.binding.clone(), self.file.token, offset, count, source.stop.clone()) => Ok(result?.bytes),
        }
    }

    async fn lines(&self, first: u64, limit: usize) -> rsi_files_protocol::Result<(Vec<u8>, bool)> {
        let mut bytes = Vec::new();
        let mut offset = 0;
        let mut line = 1;
        let last = first.saturating_add(limit as u64 - 1);
        while offset < self.file.length {
            let chunk = self.page(offset, MAXIMUM_FILE_PAGE_BYTES).await?;
            for segment in chunk.split_inclusive(|byte| *byte == b'\n') {
                offset += segment.len() as u64;
                if line >= first {
                    if bytes.len() + segment.len() > MAXIMUM_DOCUMENT_BYTES {
                        return Err(FilesError::Capacity);
                    }
                    bytes.extend_from_slice(segment);
                }
                if segment.last() == Some(&b'\n') {
                    if line == last {
                        bytes.pop();
                        return Ok((bytes, offset == self.file.length));
                    }
                    line += 1;
                }
            }
        }
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        Ok((bytes, true))
    }
}

fn delivery_error(error: SessionFilesError) -> ApiError {
    match error {
        SessionFilesError::Api(error) => error,
        SessionFilesError::Files(FilesError::Capacity) => ApiError::Capacity,
        SessionFilesError::Files(FilesError::Cancelled) => ApiError::ShuttingDown,
        SessionFilesError::Files(_) => ApiError::Unavailable,
    }
}

#[async_trait]
impl StreamingDownloadHandler for Services {
    async fn open(
        &self,
        origin: CallOrigin,
        selector: &str,
    ) -> rsi_api_protocol::Result<Box<dyn StreamingDownload>> {
        if selector.len() > super::wire::MAXIMUM_REQUEST_BYTES {
            return Err(ApiError::Capacity);
        }
        let request: Request<Selector> = serde_json::from_str(selector)
            .map_err(|_| ApiError::Invalid("invalid Session file selector".into()))?;
        if request.input.range.is_some() {
            return Err(ApiError::Invalid("use the HTTP Range header".into()));
        }
        let (source, path) = tokio::select! {
            biased;
            () = self.retiring.cancelled() => return Err(ApiError::ShuttingDown),
            file = self.file(origin, request, self.retiring.child_token(),0) => file.map_err(delivery_error)?,
        };
        let open = source
            .open(path)
            .await
            .map_err(|err| delivery_error(err.into()))?;
        if open.file.version.is_none() {
            return Err(ApiError::Unavailable);
        }
        Ok(Box::new(open))
    }
}

#[async_trait]
impl<F: Files> StreamingDownload for Open<F> {
    fn length(&self) -> u64 {
        self.file.length
    }

    fn version(&self) -> &str {
        self.file
            .version
            .as_deref()
            .expect("HTTP requires a version at admission")
    }

    fn mime(&self) -> &'static str {
        let path = self.file.path.as_bytes();
        let suffix = path.rsplit(|byte| *byte == b'.').next().unwrap_or_default();
        match suffix.to_ascii_lowercase().as_slice() {
            b"mp3" => "audio/mpeg",
            b"wav" => "audio/wav",
            b"ogg" | b"oga" => "audio/ogg",
            b"flac" => "audio/flac",
            b"m4a" => "audio/mp4",
            b"mp4" | b"m4v" => "video/mp4",
            b"mov" => "video/quicktime",
            b"webm" => "video/webm",
            b"png" => "image/png",
            b"jpg" | b"jpeg" => "image/jpeg",
            b"gif" => "image/gif",
            b"webp" => "image/webp",
            b"pdf" => "application/pdf",
            _ => "application/octet-stream",
        }
    }

    async fn read(&mut self, offset: u64, length: usize) -> rsi_api_protocol::Result<Box<[u8]>> {
        self.page(offset, length)
            .await
            .map_err(|err| delivery_error(err.into()))
    }
}

#[derive(Debug)]
pub(super) struct PageHandler(pub(super) Arc<Services>, pub(super) bool);

impl PageHandler {
    async fn read(
        &self,
        context: ApiContext,
        mut request: Request<Selector>,
    ) -> Result<(PreviewPage<&'static str>, Vec<u8>), SessionFilesError> {
        let lines = self.1;
        let range = request.input.range.take();
        let offset = range
            .as_ref()
            .and_then(|range| range.offset)
            .unwrap_or(u64::from(lines));
        let count = match &range {
            Some(window) if lines => {
                let limit = window.limit.unwrap_or(MAX_LINES);
                if window.length.is_some() || offset == 0 || !(1..=MAX_LINES).contains(&limit) {
                    return Err(FilesError::Invalid.into());
                }
                limit
            }
            Some(window) => {
                let length = window.length.unwrap_or(MAXIMUM_FILE_PAGE_BYTES);
                if window.limit.is_some() || !(1..=MAXIMUM_FILE_PAGE_BYTES).contains(&length) {
                    return Err(FilesError::Invalid.into());
                }
                length
            }
            None if lines => MAXIMUM_DOCUMENT_BYTES,
            None => MAXIMUM_PREVIEW_BYTES,
        };
        let maximum = if lines { MAXIMUM_DOCUMENT_BYTES } else { count };
        let (source, path) = self
            .0
            .file(
                context.origin,
                request,
                context.retiring.child_token(),
                maximum,
            )
            .await?;
        let (bytes, total, version, eof) = if range.is_some() {
            let mut open = source.open(path).await?;
            let (bytes, eof) = if lines {
                open.lines(offset, count).await?
            } else {
                let total = open.file.length;
                let bytes = if offset >= total {
                    Vec::new()
                } else {
                    open.page(offset, count).await?.into_vec()
                };
                let eof = offset.saturating_add(bytes.len() as u64) >= total;
                (bytes, eof)
            };
            (bytes, open.file.length, open.file.version.take(), eof)
        } else {
            let file = tokio::select! {
                biased;
                () = source.fence.retired() => return Err(FilesError::Cancelled.into()),
                result = source.files.read_workspace_file(source.binding.clone(), path, maximum, source.stop.clone()) => result?,
            };
            let total = file.bytes.len() as u64;
            (
                file.bytes,
                total,
                file.stamp.as_ref().map(rsi_files_native_fs::stamp_version),
                true,
            )
        };
        if lines
            && (bytes.contains(&0)
                || rsi_counters::observe!(Encoding, std::str::from_utf8(&bytes)).is_err())
        {
            return Err(FilesError::Invalid.into());
        }
        Ok((
            PreviewPage {
                offset,
                total,
                eof,
                version,
                mime: if lines {
                    "text/plain"
                } else {
                    "application/octet-stream"
                },
            },
            bytes,
        ))
    }
}

#[async_trait]
impl ApiHandler for PageHandler {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> rsi_api_protocol::Result<ApiOutput> {
        rsi_counters::observe!(Serialization);
        let request: Request<Selector> = serde_json::from_slice(input.as_bytes())
            .map_err(|_| ApiError::Invalid("invalid Session file window".into()))?;
        let mut capacity = output.into_finite()?;
        match self.read(context, request).await {
            Ok((page, bytes)) => {
                let binary = capacity.split(bytes.capacity())?.retain_vec(bytes)?;
                let json = capacity.encode(&page)?;
                Ok(ApiOutput::Reply(ApiMessage {
                    json,
                    binary: Some(binary),
                }))
            }
            Err(SessionFilesError::Files(error)) => Err(ApiError::Domain(capacity.encode(&error)?)),
            Err(SessionFilesError::Api(error)) => Err(error),
        }
    }
}
