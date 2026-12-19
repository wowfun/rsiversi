use crate::{SessionFilesError, server::Services, wire::Request};
use async_trait::async_trait;
use rsi_api_protocol::{
    ApiContext, ApiError, ApiHandler, ApiMessage, ApiOutput, ApiResponseCapacity, RetainedBytes,
};
use rsi_files_protocol::{Files, FilesError, MAXIMUM_FILE_BODY_BYTES, ReadPath, RelativePath};

#[derive(Debug)]
pub(super) struct DisplayHandler(pub(super) std::sync::Arc<Services>, pub(super) DisplayKind);

#[derive(Clone, Copy, Debug)]
pub(super) enum DisplayKind {
    Image,
    WorkspaceImage,
    Document,
    WorkspaceBody,
}

enum BodyPath {
    Workspace(RelativePath),
    Host(ReadPath),
}

// The binary endpoint admits image content before returning any local bytes.
fn media_type(bytes: &[u8]) -> rsi_files_protocol::Result<&'static str> {
    use image::{ImageFormat, ImageReader};
    use quick_xml::{NsReader, events::Event, name::ResolveResult};
    if let Ok(format) = image::guess_format(bytes) {
        let mime = match format {
            ImageFormat::Png => "image/png",
            ImageFormat::Jpeg => "image/jpeg",
            ImageFormat::Gif => "image/gif",
            ImageFormat::WebP => "image/webp",
            ImageFormat::Bmp => "image/bmp",
            ImageFormat::Ico => "image/x-icon",
            _ => return Err(FilesError::Invalid),
        };
        let (width, height) = ImageReader::with_format(std::io::Cursor::new(bytes), format)
            .into_dimensions()
            .map_err(|_| FilesError::Invalid)?;
        let pixels = u64::from(width) * u64::from(height);
        return (1..=16_777_216)
            .contains(&pixels)
            .then_some(mime)
            .ok_or(FilesError::Capacity);
    }
    rsi_counters::observe!(Budgets);
    if bytes.len() > 256 * 1024 {
        return Err(FilesError::Invalid);
    }
    let mut reader = NsReader::from_reader(bytes);
    loop {
        match reader
            .read_resolved_event()
            .map_err(|_| FilesError::Invalid)?
        {
            (ResolveResult::Bound(ns), Event::Start(root) | Event::Empty(root))
                if root.local_name().as_ref() == "svg"
                    && ns.as_ref() == "http://www.w3.org/2000/svg" =>
            {
                return Ok("image/svg+xml");
            }
            (_, Event::Decl(_) | Event::Comment(_) | Event::PI(_)) => {}
            (_, Event::Text(text)) if text.as_ref().bytes().all(|b| b.is_ascii_whitespace()) => {}
            _ => return Err(FilesError::Invalid),
        }
    }
}

#[async_trait]
impl ApiHandler for DisplayHandler {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> rsi_api_protocol::Result<ApiOutput> {
        let mut capacity = output.into_finite()?;
        let kind = self.1;
        let invalid = |_| ApiError::Invalid("invalid Session file request".into());
        let maximum = match kind {
            DisplayKind::Image | DisplayKind::WorkspaceImage => MAXIMUM_FILE_BODY_BYTES,
            DisplayKind::Document => crate::MAXIMUM_DOCUMENT_BYTES,
            DisplayKind::WorkspaceBody => crate::MAXIMUM_PREVIEW_BYTES,
        };
        let (target, path) = match kind {
            DisplayKind::Image => {
                rsi_counters::observe!(Serialization);
                let request: Request<ReadPath> =
                    serde_json::from_slice(input.as_bytes()).map_err(invalid)?;
                if !crate::is_local_image_path(request.input.as_bytes()) {
                    return Err(ApiError::Domain(capacity.encode(&FilesError::Invalid)?));
                }
                (request.target, BodyPath::Host(request.input))
            }
            DisplayKind::WorkspaceImage | DisplayKind::Document | DisplayKind::WorkspaceBody => {
                rsi_counters::observe!(Serialization);
                let request: Request<RelativePath> =
                    serde_json::from_slice(input.as_bytes()).map_err(invalid)?;
                (request.target, BodyPath::Workspace(request.input))
            }
        };
        let stop = context.retiring.child_token();
        let _cancel = stop.clone().drop_guard();
        let read = async {
            let (lease, execution, binding) = self.0.access(&context.origin, &target).await?;
            let fence = lease.fence().clone();
            let permits =
                u32::try_from(maximum).expect("display byte ceilings fit the scratch pool");
            let scratch = tokio::select! {
                biased;
                () = fence.retired() => return Err(FilesError::Cancelled.into()),
                permit = self.0.scratch.clone().acquire_many_owned(permits) => {
                    permit.map_err(|_| ApiError::ShuttingDown)?
                }
            };
            let guard = std::sync::Arc::new((lease, scratch));
            let files = execution
                .guarded_files(guard.clone())
                .map_err(|_| FilesError::Cancelled)?;
            let work = async move {
                let (body, stamp) = match path {
                    BodyPath::Workspace(path) => {
                        let file = files
                            .read_workspace_file(binding, path, maximum, stop)
                            .await?;
                        (file.bytes, file.stamp)
                    }
                    BodyPath::Host(path) => (
                        files.read_host_file(binding, path, maximum, stop).await?,
                        None,
                    ),
                };
                let mime = match kind {
                    DisplayKind::WorkspaceBody => "application/octet-stream",
                    DisplayKind::Image | DisplayKind::WorkspaceImage => media_type(&body)?,
                    DisplayKind::Document
                        if !body.contains(&0)
                            && rsi_counters::observe!(Encoding, std::str::from_utf8(&body))
                                .is_ok() =>
                    {
                        "text/plain"
                    }
                    DisplayKind::Document => return Err(FilesError::Invalid),
                };
                Ok::<_, FilesError>((mime, body, stamp, guard))
            };
            tokio::select! {
                biased;
                () = fence.retired() => Err(FilesError::Cancelled.into()),
                result = work => Ok::<_, SessionFilesError>(result?),
            }
        };
        match read.await {
            Ok((mime, body, stamp, _guard)) => {
                // Transfer the already scratch-admitted allocation into the response pool.
                let binary = capacity.split(body.capacity())?.retain_vec(body)?;
                let json = match kind {
                    DisplayKind::Document | DisplayKind::WorkspaceBody => {
                        let version = stamp.as_ref().map(rsi_files_native_fs::stamp_version);
                        capacity.encode(&crate::wire::PreviewMetadata {
                            mime,
                            version: version.as_deref(),
                        })?
                    }
                    DisplayKind::Image | DisplayKind::WorkspaceImage => capacity.encode(&mime)?,
                };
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
