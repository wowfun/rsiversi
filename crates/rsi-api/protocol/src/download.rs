//! HTTP byte source with domain-owned object and revocation checks.

use crate::{CallOrigin, Result};
use async_trait::async_trait;
use rsi_meta_contract::LocalContract;
use std::fmt;

/// Opened byte source. Dropping it releases its object and cancels pending I/O.
#[async_trait]
pub trait StreamingDownload: fmt::Debug + Send + 'static {
    /// Number of bytes at admission.
    fn length(&self) -> u64;
    /// Stable opaque version, suitable for quoting as a strong entity tag.
    fn version(&self) -> &str;
    /// Inert media type selected by the domain.
    fn mime(&self) -> &'static str;
    /// Return the exact requested window or fail if the source changed or retired.
    async fn read(&mut self, offset: u64, length: usize) -> Result<Box<[u8]>>;
}

/// Domain endpoint for one authenticated download.
#[async_trait]
pub trait StreamingDownloadHandler: fmt::Debug + Send + Sync + 'static {
    /// Resolve a selector before the transport sends any metadata.
    async fn open(&self, origin: CallOrigin, selector: &str) -> Result<Box<dyn StreamingDownload>>;
}

/// Optional listener service for authenticated Session file responses.
#[derive(Debug)]
pub struct StreamingDownloadContract;
impl LocalContract for StreamingDownloadContract {
    const KEY: &'static str = "rsi.api.streaming-download";
    type Service = dyn StreamingDownloadHandler;
}
