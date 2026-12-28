//! Bounded image normalization and durable Media plugin.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use image::codecs::png::PngEncoder;
use image::{ColorType, ImageDecoder, ImageEncoder, ImageFormat, ImageReader};
use rsi_media_protocol::{
    ImageImportOptions, MAXIMUM_IMAGE_DIMENSION, MAXIMUM_IMAGE_INPUT_BYTES, MAXIMUM_IMAGE_PIXELS,
    Media, MediaBackend, MediaBackendContract, MediaBody, MediaContract, MediaDescriptor,
    MediaError, MediaId, MediaKind, MediaRead, MediaReadContract, MediaRef, Result, StoredMedia,
};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use serde::{Deserialize, Serialize};
use std::io::{self, Cursor, Write};
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Absolute number of codec imports admitted concurrently by one Media generation.
pub const MAXIMUM_CONCURRENT_MEDIA_IMPORTS: usize = 32;
/// Absolute encoded-source bytes retained by one Media generation.
pub const MAXIMUM_INFLIGHT_SOURCE_BYTES: usize = MAXIMUM_IMAGE_INPUT_BYTES;
/// Absolute source-visible codec working bytes retained by one Media generation.
pub const MAXIMUM_INFLIGHT_DECODE_BYTES: usize = 1_600_000_000;
/// Conservative encoded-source plus normalization working-set ceiling.
pub const MAXIMUM_VISIBLE_MEDIA_IMPORT_BYTES: usize =
    MAXIMUM_INFLIGHT_SOURCE_BYTES + MAXIMUM_INFLIGHT_DECODE_BYTES;

/// Configuration accepted by [`MediaFactory`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaConfig {
    /// Maximum accepted encoded source bytes.
    #[serde(default = "default_maximum_input_bytes")]
    pub maximum_input_bytes: usize,
    /// Maximum decoded pixels.
    #[serde(default = "default_maximum_pixels")]
    pub maximum_pixels: u64,
    /// Maximum codec imports executing concurrently in this generation.
    #[serde(default = "default_maximum_concurrent_imports")]
    pub maximum_concurrent_imports: usize,
    /// Maximum encoded source bytes retained across admitted and waiting imports.
    #[serde(default = "default_maximum_inflight_source_bytes")]
    pub maximum_inflight_source_bytes: usize,
    /// Maximum probed source-visible decode bytes executing concurrently.
    #[serde(default = "default_maximum_inflight_decode_bytes")]
    pub maximum_inflight_decode_bytes: usize,
}

const fn default_maximum_input_bytes() -> usize {
    MAXIMUM_IMAGE_INPUT_BYTES
}

const fn default_maximum_pixels() -> u64 {
    MAXIMUM_IMAGE_PIXELS
}

const fn default_maximum_concurrent_imports() -> usize {
    2
}

const fn default_maximum_inflight_source_bytes() -> usize {
    MAXIMUM_INFLIGHT_SOURCE_BYTES
}

const fn default_maximum_inflight_decode_bytes() -> usize {
    MAXIMUM_INFLIGHT_DECODE_BYTES
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self {
            maximum_input_bytes: default_maximum_input_bytes(),
            maximum_pixels: default_maximum_pixels(),
            maximum_concurrent_imports: default_maximum_concurrent_imports(),
            maximum_inflight_source_bytes: default_maximum_inflight_source_bytes(),
            maximum_inflight_decode_bytes: default_maximum_inflight_decode_bytes(),
        }
    }
}

impl MediaConfig {
    fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        rsi_counters::observe!(Budgets);
        if self.maximum_input_bytes == 0 || self.maximum_input_bytes > MAXIMUM_IMAGE_INPUT_BYTES {
            return Err(MediaError::InvalidInput(format!(
                "maximum_input_bytes must be within 1..={MAXIMUM_IMAGE_INPUT_BYTES}"
            )));
        }
        if self.maximum_pixels == 0 || self.maximum_pixels > MAXIMUM_IMAGE_PIXELS {
            return Err(MediaError::InvalidInput(format!(
                "maximum_pixels must be within 1..={MAXIMUM_IMAGE_PIXELS}"
            )));
        }
        if self.maximum_concurrent_imports == 0
            || self.maximum_concurrent_imports > MAXIMUM_CONCURRENT_MEDIA_IMPORTS
        {
            return Err(MediaError::InvalidInput(format!(
                "maximum_concurrent_imports must be within 1..={MAXIMUM_CONCURRENT_MEDIA_IMPORTS}"
            )));
        }
        if self.maximum_inflight_source_bytes == 0
            || self.maximum_inflight_source_bytes > MAXIMUM_INFLIGHT_SOURCE_BYTES
        {
            return Err(MediaError::InvalidInput(format!(
                "maximum_inflight_source_bytes must be within 1..={MAXIMUM_INFLIGHT_SOURCE_BYTES}"
            )));
        }
        if self.maximum_input_bytes > self.maximum_inflight_source_bytes {
            return Err(MediaError::InvalidInput(
                "maximum_input_bytes must not exceed maximum_inflight_source_bytes".into(),
            ));
        }
        if self.maximum_inflight_decode_bytes == 0
            || self.maximum_inflight_decode_bytes > MAXIMUM_INFLIGHT_DECODE_BYTES
        {
            return Err(MediaError::InvalidInput(format!(
                "maximum_inflight_decode_bytes must be within 1..={MAXIMUM_INFLIGHT_DECODE_BYTES}"
            )));
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Service {
    context: rsi_meta::Context,
    config: MediaConfig,
    backend: Arc<dyn MediaBackend>,
    import_admission: Arc<Semaphore>,
    source_admission: Arc<Semaphore>,
    decode_admission: Arc<Semaphore>,
}

impl Service {
    async fn get(&self, id: &MediaId) -> Result<StoredMedia> {
        match self.backend.get(id).await {
            Err(error @ MediaError::NotFound(_)) => {
                match self
                    .context
                    .lookup_local::<rsi_media_protocol::PublishedImagesContract>()
                {
                    Some(publisher) => publisher.get(id).await,
                    None => Err(error),
                }
            }
            result => result,
        }
    }
}

#[async_trait]
impl Media for Service {
    async fn import_image_with_options(
        &self,
        source: bytes::Bytes,
        options: ImageImportOptions,
    ) -> Result<MediaRef> {
        options.validate()?;
        rsi_counters::observe!(Budgets);
        if source.is_empty() || source.len() > self.config.maximum_input_bytes {
            return Err(MediaError::InvalidInput(format!(
                "source image length must be within 1..={} bytes",
                self.config.maximum_input_bytes
            )));
        }
        let source_permits = u32::try_from(source.len()).expect("bounded encoded source");
        rsi_counters::observe!(Budgets);
        let source_permit = Arc::clone(&self.source_admission)
            .try_acquire_many_owned(source_permits)
            .map_err(|_| MediaError::AdmissionFull("source-byte gate is saturated".into()))?;
        rsi_counters::observe!(Budgets);
        let permit = Arc::clone(&self.import_admission)
            .acquire_owned()
            .await
            .expect("the import gate remains open");
        let stored = decode_import(
            source,
            options,
            &self.config,
            &self.decode_admission,
            [permit, source_permit],
        )
        .await?;
        let reference = stored.reference.clone();
        self.backend.put(stored).await?;
        Ok(reference)
    }

    async fn read(&self, reference: &MediaRef) -> Result<StoredMedia> {
        reference.validate()?;
        let stored = self.get(&reference.id).await?;
        rsi_counters::observe!(Verification);
        if stored.reference != *reference {
            return Err(MediaError::Corrupt(
                "stored metadata does not match requested reference".into(),
            ));
        }
        Ok(stored)
    }
}

#[async_trait]
impl MediaRead for Service {
    async fn read_descriptor(&self, descriptor: &MediaDescriptor) -> Result<MediaBody> {
        if descriptor.kind() != MediaKind::Image {
            return Err(MediaError::InvalidInput(
                "the current durable Media service supports image descriptors only".into(),
            ));
        }
        let stored = self.get(descriptor.id()).await?;
        rsi_counters::observe!(Verification);
        let dimensions_match = descriptor.dimensions().is_none_or(|(width, height)| {
            stored.reference.width == width && stored.reference.height == height
        });
        if descriptor.mime_type() != stored.reference.mime
            || descriptor.byte_len() != stored.reference.bytes
            || !dimensions_match
        {
            return Err(MediaError::Corrupt(
                "stored media metadata does not match the requested descriptor".into(),
            ));
        }
        Ok(MediaBody {
            descriptor: descriptor.clone(),
            bytes: stored.bytes,
        })
    }
}

/// Ordinary plugin factory for the Media normalization service.
#[derive(Clone, Debug, Default)]
pub struct MediaFactory;

#[async_trait]
impl PluginFactory for MediaFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config = if desired.is_null() {
            MediaConfig::default()
        } else {
            rsi_counters::observe!(Serialization, MediaConfig::deserialize(desired))
                .map_err(|error| MetaError::InvalidInput(error.to_string()))?
        };
        config
            .validate()
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        Ok(PreparedActivation::with_state(
            rsi_counters::observe!(Serialization, serde_json::to_value(&config))
                .map_err(|error| MetaError::InvalidInput(error.to_string()))?,
            config,
            std::mem::size_of::<MediaConfig>(),
        )
        .requiring_local::<MediaBackendContract>())
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config = plan.take_state::<MediaConfig>()?;
        let maximum_concurrent_imports = config.maximum_concurrent_imports;
        let maximum_inflight_source_bytes = config.maximum_inflight_source_bytes;
        let maximum_inflight_decode_bytes = config.maximum_inflight_decode_bytes;
        let service = Arc::new(Service {
            context: plan.context().clone(),
            config,
            backend: plan.local::<MediaBackendContract>()?,
            import_admission: Arc::new(Semaphore::new(maximum_concurrent_imports)),
            source_admission: Arc::new(Semaphore::new(maximum_inflight_source_bytes)),
            decode_admission: Arc::new(Semaphore::new(maximum_inflight_decode_bytes)),
        });
        let media: Arc<dyn Media> = service.clone();
        let read: Arc<dyn MediaRead> = service;
        let media_supply = plan.context().provide_local::<MediaContract>(media)?;
        let read_supply = match plan.context().provide_local::<MediaReadContract>(read) {
            Ok(supply) => supply,
            Err(error) => {
                drop(media_supply);
                return Err(error);
            }
        };
        plan.defer(
            "withdraw Media services",
            Box::new(move || {
                Box::pin(async move {
                    drop(read_supply);
                    drop(media_supply);
                    Ok(())
                })
            }),
        )
    }
}

/// Normalizes bounded transient evidence without publishing any Media reference.
/// The caller owns persistence and lifetime of the returned canonical PNG bytes.
pub fn normalize_artifact_png(
    source: &[u8],
    maximum_pixels: u64,
    maximum_output_bytes: u64,
) -> Result<Vec<u8>> {
    rsi_counters::observe!(Budgets);
    if source.is_empty()
        || source.len() > 4 * 1024 * 1024
        || maximum_pixels == 0
        || maximum_pixels > 1280 * 720
        || maximum_output_bytes == 0
        || maximum_output_bytes > 512 * 1024
    {
        return Err(MediaError::InvalidInput(
            "transient screenshot exceeds bounds".into(),
        ));
    }
    let (decoder, _, _) = probe_image(source, maximum_pixels, Some("image/png"))?;
    canonical_png(decoder, maximum_output_bytes).map(|(bytes, _, _)| bytes)
}

enum Decode {
    Ready(StoredMedia),
    Waiting {
        source: bytes::Bytes,
        format: ImageFormat,
        weight: u32,
        permits: [OwnedSemaphorePermit; 2],
    },
}

async fn decode_import(
    source: bytes::Bytes,
    options: ImageImportOptions,
    config: &MediaConfig,
    admission: &Arc<Semaphore>,
    permits: [OwnedSemaphorePermit; 2],
) -> Result<StoredMedia> {
    let gate = Arc::clone(admission);
    let maximum_pixels = config.maximum_pixels;
    let ceiling = config.maximum_inflight_decode_bytes;
    let limit = options.maximum_output_bytes;
    let initial = tokio::task::spawn_blocking(move || {
        let (decoder, format, pixels) =
            probe_image(&source, maximum_pixels, options.source_mime.as_deref())?;
        let weight = decode_weight(decoder.total_bytes(), pixels, ceiling)?;
        rsi_counters::observe!(Budgets);
        if let Ok(_decode) = gate.try_acquire_many(weight) {
            let _permits = permits;
            return normalize(decoder, limit).map(Decode::Ready);
        }
        // The decoder is thread-local. Keep the admitted source and format across the wait.
        drop(decoder);
        Ok(Decode::Waiting {
            source,
            format,
            weight,
            permits,
        })
    })
    .await
    .map_err(|error| codec_task_error(&error))??;
    match initial {
        Decode::Ready(media) => Ok(media),
        Decode::Waiting {
            source,
            format,
            weight,
            permits,
        } => {
            rsi_counters::observe!(Budgets);
            let decode = Arc::clone(admission)
                .acquire_many_owned(weight)
                .await
                .expect("the decode gate remains open");
            tokio::task::spawn_blocking(move || {
                let _held = (permits, decode);
                let decoder = open_decoder(&source, format)?;
                normalize(decoder, limit)
            })
            .await
            .map_err(|error| codec_task_error(&error))?
        }
    }
}

fn codec_task_error(error: &tokio::task::JoinError) -> MediaError {
    MediaError::Codec(format!("codec task failed: {error}"))
}

fn normalize(decoder: impl ImageDecoder, limit: u64) -> Result<StoredMedia> {
    let (bytes, width, height) = canonical_png(decoder, limit)?;
    let reference = MediaRef {
        id: MediaId::of_bytes(&bytes),
        mime: "image/png".into(),
        bytes: bytes.len() as u64,
        width,
        height,
    };
    Ok(StoredMedia {
        reference,
        bytes: bytes.into(),
    })
}

fn canonical_png(
    mut decoder: impl ImageDecoder,
    maximum_output_bytes: u64,
) -> Result<(Vec<u8>, u32, u32)> {
    let orientation = decoder
        .orientation()
        .map_err(|error| MediaError::Codec(error.to_string()))?;
    let mut image = image::DynamicImage::from_decoder(decoder)
        .map_err(|error| MediaError::Codec(error.to_string()))?;
    image.apply_orientation(orientation);
    let image = image.into_rgba8();
    let (width, height) = image.dimensions();
    let maximum_bytes = usize::try_from(maximum_output_bytes).expect("bounded canonical image");
    let mut output = BoundedWriter::new(maximum_bytes);
    rsi_counters::observe!(Encoding);
    if let Err(error) = PngEncoder::new(&mut output).write_image(
        image.as_raw(),
        width,
        height,
        ColorType::Rgba8.into(),
    ) {
        if output.exceeded() {
            return Err(MediaError::InvalidInput(
                "canonical image bytes are out of bounds".into(),
            ));
        }
        return Err(MediaError::Codec(error.to_string()));
    }
    Ok((output.into_inner(), width, height))
}

fn open_decoder(source: &[u8], format: ImageFormat) -> Result<impl ImageDecoder + '_> {
    rsi_counters::observe!(Encoding);
    ImageReader::with_format(Cursor::new(source), format)
        .into_decoder()
        .map_err(|error| MediaError::Codec(error.to_string()))
}

fn probe_image<'a>(
    source: &'a [u8],
    maximum_pixels: u64,
    source_mime: Option<&str>,
) -> Result<(impl ImageDecoder + use<'a>, ImageFormat, u64)> {
    rsi_counters::observe!(Verification);
    let format = image::guess_format(source);
    if source_mime.is_some_and(|mime| {
        format
            .as_ref()
            .ok()
            .is_none_or(|fmt| fmt.to_mime_type() != mime)
    }) {
        return Err(MediaError::InvalidInput(
            "source image MIME differs from decoded format".into(),
        ));
    }
    let format = format.map_err(|error| MediaError::Codec(error.to_string()))?;
    let decoder = open_decoder(source, format)?;
    let (width, height) = decoder.dimensions();
    rsi_counters::observe!(Budgets);
    let pixels = u64::from(width) * u64::from(height);
    if width > MAXIMUM_IMAGE_DIMENSION || height > MAXIMUM_IMAGE_DIMENSION {
        return Err(MediaError::InvalidInput(
            "MediaRef dimensions are out of bounds".into(),
        ));
    }
    if pixels == 0 || pixels > maximum_pixels {
        return Err(MediaError::InvalidInput(format!(
            "decoded image exceeds the {maximum_pixels}-pixel limit"
        )));
    }
    Ok((decoder, format, pixels))
}

fn decode_weight(decoded_bytes: u64, pixels: u64, ceiling: usize) -> Result<u32> {
    rsi_counters::observe!(Budgets);
    // The pixel count is admitted. Saturation of a codec-reported size always exceeds the gate.
    let working = decoded_bytes.saturating_add(decoded_bytes.max(4 * pixels));
    if working > ceiling as u64 {
        return Err(MediaError::InvalidInput(format!(
            "decode working set exceeds the configured {ceiling}-byte admission ceiling"
        )));
    }
    Ok(u32::try_from(working).expect("bounded codec working set"))
}

#[derive(Debug)]
struct BoundedWriter {
    bytes: Vec<u8>,
    maximum_bytes: usize,
    exceeded: bool,
}

impl BoundedWriter {
    fn new(maximum_bytes: usize) -> Self {
        Self {
            bytes: Vec::new(),
            maximum_bytes,
            exceeded: false,
        }
    }

    const fn exceeded(&self) -> bool {
        self.exceeded
    }

    fn into_inner(self) -> Vec<u8> {
        self.bytes
    }
}

impl Write for BoundedWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        rsi_counters::observe!(Budgets);
        let remaining = self.maximum_bytes - self.bytes.len();
        if buffer.len() > remaining {
            self.exceeded = true;
            return Err(io::Error::other(
                "bounded media writer reached its byte limit",
            ));
        }
        self.bytes.extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BoundedWriter, MAXIMUM_INFLIGHT_DECODE_BYTES, MAXIMUM_VISIBLE_MEDIA_IMPORT_BYTES,
        decode_weight,
    };
    use std::io::Write as _;

    #[test]
    fn bounded_writer_rejects_a_chunk_before_growing_past_its_limit() {
        let mut output = BoundedWriter::new(4);
        output.write_all(b"abc").unwrap();
        assert!(output.write_all(b"de").is_err());
        assert!(output.exceeded());
        assert_eq!(output.into_inner(), b"abc");
    }

    #[test]
    fn contended_decode_yields_the_worker_and_retains_permits_until_cancel_or_finish() {
        tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .unwrap()
            .block_on(async {
                use std::{future::poll_fn, io::Cursor, sync::Arc, task::Poll};
                use tokio::sync::Semaphore;
                let mut png = Cursor::new(Vec::new());
                image::RgbaImage::new(1, 1)
                    .write_to(&mut png, image::ImageFormat::Png)
                    .unwrap();
                let source = bytes::Bytes::from(png.into_inner());
                let budget = Arc::new(Semaphore::new(8));
                let calls = Arc::new(Semaphore::new(1));
                let inputs = Arc::new(Semaphore::new(source.len()));
                let config = super::MediaConfig::default();
                for cancel in [true, false] {
                    let held = budget.acquire_many(8).await.unwrap();
                    let count = Arc::clone(&calls).try_acquire_owned().unwrap();
                    let bytes = Arc::clone(&inputs)
                        .try_acquire_many_owned(u32::try_from(source.len()).unwrap())
                        .unwrap();
                    let mut import = Box::pin(super::decode_import(
                        source.clone(),
                        super::ImageImportOptions::default(),
                        &config,
                        &budget,
                        [count, bytes],
                    ));
                    poll_fn(|cx| {
                        assert!(import.as_mut().poll(cx).is_pending());
                        Poll::Ready(())
                    })
                    .await;
                    // The only codec worker can run another job despite the full decode gate.
                    tokio::task::spawn_blocking(|| ()).await.unwrap();
                    poll_fn(|cx| {
                        assert!(import.as_mut().poll(cx).is_pending());
                        Poll::Ready(())
                    })
                    .await;
                    assert_eq!(calls.available_permits(), 0);
                    assert_eq!(inputs.available_permits(), 0);
                    if cancel {
                        drop(import);
                        drop(held);
                    } else {
                        drop(held);
                        let stored = import.await.unwrap();
                        assert!(stored.reference.id.matches_bytes(&stored.bytes));
                        assert_eq!(
                            stored.bytes,
                            super::normalize_artifact_png(&source, 1, 1024).unwrap()
                        );
                    }
                    assert_eq!(budget.available_permits(), 8);
                    assert_eq!(calls.available_permits(), 1);
                    assert_eq!(inputs.available_permits(), source.len());
                }
            });
    }

    #[test]
    fn weighted_decode_admission_accepts_the_exact_current_codec_ceiling() {
        assert_eq!(
            decode_weight(800_000_000, 100_000_000, MAXIMUM_INFLIGHT_DECODE_BYTES).unwrap()
                as usize,
            MAXIMUM_INFLIGHT_DECODE_BYTES
        );
        assert!(decode_weight(800_000_001, 100_000_000, MAXIMUM_INFLIGHT_DECODE_BYTES).is_err());
        assert!(decode_weight(u64::MAX, 1, MAXIMUM_INFLIGHT_DECODE_BYTES).is_err());
        assert_eq!(decode_weight(2, 2, 10).unwrap(), 10);
        assert!(decode_weight(2, 2, 9).is_err());
        assert_eq!(MAXIMUM_VISIBLE_MEDIA_IMPORT_BYTES, 1_868_435_456);
    }
}
