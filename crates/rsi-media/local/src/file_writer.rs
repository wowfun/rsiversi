//! Streaming verbatim file publisher into `{data}/attachments/files/<shard>/<sha256>/<name>`.

use async_trait::async_trait;
use rsi_files_native_fs as native;
use rsi_media_protocol::{
    FilePublish, FilePublishContract, FilePublishOptions, FilePublishSink, FileRef,
    MAXIMUM_FILE_ATTACHMENT_BYTES, MAXIMUM_FILE_ATTACHMENT_OBJECTS,
    MAXIMUM_FILE_ATTACHMENT_STORE_BYTES, MediaError, MediaId, Result,
};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::File,
    io::Write as _,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

static STAGING_SEQ: AtomicU64 = AtomicU64::new(0);
const STAGING_LOCK_NAME: &str = ".writer.lock";

/// Configuration accepted by [`LocalAttachmentWriterFactory`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalAttachmentWriterConfig {
    /// Absolute attachment root shared with [`super::LocalAttachmentReader`].
    pub root: PathBuf,
    /// Optional override of the aggregate store byte ceiling (defaults to `2 GiB`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum_store_bytes: Option<u64>,
    /// Optional override of the distinct-digest object ceiling (defaults to `4,096`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum_objects: Option<usize>,
}

#[derive(Debug)]
struct StoreUsage {
    objects: HashMap<String, u64>,
    total_bytes: u64,
}

/// Immutable verbatim file publisher paired with [`super::LocalAttachmentReader`].
#[derive(Debug)]
pub struct LocalAttachmentWriter {
    root: PathBuf,
    files_dir: Arc<native::Directory>,
    staging_dir: Arc<native::Directory>,
    _shared_lock: Arc<File>,
    usage: Arc<Mutex<StoreUsage>>,
    max_store_bytes: u64,
    max_objects: usize,
    io: Arc<tokio::sync::Semaphore>,
}

/// Ordinary Meta plugin providing [`FilePublishContract`].
#[derive(Clone, Debug, Default)]
pub struct LocalAttachmentWriterFactory;

#[async_trait]
impl PluginFactory for LocalAttachmentWriterFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config: LocalAttachmentWriterConfig = serde_json::from_value(desired.clone())
            .map_err(|e| MetaError::InvalidInput(e.to_string()))?;
        if !config.root.is_absolute() {
            return Err(MetaError::InvalidInput(
                "attachment writer root must be absolute".into(),
            ));
        }
        if config.maximum_store_bytes == Some(0)
            || config
                .maximum_store_bytes
                .is_some_and(|b| b > MAXIMUM_FILE_ATTACHMENT_STORE_BYTES)
            || config.maximum_objects == Some(0)
            || config
                .maximum_objects
                .is_some_and(|n| n > MAXIMUM_FILE_ATTACHMENT_OBJECTS)
        {
            return Err(MetaError::InvalidInput(
                "attachment writer limits exceed protocol ceilings".into(),
            ));
        }
        let retained = config.root.as_os_str().len() + 64;
        Ok(PreparedActivation::with_state(
            desired.clone(),
            config,
            retained,
        ))
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config = plan.take_state::<LocalAttachmentWriterConfig>()?;
        let writer = tokio::task::spawn_blocking(move || LocalAttachmentWriter::open_sync(config))
            .await
            .map_err(|e| MetaError::Activation(e.to_string()))?
            .map(Arc::new)
            .map_err(|e| MetaError::Activation(e.to_string()))?;
        let supply = plan
            .context()
            .provide_local::<FilePublishContract>(writer)?;
        plan.defer(
            "withdraw local attachment writer",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    Ok(())
                })
            }),
        )
    }
}

impl LocalAttachmentWriter {
    /// Opens the attachment writer root, sweeping orphaned `.staging/` files if no writer is live.
    pub async fn open(root: PathBuf) -> Result<Self> {
        Self::open_with_limits(
            LocalAttachmentWriterConfig {
                root,
                maximum_store_bytes: None,
                maximum_objects: None,
            },
        )
        .await
    }

    /// Opens with explicit quota overrides (bounded by protocol maxima) for deterministic tests.
    pub async fn open_with_limits(config: LocalAttachmentWriterConfig) -> Result<Self> {
        tokio::task::spawn_blocking(move || Self::open_sync(config))
            .await
            .map_err(|e| super::join_error(&e))?
    }

    fn open_sync(config: LocalAttachmentWriterConfig) -> Result<Self> {
        std::fs::create_dir_all(&config.root).map_err(super::native::io_error)?;
        let root = native::resolve_absolute_root_alias(&config.root, false)
            .map_err(super::native::io_error)?;
        let root_dir =
            native::open_absolute_directory_no_follow(&root).map_err(super::native::io_error)?;
        let files_dir = super::native::create_directory(&root_dir, "files".as_ref())?;
        let staging_dir = super::native::create_directory(&root_dir, ".staging".as_ref())?;
        #[cfg(unix)]
        super::unix::make_private(&staging_dir)?;

        let lock_path = root.join(".staging").join(STAGING_LOCK_NAME);
        let lock_file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(super::native::io_error)?;
        if lock_file.try_lock().is_ok() {
            sweep_orphaned_staging(&staging_dir)?;
            let _ = staging_dir.sync_all();
            let _ = lock_file.unlock();
        }
        lock_file.lock_shared().map_err(super::native::io_error)?;

        let usage = scan_existing_files(&files_dir)?;
        Ok(Self {
            root,
            files_dir: Arc::new(files_dir),
            staging_dir: Arc::new(staging_dir),
            _shared_lock: Arc::new(lock_file),
            usage: Arc::new(Mutex::new(usage)),
            max_store_bytes: config
                .maximum_store_bytes
                .unwrap_or(MAXIMUM_FILE_ATTACHMENT_STORE_BYTES),
            max_objects: config
                .maximum_objects
                .unwrap_or(MAXIMUM_FILE_ATTACHMENT_OBJECTS),
            io: Arc::new(tokio::sync::Semaphore::new(16)),
        })
    }
}

fn sweep_orphaned_staging(staging_dir: &native::Directory) -> Result<()> {
    for entry in staging_dir.entries().map_err(super::native::io_error)? {
        let entry = entry.map_err(super::native::io_error)?;
        let name = entry.file_name();
        if name.to_str() == Some(STAGING_LOCK_NAME) {
            continue;
        }
        if entry.file_type().map_err(super::native::io_error)?.is_file() {
            let _ = staging_dir.remove_child(Path::new(&name));
        }
    }
    Ok(())
}

fn scan_existing_files(files_dir: &native::Directory) -> Result<StoreUsage> {
    let mut objects = HashMap::new();
    let mut total_bytes = 0_u64;
    for shard_entry in files_dir.entries().map_err(super::native::io_error)? {
        let shard_entry = shard_entry.map_err(super::native::io_error)?;
        if !shard_entry
            .file_type()
            .map_err(super::native::io_error)?
            .is_dir()
        {
            continue;
        }
        let shard_name = shard_entry.file_name();
        let Ok(shard_dir) =
            native::open_relative_directory_no_follow(files_dir, Path::new(&shard_name))
        else {
            continue;
        };
        for digest_entry in shard_dir.entries().map_err(super::native::io_error)? {
            let digest_entry = digest_entry.map_err(super::native::io_error)?;
            if !digest_entry
                .file_type()
                .map_err(super::native::io_error)?
                .is_dir()
            {
                continue;
            }
            let digest_os = digest_entry.file_name();
            let Some(digest_str) = digest_os.to_str() else {
                continue;
            };
            if MediaId::new(digest_str).is_err() {
                continue;
            }
            let Ok(digest_dir) =
                native::open_relative_directory_no_follow(&shard_dir, Path::new(&digest_os))
            else {
                continue;
            };
            let mut object_bytes = None;
            for leaf in digest_dir.entries().map_err(super::native::io_error)? {
                let Ok(leaf) = leaf else { continue };
                if !leaf.file_type().is_ok_and(native::EntryKind::is_file) {
                    continue;
                }
                if let Ok(file) =
                    native::open_relative_file_no_follow(&digest_dir, Path::new(&leaf.file_name()))
                    && let Ok(meta) = file.metadata()
                {
                    object_bytes = Some(meta.len());
                    break;
                }
            }
            if let Some(len) = object_bytes
                && objects.insert(digest_str.to_owned(), len).is_none()
            {
                total_bytes = total_bytes.saturating_add(len);
            }
        }
    }
    Ok(StoreUsage {
        objects,
        total_bytes,
    })
}

fn create_staging_file(staging_dir: &native::Directory) -> Result<(PathBuf, File)> {
    for _ in 0..64 {
        let seq = STAGING_SEQ
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
            .map_err(|_| MediaError::Io("staging sequence exhausted".into()))?;
        let name = PathBuf::from(format!(".upload.{}.{seq}.tmp", std::process::id()));
        match native::create_relative_private_file_no_follow(staging_dir, &name) {
            Ok(file) => return Ok((name, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(super::native::io_error(e)),
        }
    }
    Err(MediaError::Io(
        "attachment staging collision limit exceeded".into(),
    ))
}

struct StagingSink {
    root: PathBuf,
    files_dir: Arc<native::Directory>,
    staging_dir: Arc<native::Directory>,
    staging_name: PathBuf,
    file: Option<File>,
    name: String,
    declared_bytes: Option<u64>,
    written: u64,
    digest: Sha256,
    usage: Arc<Mutex<StoreUsage>>,
    max_store_bytes: u64,
    max_objects: usize,
    io: Arc<tokio::sync::Semaphore>,
    committed: bool,
}

impl std::fmt::Debug for StagingSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StagingSink")
            .field("staging_name", &self.staging_name)
            .field("written", &self.written)
            .field("committed", &self.committed)
            .finish_non_exhaustive()
    }
}

impl Drop for StagingSink {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.committed {
            let _ = self.staging_dir.remove_child(&self.staging_name);
        }
    }
}

#[async_trait]
impl FilePublish for LocalAttachmentWriter {
    async fn begin_publish(
        &self,
        options: FilePublishOptions,
        declared_bytes: Option<u64>,
    ) -> Result<Box<dyn FilePublishSink>> {
        options.validate()?;
        if let Some(len) = declared_bytes {
            if len > MAXIMUM_FILE_ATTACHMENT_BYTES {
                return Err(MediaError::InvalidInput(
                    "verbatim file exceeds 32 MiB maximum".into(),
                ));
            }
            if len > self.max_store_bytes {
                return Err(MediaError::AdmissionFull(
                    "attachment file exceeds store byte quota".into(),
                ));
            }
        }
        let permit = self
            .io
            .clone()
            .try_acquire_owned()
            .map_err(|_| MediaError::AdmissionFull("attachment I/O workers".into()))?;
        let staging_dir = self.staging_dir.clone();
        let (staging_name, file) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            create_staging_file(&staging_dir)
        })
        .await
        .map_err(|e| super::join_error(&e))??;

        Ok(Box::new(StagingSink {
            root: self.root.clone(),
            files_dir: self.files_dir.clone(),
            staging_dir: self.staging_dir.clone(),
            staging_name,
            file: Some(file),
            name: options.name,
            declared_bytes,
            written: 0,
            digest: Sha256::new(),
            usage: self.usage.clone(),
            max_store_bytes: self.max_store_bytes,
            max_objects: self.max_objects,
            io: self.io.clone(),
            committed: false,
        }))
    }
}

#[async_trait]
impl FilePublishSink for StagingSink {
    async fn write_chunk(&mut self, chunk: &[u8]) -> Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        let next_written = self
            .written
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| MediaError::InvalidInput("file length overflow".into()))?;
        if next_written > MAXIMUM_FILE_ATTACHMENT_BYTES {
            return Err(MediaError::InvalidInput(
                "verbatim file exceeds 32 MiB maximum".into(),
            ));
        }
        if self.declared_bytes.is_some_and(|d| next_written > d) {
            return Err(MediaError::InvalidInput(
                "file stream exceeds declared length".into(),
            ));
        }
        if next_written > self.max_store_bytes {
            return Err(MediaError::AdmissionFull(
                "attachment file exceeds store byte quota".into(),
            ));
        }
        let mut file = self
            .file
            .take()
            .ok_or_else(|| MediaError::Io("staging file already closed".into()))?;
        let data = chunk.to_vec();
        let permit = self
            .io
            .clone()
            .acquire_owned()
            .await
            .expect("attachment writer semaphore open");
        let (file, write_res) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let res = file.write_all(&data).map_err(super::native::io_error);
            (file, res)
        })
        .await
        .map_err(|e| super::join_error(&e))?;
        self.file = Some(file);
        write_res?;
        self.digest.update(chunk);
        self.written = next_written;
        Ok(())
    }

    async fn finish(mut self: Box<Self>) -> Result<FileRef> {
        if self.declared_bytes.is_some_and(|d| d != self.written) {
            return Err(MediaError::InvalidInput(
                "incomplete verbatim file stream".into(),
            ));
        }
        let digest_hex = hex::encode(self.digest.clone().finalize());
        let id = MediaId::new(digest_hex.clone())?;
        let file_ref = FileRef::new(id, self.name.clone(), self.written)?;

        let file = self
            .file
            .take()
            .ok_or_else(|| MediaError::Io("staging file already closed".into()))?;
        let root = self.root.clone();
        let files_dir = self.files_dir.clone();
        let staging_dir = self.staging_dir.clone();
        let staging_name = self.staging_name.clone();
        let usage = self.usage.clone();
        let max_store_bytes = self.max_store_bytes;
        let max_objects = self.max_objects;
        let written = self.written;
        let ref_for_link = file_ref.clone();
        let permit = self
            .io
            .clone()
            .acquire_owned()
            .await
            .expect("attachment writer semaphore open");

        let publish_res = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            file.sync_all().map_err(super::native::io_error)?;
            drop(file);

            {
                let guard = usage
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !guard.objects.contains_key(&digest_hex) {
                    if guard.objects.len() >= max_objects {
                        return Err(MediaError::AdmissionFull(
                            "attachment file store 4,096-object limit exceeded".into(),
                        ));
                    }
                    if guard.total_bytes.saturating_add(written) > max_store_bytes {
                        return Err(MediaError::AdmissionFull(
                            "attachment file store 2 GiB quota exceeded".into(),
                        ));
                    }
                }
            }

            let shard_dir =
                super::native::create_directory(&files_dir, digest_hex[..2].as_ref())?;
            let digest_dir =
                super::native::create_directory(&shard_dir, digest_hex.as_str().as_ref())?;

            let link_result = link_staged_file(
                &root,
                &staging_dir,
                &staging_name,
                &digest_dir,
                &digest_hex,
                ref_for_link.name(),
            );
            match link_result {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let existing = native::open_relative_file_no_follow(
                        &digest_dir,
                        Path::new(ref_for_link.name()),
                    )
                    .map_err(super::native::io_error)?;
                    if existing
                        .metadata()
                        .map_err(super::native::io_error)?
                        .len()
                        != written
                    {
                        return Err(MediaError::Corrupt(
                            "existing verbatim file alias differs in length".into(),
                        ));
                    }
                }
                Err(e) => return Err(super::native::io_error(e)),
            }

            let _ = staging_dir.remove_child(&staging_name);
            digest_dir
                .sync_all()
                .and_then(|()| shard_dir.sync_all())
                .and_then(|()| files_dir.sync_all())
                .map_err(|_| super::publication_unknown())?;

            let mut guard = usage
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.objects.insert(digest_hex, written).is_none() {
                guard.total_bytes = guard.total_bytes.saturating_add(written);
            }
            Ok(())
        })
        .await
        .map_err(|_| super::publication_unknown())?;

        publish_res?;
        self.committed = true;
        Ok(file_ref)
    }
}

#[cfg(unix)]
fn link_staged_file(
    _root: &Path,
    staging_dir: &native::Directory,
    staging_name: &Path,
    digest_dir: &native::Directory,
    _digest_hex: &str,
    leaf_name: &str,
) -> std::io::Result<()> {
    digest_dir.link_child(staging_dir, staging_name, Path::new(leaf_name))
}

#[cfg(windows)]
fn link_staged_file(
    root: &Path,
    _staging_dir: &native::Directory,
    staging_name: &Path,
    _digest_dir: &native::Directory,
    digest_hex: &str,
    leaf_name: &str,
) -> std::io::Result<()> {
    let src = root.join(".staging").join(staging_name);
    let dst = root
        .join("files")
        .join(&digest_hex[..2])
        .join(digest_hex)
        .join(leaf_name);
    std::fs::hard_link(src, dst)
}
