use crate::wire::{Failure, Operation, validate_body};
use async_trait::async_trait;
use rsi_api_protocol::{ApiClient, ApiError, ApiOutput, RetainedBytes};
use rsi_media_protocol::{
    FilePublish, FilePublishOptions, FilePublishSink, FileRef, MAXIMUM_FILE_ATTACHMENT_BYTES,
    Media, MediaError, MediaRef, StoredMedia,
};
use std::sync::Arc;

/// Canonical Media proxy retaining received byte ownership.
#[derive(Debug)]
pub struct MediaClient {
    api: Arc<dyn ApiClient>,
}
impl MediaClient {
    /// Creates a typed proxy; availability is resolved when each operation is called.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self { api }
    }
}
#[async_trait]
impl Media for MediaClient {
    async fn import_image_with_options(
        &self,
        source: bytes::Bytes,
        options: rsi_media_protocol::ImageImportOptions,
    ) -> rsi_media_protocol::Result<MediaRef> {
        let spec = Operation::Import.spec();
        let input =
            crate::wire::import_frame(&self.api.input_budget(spec.class), &source, &options)?;
        drop(source);
        match self.api.call(&spec, input).await {
            Ok(ApiOutput::Reply(message)) if message.binary.is_none() => {
                let reference: MediaRef = serde_json::from_slice(message.json.as_bytes())
                    .map_err(|_| MediaError::Api(ApiError::OutcomeUnknown))?;
                if reference.bytes > options.maximum_output_bytes {
                    return Err(MediaError::Api(ApiError::OutcomeUnknown));
                }
                Ok(reference)
            }
            Ok(_) => Err(MediaError::Api(ApiError::OutcomeUnknown)),
            Err(ApiError::Domain(bytes)) => Err(failure(&bytes, true)?),
            Err(error) => Err(MediaError::Api(error)),
        }
    }
    async fn read(&self, reference: &MediaRef) -> rsi_media_protocol::Result<StoredMedia> {
        reference.validate()?;
        let spec = Operation::Read.spec();
        let input = self
            .api
            .input_budget(spec.class)
            .encode(reference, spec.maximum_request_bytes)
            .map_err(MediaError::Api)?;
        let message = match self.api.call(&spec, input).await {
            Ok(ApiOutput::Reply(message)) => message,
            Ok(ApiOutput::Stream(_)) => return Err(malformed()),
            Err(ApiError::Domain(bytes)) => {
                let error = failure(&bytes, false)?;
                if matches!(&error, MediaError::NotFound(id) if *id != reference.id) {
                    return Err(malformed());
                }
                return Err(error);
            }
            Err(error) => return Err(MediaError::Api(error)),
        };
        let stored = StoredMedia {
            reference: serde_json::from_slice(message.json.as_bytes()).map_err(|_| malformed())?,
            bytes: message.binary.ok_or_else(malformed)?.into_bytes(),
        };
        validate_body(reference, &stored).map_err(|_| malformed())?;
        Ok(stored)
    }
}

#[derive(Debug)]
struct BufferedClientFileSink {
    api: Arc<dyn ApiClient>,
    options: FilePublishOptions,
    declared: Option<u64>,
    buffer: Vec<u8>,
}

#[async_trait]
impl FilePublishSink for BufferedClientFileSink {
    async fn write_chunk(&mut self, chunk: &[u8]) -> rsi_media_protocol::Result<()> {
        let next = self
            .buffer
            .len()
            .checked_add(chunk.len())
            .ok_or_else(|| MediaError::InvalidInput("file length overflow".into()))?;
        if (next as u64) > MAXIMUM_FILE_ATTACHMENT_BYTES {
            return Err(MediaError::InvalidInput(
                "verbatim file exceeds 32 MiB maximum".into(),
            ));
        }
        if self.declared.is_some_and(|d| (next as u64) > d) {
            return Err(MediaError::InvalidInput(
                "verbatim file exceeds declared length".into(),
            ));
        }
        self.buffer.extend_from_slice(chunk);
        Ok(())
    }

    async fn finish(self: Box<Self>) -> rsi_media_protocol::Result<FileRef> {
        if self
            .declared
            .is_some_and(|d| d != self.buffer.len() as u64)
        {
            return Err(MediaError::InvalidInput(
                "incomplete verbatim file upload".into(),
            ));
        }
        MediaClient { api: self.api }
            .publish_bytes(self.options, &self.buffer)
            .await
    }
}

#[async_trait]
impl FilePublish for MediaClient {
    async fn begin_publish(
        &self,
        options: FilePublishOptions,
        declared_bytes: Option<u64>,
    ) -> rsi_media_protocol::Result<Box<dyn FilePublishSink>> {
        options.validate()?;
        if declared_bytes.is_some_and(|d| d > MAXIMUM_FILE_ATTACHMENT_BYTES) {
            return Err(MediaError::InvalidInput(
                "verbatim file exceeds 32 MiB maximum".into(),
            ));
        }
        Ok(Box::new(BufferedClientFileSink {
            api: self.api.clone(),
            options,
            declared: declared_bytes,
            buffer: Vec::new(),
        }))
    }

    async fn publish_bytes(
        &self,
        options: FilePublishOptions,
        bytes: &[u8],
    ) -> rsi_media_protocol::Result<FileRef> {
        let spec = Operation::PublishFile.spec();
        let input = crate::wire::publish_file_frame(
            &self.api.input_budget(spec.class),
            bytes,
            &options,
        )?;
        match self.api.call(&spec, input).await {
            Ok(ApiOutput::Reply(message)) if message.binary.is_none() => {
                let reference: FileRef = serde_json::from_slice(message.json.as_bytes())
                    .map_err(|_| MediaError::Api(ApiError::OutcomeUnknown))?;
                if reference.bytes() != bytes.len() as u64 || reference.name() != options.name {
                    return Err(MediaError::Api(ApiError::OutcomeUnknown));
                }
                Ok(reference)
            }
            Ok(_) => Err(MediaError::Api(ApiError::OutcomeUnknown)),
            Err(ApiError::Domain(payload)) => Err(failure(&payload, true)?),
            Err(error) => Err(MediaError::Api(error)),
        }
    }
}
fn malformed() -> MediaError {
    MediaError::Api(ApiError::Invalid("invalid remote Media body".into()))
}
fn failure(bytes: &RetainedBytes, mutation: bool) -> rsi_media_protocol::Result<MediaError> {
    let failure: Failure = serde_json::from_slice(bytes.as_bytes()).map_err(|_| {
        if mutation {
            MediaError::Api(ApiError::OutcomeUnknown)
        } else {
            malformed()
        }
    })?;
    Ok(failure.into_error())
}
