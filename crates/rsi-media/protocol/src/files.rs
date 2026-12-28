use super::{MediaError, MediaId, Result};
use async_trait::async_trait;
use rsi_meta_contract::LocalContract;
use serde::{Deserialize, Serialize};
use std::{fmt, path::PathBuf};

/// Immutable verbatim file identity, independent of its storage location.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct FileRef {
    id: MediaId,
    name: String,
    bytes: u64,
}

impl<'de> Deserialize<'de> for FileRef {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            id: MediaId,
            name: String,
            bytes: u64,
        }
        let wire = Wire::deserialize(deserializer)?;
        Self::new(wire.id, wire.name, wire.bytes).map_err(serde::de::Error::custom)
    }
}

impl FileRef {
    /// Checks external metadata without granting access or verifying file bytes.
    pub fn new(id: MediaId, name: impl Into<String>, bytes: u64) -> Result<Self> {
        Self::from_upload(id, FilePublishOptions::new(name)?, bytes)
    }

    /// Completes a publication using its admitted portable leaf name.
    pub fn from_upload(id: MediaId, options: FilePublishOptions, bytes: u64) -> Result<Self> {
        rsi_counters::observe!(Budgets);
        if bytes > (1_u64 << 53) - 1 {
            return Err(MediaError::InvalidInput(
                "invalid verbatim file reference".into(),
            ));
        }
        Ok(Self {
            id,
            name: options.name,
            bytes,
        })
    }

    /// SHA-256 of the exact stored bytes.
    pub fn id(&self) -> &MediaId {
        &self.id
    }
    /// Portable display and stored leaf filename.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Exact byte count, including zero for an empty file.
    pub const fn bytes(&self) -> u64 {
        self.bytes
    }
}

fn checked_file_name(name: String) -> Result<String> {
    rsi_counters::observe!(Verification);
    rsi_counters::observe!(Budgets);
    if name.is_empty()
        || name.len() > 255
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|c| c <= '\u{1f}' || c == '\u{7f}' || "<>:\"/\\|?*".contains(c))
        || reserved_name(&name)
    {
        return Err(MediaError::InvalidInput(
            "invalid verbatim file reference".into(),
        ));
    }
    Ok(name)
}

fn reserved_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    ["CON", "PRN", "AUX", "NUL"]
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved))
        || stem.get(..3).is_some_and(|prefix| {
            prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT")
        }) && matches!(
            stem.get(3..),
            Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
        )
}

/// Maximum verbatim file attachment bytes accepted for publication (`32 MiB`).
pub const MAXIMUM_FILE_ATTACHMENT_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum aggregate bytes retained across `{data}/attachments/files/` (`2 GiB`).
pub const MAXIMUM_FILE_ATTACHMENT_STORE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Maximum distinct SHA-256 file objects retained in `{data}/attachments/files/` (`4,096`).
pub const MAXIMUM_FILE_ATTACHMENT_OBJECTS: usize = 4_096;

/// Metadata supplied when publishing a verbatim file attachment.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct FilePublishOptions {
    #[serde(deserialize_with = "deserialize_file_name")]
    name: String,
}

fn deserialize_file_name<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<String, D::Error> {
    checked_file_name(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
}

impl FilePublishOptions {
    /// Admits a portable leaf filename for display and storage.
    pub fn new(name: impl Into<String>) -> Result<Self> {
        Ok(Self {
            name: checked_file_name(name.into())?,
        })
    }

    /// The admitted leaf name.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Read-only access to already published immutable file attachments.
#[async_trait]
pub trait FileRead: fmt::Debug + Send + Sync + 'static {
    /// Verifies byte count and digest without retaining a complete file in memory.
    async fn verify(&self, reference: &FileRef) -> Result<()>;
    /// Resolves a provider-local path without I/O; it does not grant file access.
    fn local_path(&self, reference: &FileRef) -> Option<PathBuf>;
}

/// Incremental chunk sink for streaming verbatim file publication; drop unlinks staging state.
#[async_trait]
pub trait FilePublishSink: fmt::Debug + Send + 'static {
    /// Writes up to 64 KiB of file bytes and updates the incremental SHA-256 state.
    async fn write_chunk(&mut self, chunk: &[u8]) -> Result<()>;
    /// Syncs, atomically links the immutable object into `files/`, and returns [`FileRef`].
    async fn finish(self: Box<Self>) -> Result<FileRef>;
}

/// Publisher for immutable verbatim file attachments in `{data}/attachments/files/`.
#[async_trait]
pub trait FilePublish: fmt::Debug + Send + Sync + 'static {
    /// Opens a bounded streaming staging sink for one verbatim file upload.
    async fn begin_publish(
        &self,
        options: FilePublishOptions,
        declared_bytes: Option<u64>,
    ) -> Result<Box<dyn FilePublishSink>>;

    /// Convenience helper that streams an in-memory slice in 64 KiB chunks.
    async fn publish_bytes(&self, options: FilePublishOptions, bytes: &[u8]) -> Result<FileRef> {
        let mut sink = self
            .begin_publish(options, Some(bytes.len() as u64))
            .await?;
        for chunk in bytes.chunks(64 * 1024) {
            sink.write_chunk(chunk).await?;
        }
        sink.finish().await
    }
}

/// Nominal Local contract for verbatim file attachment reads.
#[derive(Debug)]
pub struct FileReadContract;
impl LocalContract for FileReadContract {
    const KEY: &'static str = "rsi.media.files.read";
    type Service = dyn FileRead;
}

/// Nominal Local contract for verbatim file attachment publication.
#[derive(Debug)]
pub struct FilePublishContract;
impl LocalContract for FilePublishContract {
    const KEY: &'static str = "rsi.media.files.publish";
    type Service = dyn FilePublish;
}
