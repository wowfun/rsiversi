//! Independent canonical Media API endpoint and client plugins.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod client;
mod plugin;
mod wire;
pub use wire::Operation;

pub use client::MediaClient;
pub use plugin::{MediaApiFactory, MediaClientFactory};

use async_trait::async_trait;
use rsi_api_protocol::{
    ApiContext, ApiError, ApiHandler, ApiMessage, ApiOutput, ApiRegistrar, ApiRegistration,
    ApiResponseCapacity, ByteBudget, FiniteResponseCapacity, RetainedBytes, StreamingUploadHandler,
    StreamingUploadMetadata, StreamingUploadSink,
};
use rsi_media_protocol::{
    FilePublish, FilePublishOptions, FilePublishSink, MAXIMUM_IMAGE_DESCRIPTOR_BYTES, Media,
    MediaError, MediaRef,
};
use std::sync::Arc;
use wire::map_failure;

#[derive(Debug)]
struct Handler {
    media: Arc<dyn Media>,
    files: Option<Arc<dyn FilePublish>>,
    operation: Operation,
    scratch: ByteBudget,
}
#[async_trait]
impl ApiHandler for Handler {
    async fn invoke(
        &self,
        _: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> rsi_api_protocol::Result<ApiOutput> {
        let mut capacity = output.into_finite()?;
        match self.operation {
            Operation::Import => {
                let (source, options) = wire::parse_import(&input.into_bytes())?;
                match self.media.import_image_with_options(source, options).await {
                    Ok(reference) => {
                        reference.validate().map_err(|_| {
                            ApiError::Backend("invalid published Media reference".into())
                        })?;
                        Ok(ApiOutput::Reply(ApiMessage {
                            json: capacity.encode(&reference).map_err(encoding_failed)?,
                            binary: None,
                        }))
                    }
                    Err(error) => Err(ApiError::Domain(
                        capacity
                            .encode(&map_failure(error)?)
                            .map_err(encoding_failed)?,
                    )),
                }
            }
            Operation::Read => {
                let reference: MediaRef = serde_json::from_slice(input.as_bytes())
                    .map_err(|_| ApiError::Invalid("invalid canonical Media reference".into()))?;
                // The backend separately admits its actual envelope allocation.
                // This pool bounds canonical bodies, independently of declared length.
                let _scratch = self.scratch.reserve(
                    usize::try_from(MAXIMUM_IMAGE_DESCRIPTOR_BYTES).expect("canonical image bound"),
                )?;
                match self.media.read(&reference).await {
                    Ok(stored) => {
                        wire::validate_body(&reference, &stored)
                            .map_err(|_| ApiError::Backend("invalid provider Media body".into()))?;
                        let binary = capacity.split(stored.bytes.len())?.copy(&stored.bytes)?;
                        Ok(ApiOutput::Reply(ApiMessage {
                            json: capacity
                                .encode(&stored.reference)
                                .map_err(encoding_failed)?,
                            binary: Some(binary),
                        }))
                    }
                    Err(error) => Err(ApiError::Domain(
                        capacity
                            .encode(&map_failure(error)?)
                            .map_err(encoding_failed)?,
                    )),
                }
            }
            Operation::PublishFile => {
                let (source, options) = wire::parse_publish_file(&input.into_bytes())?;
                let Some(ref publisher) = self.files else {
                    return Err(ApiError::Domain(
                        capacity
                            .encode(&map_failure(MediaError::Unsupported(
                                "verbatim file publisher unavailable".into(),
                            ))?)
                            .map_err(encoding_failed)?,
                    ));
                };
                match publisher.publish_bytes(options, &source).await {
                    Ok(reference) => Ok(ApiOutput::Reply(ApiMessage {
                        json: capacity.encode(&reference).map_err(encoding_failed)?,
                        binary: None,
                    })),
                    Err(error) => Err(ApiError::Domain(
                        capacity
                            .encode(&map_failure(error)?)
                            .map_err(encoding_failed)?,
                    )),
                }
            }
        }
    }
}
fn encoding_failed(_: ApiError) -> ApiError {
    ApiError::Backend("Media result encoding failed".into())
}

fn map_streaming_error(error: MediaError) -> ApiError {
    match error {
        MediaError::Api(api) => api,
        MediaError::InvalidInput(msg) => ApiError::Invalid(msg),
        MediaError::AdmissionFull(_) => ApiError::Capacity,
        MediaError::Unsupported(_) | MediaError::NotFound(_) => ApiError::Unavailable,
        MediaError::Io(msg) | MediaError::Corrupt(msg) | MediaError::Codec(msg) => {
            ApiError::Backend(msg)
        }
    }
}

#[derive(Debug)]
struct HttpFileUploadHandler {
    files: Arc<dyn FilePublish>,
}

#[derive(Debug)]
struct HttpFileUploadSink {
    sink: Box<dyn FilePublishSink>,
    output: FiniteResponseCapacity,
}

#[async_trait]
impl StreamingUploadSink for HttpFileUploadSink {
    async fn write_chunk(&mut self, chunk: &[u8]) -> rsi_api_protocol::Result<()> {
        self.sink
            .write_chunk(chunk)
            .await
            .map_err(map_streaming_error)
    }

    async fn finish(self: Box<Self>) -> rsi_api_protocol::Result<RetainedBytes> {
        let reference = self.sink.finish().await.map_err(map_streaming_error)?;
        self.output.encode(&reference).map_err(encoding_failed)
    }
}

#[async_trait]
impl StreamingUploadHandler for HttpFileUploadHandler {
    async fn begin(
        &self,
        _: ApiContext,
        metadata: StreamingUploadMetadata,
        output: FiniteResponseCapacity,
    ) -> rsi_api_protocol::Result<Box<dyn StreamingUploadSink>> {
        let options = FilePublishOptions {
            name: metadata.file_name,
            session_id: metadata.session_id,
        };
        let sink = self
            .files
            .begin_publish(options, metadata.content_length)
            .await
            .map_err(map_streaming_error)?;
        Ok(Box::new(HttpFileUploadSink { sink, output }))
    }
}

/// Owns the independent import, read, and verbatim file publication operation registrations.
#[derive(Debug)]
pub struct MediaApi {
    registrations: Vec<ApiRegistration>,
}
impl MediaApi {
    /// Registers domain-owned metadata and handlers against one Media service.
    pub fn register(
        registrar: &dyn ApiRegistrar,
        media: Arc<dyn Media>,
    ) -> rsi_api_protocol::Result<Self> {
        Self::register_with_files(registrar, media, None)
    }

    /// Registers domain-owned Media operations along with an optional verbatim file publisher.
    #[allow(clippy::needless_pass_by_value)]
    pub fn register_with_files(
        registrar: &dyn ApiRegistrar,
        media: Arc<dyn Media>,
        files: Option<Arc<dyn FilePublish>>,
    ) -> rsi_api_protocol::Result<Self> {
        let scratch = ByteBudget::default();
        let mut registrations = Vec::new();
        for operation in Operation::ALL {
            registrations.push(registrar.register(
                operation.spec(),
                Arc::new(Handler {
                    media: media.clone(),
                    files: files.clone(),
                    operation,
                    scratch: scratch.clone(),
                }),
            )?);
        }
        Ok(Self { registrations })
    }

    /// Constructs the chunked HTTP upload adapter for `POST /api/v2/media/publish-file`.
    #[must_use]
    pub fn streaming_upload_handler(
        files: Arc<dyn FilePublish>,
    ) -> Arc<dyn StreamingUploadHandler> {
        Arc::new(HttpFileUploadHandler { files })
    }

    /// Retires all Media operations and waits for admitted publication work to settle.
    pub async fn close(self) {
        futures_util::future::join_all(self.registrations.into_iter().map(ApiRegistration::close))
            .await;
    }
}

/// Generated descriptor for admission before using this interface.
pub fn protocol_descriptor() -> rsi_api_protocol::ProtocolDescriptor {
    rsi_api_protocol::wire_contract!()
}
