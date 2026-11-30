//! Domain-neutral streaming upload contract for bounded chunked HTTP uploads.

use crate::{ApiContext, FiniteResponseCapacity, Result, RetainedBytes};
use async_trait::async_trait;
use rsi_meta_contract::LocalContract;
use std::fmt;

/// Maximum verbatim upload payload bytes accepted by the streaming upload route (`32 MiB`).
pub const MAXIMUM_STREAMING_UPLOAD_BYTES: u64 = 32 * 1024 * 1024;
/// Chunk size used when streaming upload payloads to disk (`64 KiB`).
pub const STREAMING_UPLOAD_CHUNK_BYTES: usize = 64 * 1024;
/// Maximum concurrent active streaming uploads across one Host listener (`8`).
pub const HOST_STREAMING_UPLOAD_SLOTS: usize = 8;
/// Maximum concurrent active streaming uploads for one `credential_origin()` device (`2`).
pub const DEVICE_STREAMING_UPLOAD_SLOTS: usize = 2;

/// Validated request headers supplied to [`StreamingUploadHandler::begin`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StreamingUploadMetadata {
    /// Caller-supplied leaf filename before domain sanitization/validation.
    pub file_name: String,
    /// Optional associated Session identifier header (`X-Rsi-Session-Id`).
    pub session_id: Option<String>,
    /// Optional declared HTTP `Content-Length`.
    pub content_length: Option<u64>,
}

/// Active per-upload writer whose drop aborts and cleans up any uncommitted staging file.
#[async_trait]
pub trait StreamingUploadSink: fmt::Debug + Send + 'static {
    /// Appends a non-empty chunk of at most [`STREAMING_UPLOAD_CHUNK_BYTES`] bytes.
    async fn write_chunk(&mut self, chunk: &[u8]) -> Result<()>;
    /// Syncs, atomically publishes the staged object, and returns the encoded JSON reply.
    async fn finish(self: Box<Self>) -> Result<RetainedBytes>;
}

/// Domain-implemented handler backing `POST /api/v2/media/publish-file`.
#[async_trait]
pub trait StreamingUploadHandler: fmt::Debug + Send + Sync + 'static {
    /// Validates metadata and opens a private staging sink before body bytes are read.
    async fn begin(
        &self,
        context: ApiContext,
        metadata: StreamingUploadMetadata,
        output: FiniteResponseCapacity,
    ) -> Result<Box<dyn StreamingUploadSink>>;
}

/// Nominal Local contract for streaming verbatim file publication over HTTP.
#[derive(Debug)]
pub struct StreamingUploadContract;
impl LocalContract for StreamingUploadContract {
    const KEY: &'static str = "rsi.api.streaming-upload";
    type Service = dyn StreamingUploadHandler;
}
