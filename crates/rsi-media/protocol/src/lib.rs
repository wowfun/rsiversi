//! Runtime-independent durable Media contracts.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_meta_contract::LocalContract;
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, fmt, sync::Arc};
use thiserror::Error;

mod files;
pub use files::{
    FilePublish, FilePublishContract, FilePublishOptions, FilePublishSink, FileRead,
    FileReadContract, FileRef, MAXIMUM_FILE_ATTACHMENT_BYTES, MAXIMUM_FILE_ATTACHMENT_OBJECTS,
    MAXIMUM_FILE_ATTACHMENT_STORE_BYTES,
};

/// Maximum accepted source image bytes.
pub const MAXIMUM_IMAGE_INPUT_BYTES: usize = 256 * 1024 * 1024;
/// Maximum decoded pixels in one image.
pub const MAXIMUM_IMAGE_PIXELS: u64 = 100_000_000;
/// Maximum canonical image bytes referenced by Media or an AI request.
pub const MAXIMUM_IMAGE_DESCRIPTOR_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum audio bytes referenced by an AI request.
pub const MAXIMUM_AUDIO_DESCRIPTOR_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum one image dimension carried by a descriptor.
pub const MAXIMUM_IMAGE_DIMENSION: u32 = 65_535;

/// Media class whose durable bytes travel separately from semantic JSON.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    /// Still-image bytes with an `image/` MIME type.
    Image,
    /// Audio bytes with an `audio/` MIME type.
    Audio,
}

/// Locator-free durable identity and bounded metadata for one media body.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct MediaDescriptor {
    kind: MediaKind,
    mime_type: Arc<str>,
    byte_len: u64,
    sha256: MediaId,
    width: Option<u32>,
    height: Option<u32>,
    duration_ms: Option<u64>,
}

impl<'de> Deserialize<'de> for MediaDescriptor {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WireDescriptor<'a> {
            kind: MediaKind,
            #[serde(borrow)]
            mime_type: Cow<'a, str>,
            byte_len: u64,
            sha256: MediaId,
            width: Option<u32>,
            height: Option<u32>,
            duration_ms: Option<u64>,
        }

        let wire = WireDescriptor::deserialize(deserializer)?;
        let descriptor = Self {
            kind: wire.kind,
            mime_type: wire.mime_type.into(),
            byte_len: wire.byte_len,
            sha256: wire.sha256,
            width: wire.width,
            height: wire.height,
            duration_ms: wire.duration_ms,
        };
        descriptor
            .validate()
            .map(|()| descriptor)
            .map_err(serde::de::Error::custom)
    }
}

impl MediaDescriptor {
    /// Creates locator-free media identity from kind, MIME type, length, and SHA-256.
    pub fn new(
        kind: MediaKind,
        mime_type: impl Into<Arc<str>>,
        byte_len: u64,
        sha256: impl AsRef<str>,
    ) -> Result<Self> {
        let descriptor = Self {
            kind,
            mime_type: mime_type.into(),
            byte_len,
            sha256: MediaId::new(sha256)?,
            width: None,
            height: None,
            duration_ms: None,
        };
        descriptor.validate()?;
        Ok(descriptor)
    }

    /// Adds a bounded nonzero width and height to an image descriptor.
    pub fn with_image_dimensions(mut self, width: u32, height: u32) -> Result<Self> {
        if self.kind != MediaKind::Image {
            return Err(MediaError::InvalidInput(
                "dimensions are valid only for images".into(),
            ));
        }
        self.width = Some(width);
        self.height = Some(height);
        self.validate_metadata()?;
        Ok(self)
    }

    /// Adds a positive duration in milliseconds to an audio descriptor.
    pub fn with_audio_duration_ms(mut self, duration_ms: u64) -> Result<Self> {
        if self.kind != MediaKind::Audio {
            return Err(MediaError::InvalidInput(
                "duration is valid only for audio".into(),
            ));
        }
        self.duration_ms = Some(duration_ms);
        self.validate_metadata()?;
        Ok(self)
    }

    /// Returns the media class.
    pub const fn kind(&self) -> MediaKind {
        self.kind
    }

    /// Returns the validated MIME type.
    pub fn mime_type(&self) -> &str {
        &self.mime_type
    }

    /// Returns the exact durable byte length.
    pub const fn byte_len(&self) -> u64 {
        self.byte_len
    }

    /// Returns the lowercase SHA-256 identity.
    pub fn sha256(&self) -> &str {
        self.sha256.as_str()
    }

    /// Borrows the validated identity for object lookup.
    pub const fn id(&self) -> &MediaId {
        &self.sha256
    }

    /// Returns optional image dimensions.
    pub const fn dimensions(&self) -> Option<(u32, u32)> {
        match (self.width, self.height) {
            (Some(width), Some(height)) => Some((width, height)),
            _ => None,
        }
    }

    /// Returns the optional audio duration.
    pub const fn duration_ms(&self) -> Option<u64> {
        self.duration_ms
    }

    fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        let maximum = match self.kind {
            MediaKind::Image => MAXIMUM_IMAGE_DESCRIPTOR_BYTES,
            MediaKind::Audio => MAXIMUM_AUDIO_DESCRIPTOR_BYTES,
        };
        rsi_counters::observe!(Budgets);
        if self.byte_len == 0 || self.byte_len > maximum {
            return Err(MediaError::InvalidInput(format!(
                "media byte length must be within 1..={maximum}"
            )));
        }
        let prefix = match self.kind {
            MediaKind::Image => "image/",
            MediaKind::Audio => "audio/",
        };
        rsi_counters::observe!(Budgets);
        if self.mime_type.len() <= prefix.len()
            || self.mime_type.len() > 127
            || !self.mime_type.starts_with(prefix)
            || !self.mime_type[prefix.len()..].bytes().all(|byte| {
                byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || matches!(byte, b'.' | b'+' | b'-')
            })
        {
            return Err(MediaError::InvalidInput(format!(
                "media MIME type must be a bounded {prefix} value"
            )));
        }
        self.validate_metadata()
    }

    fn validate_metadata(&self) -> Result<()> {
        match self.kind {
            MediaKind::Image => {
                let invalid_dimensions = self.width.is_some() != self.height.is_some()
                    || self
                        .width
                        .zip(self.height)
                        .is_some_and(|(width, height)| !valid_dimensions(width, height));
                if self.duration_ms.is_some() || invalid_dimensions {
                    return Err(MediaError::InvalidInput(
                        "image metadata must contain optional bounded dimensions and no duration"
                            .into(),
                    ));
                }
            }
            MediaKind::Audio => {
                if self.width.is_some() || self.height.is_some() || self.duration_ms == Some(0) {
                    return Err(MediaError::InvalidInput(
                        "audio metadata may contain only a positive optional duration".into(),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Lowercase SHA-256 identity of canonical media bytes.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct MediaId(Arc<str>);

impl<'de> Deserialize<'de> for MediaId {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(transparent)]
        struct Wire<'a>(#[serde(borrow)] Cow<'a, str>);
        let value = Wire::deserialize(deserializer)?;
        Self::new(value.0).map_err(serde::de::Error::custom)
    }
}

impl MediaId {
    /// Computes the identity of the complete canonical payload.
    pub fn of_bytes(bytes: &[u8]) -> Self {
        Self::from_sha256(digest(bytes))
    }

    /// Encodes an already computed digest, including a completed streaming hash.
    pub fn from_sha256(digest: [u8; 32]) -> Self {
        Self(encoded_digest(digest))
    }

    /// Checks a complete canonical payload against this identity.
    pub fn matches_bytes(&self, bytes: &[u8]) -> bool {
        self.matches_sha256(digest(bytes))
    }

    /// Compares a completed digest without constructing another owned identity.
    pub fn matches_sha256(&self, digest: [u8; 32]) -> bool {
        let mut encoded = [0; 64];
        rsi_counters::observe!(Encoding, hex::encode_to_slice(digest, &mut encoded)).is_ok()
            && encoded == self.0.as_bytes()
    }

    /// Validates an exact lowercase SHA-256 string.
    pub fn new(value: impl AsRef<str>) -> Result<Self> {
        let value = value.as_ref();
        rsi_counters::observe!(Verification);
        if value.len() != 64
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(MediaError::InvalidInput(
                "MediaId must be a lowercase SHA-256 digest".into(),
            ));
        }
        Ok(Self(value.into()))
    }

    /// Borrows the exact digest.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn encoded_digest(digest: [u8; 32]) -> Arc<str> {
    let mut encoded = [0; 64];
    rsi_counters::observe!(Encoding, hex::encode_to_slice(digest, &mut encoded))
        .expect("exact hexadecimal length");
    std::str::from_utf8(&encoded)
        .expect("hexadecimal ASCII")
        .into()
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest as _, Sha256};
    rsi_counters::observe!(Hashing, Sha256::digest(bytes)).into()
}

impl fmt::Display for MediaId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Display metadata for one image occurrence, independent of its content identity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ImagePresentation {
    /// Publisher-selected display name with local path components removed.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "image_display_name"
    )]
    name: Option<String>,
    /// Oriented source dimensions before the publisher downscaled the raster.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_dimensions: Option<ImageDimensions>,
}

impl ImagePresentation {
    /// Returns the validated display name supplied for this occurrence.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }
}

fn image_display_name<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> std::result::Result<Option<String>, D::Error> {
    let name = Option::<String>::deserialize(de)?;
    if let Some(name) = &name {
        rsi_counters::observe!(Verification);
        rsi_counters::observe!(Budgets);
        let mut units = 0;
        if name.is_empty()
            || name.chars().any(|c| {
                units += c.len_utf16();
                units > 255 || c.is_ascii_control() || matches!(c, '/' | '\\')
            })
        {
            return Err(serde::de::Error::custom("invalid image display name"));
        }
    }
    Ok(name)
}

/// Positive source pixel dimensions supplied for display.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ImageDimensions {
    /// Width after orientation.
    pub width: std::num::NonZeroU32,
    /// Height after orientation.
    pub height: std::num::NonZeroU32,
}

/// Immutable canonical image reference.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct MediaRef {
    /// Content identity of final canonical bytes.
    id: MediaId,
    /// MIME type of the published encoded raster.
    mime: Arc<str>,
    /// Exact final byte length.
    bytes: u64,
    /// Decoded width in pixels.
    width: u32,
    /// Decoded height in pixels.
    height: u32,
}

impl<'de> Deserialize<'de> for MediaRef {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire<'a> {
            id: MediaId,
            #[serde(borrow)]
            mime: Cow<'a, str>,
            bytes: u64,
            width: u32,
            height: u32,
        }
        let wire = Wire::deserialize(deserializer)?;
        Self::new(wire.id, &wire.mime, wire.bytes, wire.width, wire.height)
            .map_err(serde::de::Error::custom)
    }
}

fn valid_dimensions(width: u32, height: u32) -> bool {
    rsi_counters::observe!(Budgets);
    width != 0
        && height != 0
        && width <= MAXIMUM_IMAGE_DIMENSION
        && height <= MAXIMUM_IMAGE_DIMENSION
        && u64::from(width) * u64::from(height) <= MAXIMUM_IMAGE_PIXELS
}

impl MediaRef {
    /// Admits image metadata. Reading the object still requires matching its contents.
    pub fn new(id: MediaId, mime: &str, bytes: u64, width: u32, height: u32) -> Result<Self> {
        rsi_counters::observe!(Verification);
        if !matches!(
            mime,
            "image/png" | "image/jpeg" | "image/webp" | "image/gif"
        ) {
            return Err(MediaError::InvalidInput(
                "unsupported published image MIME type".into(),
            ));
        }
        rsi_counters::observe!(Budgets);
        if bytes == 0 || bytes > MAXIMUM_IMAGE_DESCRIPTOR_BYTES {
            return Err(MediaError::InvalidInput(
                "MediaRef byte length is out of bounds".into(),
            ));
        }
        if !valid_dimensions(width, height) {
            return Err(MediaError::InvalidInput(
                "MediaRef dimensions are out of bounds".into(),
            ));
        }
        Ok(Self {
            id,
            mime: mime.into(),
            bytes,
            width,
            height,
        })
    }

    /// Content identity of the published bytes.
    pub fn id(&self) -> &MediaId {
        &self.id
    }
    /// MIME type of the published raster.
    pub fn mime(&self) -> &str {
        &self.mime
    }
    /// Exact encoded length in bytes.
    pub const fn bytes(&self) -> u64 {
        self.bytes
    }
    /// Decoded width in pixels.
    pub const fn width(&self) -> u32 {
        self.width
    }
    /// Decoded height in pixels.
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Projects the validated raster metadata for a model request.
    pub fn descriptor(&self) -> MediaDescriptor {
        MediaDescriptor {
            kind: MediaKind::Image,
            mime_type: self.mime.clone(),
            byte_len: self.bytes,
            sha256: self.id.clone(),
            width: Some(self.width),
            height: Some(self.height),
            duration_ms: None,
        }
    }
}

/// Canonical bytes paired with their immutable reference.
#[derive(Clone)]
pub struct StoredMedia {
    /// Validated immutable reference.
    pub reference: MediaRef,
    /// Exact canonical bytes.
    pub bytes: bytes::Bytes,
}

/// Durable bytes paired with their locator-free descriptor.
#[derive(Clone)]
pub struct MediaBody {
    /// Validated descriptor requested by the caller.
    pub descriptor: MediaDescriptor,
    /// Exact verified durable bytes.
    pub bytes: bytes::Bytes,
}

impl fmt::Debug for MediaBody {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MediaBody")
            .field("descriptor", &self.descriptor)
            .field("bytes", &format_args!("<{} bytes>", self.bytes.len()))
            .finish()
    }
}

impl fmt::Debug for StoredMedia {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StoredMedia")
            .field("reference", &self.reference)
            .field("bytes", &format_args!("<{} bytes>", self.bytes.len()))
            .finish()
    }
}

/// Closed Media failure taxonomy.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum MediaError {
    /// The backend or platform cannot supply a required capability before admission.
    #[error("media capability unsupported: {0}")]
    Unsupported(String),
    /// Common API failure, including uncertain publication outcomes.
    #[error(transparent)]
    Api(rsi_api_protocol::ApiError),
    /// Malformed or out-of-bounds caller input.
    #[error("invalid media input: {0}")]
    InvalidInput(String),
    /// Transient generation-local admission pressure; the same input may be retried.
    #[error("media admission is full: {0}")]
    AdmissionFull(String),
    /// Source raster decoding or canonical encoding failed.
    #[error("media codec failed: {0}")]
    Codec(String),
    /// Immutable object is absent.
    #[error("media object `{0}` was not found")]
    NotFound(MediaId),
    /// Durable object does not match its identity or metadata.
    #[error("media object is corrupt: {0}")]
    Corrupt(String),
    /// Backend I/O failed.
    #[error("media I/O failed: {0}")]
    Io(String),
}

/// Media result.
pub type Result<T> = std::result::Result<T, MediaError>;

/// Reads independently published encoded image objects.
#[async_trait]
pub trait MediaObjectReader: fmt::Debug + Send + Sync + 'static {
    /// Loads and verifies one immutable object.
    async fn get(&self, id: &MediaId) -> Result<StoredMedia>;
}

/// Optional read authority over an external publisher's image namespace.
#[derive(Debug)]
pub struct PublishedImagesContract;
impl LocalContract for PublishedImagesContract {
    const KEY: &'static str = "rsi.media.published-images.read";
    type Service = dyn MediaObjectReader;
}

/// Durable object backend for images imported by the Media service.
#[async_trait]
pub trait MediaBackend: MediaObjectReader {
    /// Idempotently publishes one complete canonical object.
    async fn put(&self, media: StoredMedia) -> Result<()>;
}

/// Nominal Local contract for [`MediaBackend`].
#[derive(Debug)]
pub struct MediaBackendContract;

impl LocalContract for MediaBackendContract {
    const KEY: &'static str = "rsi.media.backend";
    type Service = dyn MediaBackend;
}

/// Bounded image normalization and durable reference service.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ImageImportOptions {
    /// Caller-tightened bound on canonical PNG bytes, enforced before publication.
    pub maximum_output_bytes: u64,
    /// If supplied, must match the decoder's actual source raster format.
    pub source_mime: Option<String>,
}

impl Default for ImageImportOptions {
    fn default() -> Self {
        Self {
            maximum_output_bytes: MAXIMUM_IMAGE_DESCRIPTOR_BYTES,
            source_mime: None,
        }
    }
}

impl ImageImportOptions {
    /// Validates import limits and bounded raster MIME declarations.
    pub fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        rsi_counters::observe!(Budgets);
        if self.maximum_output_bytes == 0
            || self.maximum_output_bytes > MAXIMUM_IMAGE_DESCRIPTOR_BYTES
        {
            return Err(MediaError::InvalidInput(
                "canonical image limit is out of bounds".into(),
            ));
        }
        if self.source_mime.as_ref().is_some_and(|mime| {
            !matches!(
                mime.as_str(),
                "image/png"
                    | "image/jpeg"
                    | "image/gif"
                    | "image/webp"
                    | "image/bmp"
                    | "image/tiff"
                    | "image/x-icon"
                    | "image/avif"
            )
        }) {
            return Err(MediaError::InvalidInput(
                "unsupported source image MIME".into(),
            ));
        }
        Ok(())
    }
}

/// Bounded image normalization and durable reference service.
#[async_trait]
pub trait Media: fmt::Debug + Send + Sync + 'static {
    /// Decodes, canonicalizes, and durably publishes one raster image.
    async fn import_image(&self, source: bytes::Bytes) -> Result<MediaRef> {
        self.import_image_with_options(source, ImageImportOptions::default())
            .await
    }
    /// Applies caller-tightened limits and checks declared MIME before durable publication.
    async fn import_image_with_options(
        &self,
        source: bytes::Bytes,
        options: ImageImportOptions,
    ) -> Result<MediaRef>;
    /// Loads canonical bytes for one exact reference.
    async fn read(&self, reference: &MediaRef) -> Result<StoredMedia>;
}

/// Point-of-use durable media read service used by capability plugins.
#[async_trait]
pub trait MediaRead: fmt::Debug + Send + Sync + 'static {
    /// Reads and verifies one exact locator-free descriptor.
    async fn read_descriptor(&self, descriptor: &MediaDescriptor) -> Result<MediaBody>;
}

/// Nominal Local contract for [`Media`].
#[derive(Debug)]
pub struct MediaContract;

impl LocalContract for MediaContract {
    const KEY: &'static str = "rsi.media";
    type Service = dyn Media;
}

/// Nominal Local contract for point-of-use durable reads.
#[derive(Debug)]
pub struct MediaReadContract;

impl LocalContract for MediaReadContract {
    const KEY: &'static str = "rsi.media.read";
    type Service = dyn MediaRead;
}
