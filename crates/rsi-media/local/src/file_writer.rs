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
    ffi::OsString,
    fs::File,
    io::{Read as _, Seek as _, SeekFrom, Write as _},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

static STAGING_SEQ: AtomicU64 = AtomicU64::new(0);
const STAGING_LOCK_NAME: &str = ".writer.lock";
const PUBLISH_LOCK_NAME: &str = ".publish.lock";
const WRITE_COALESCE_BYTES: usize = 512 * 1024;
const MAXIMUM_LIVE_STAGING_SINKS: usize = 64;
const MAXIMUM_ALIASES_PER_OBJECT: usize = 64;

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
    generation: u64,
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
    publish_lock: Arc<Mutex<File>>,
    usage: Arc<Mutex<StoreUsage>>,
    max_store_bytes: u64,
    max_objects: usize,
    live_sinks: Arc<tokio::sync::Semaphore>,
    io: Arc<tokio::sync::Semaphore>,
    #[cfg(test)]
    flush_tasks: Arc<AtomicU64>,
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
        let writer = tokio::task::spawn_blocking(move || LocalAttachmentWriter::open_sync(&config))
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
        Self::open_with_limits(LocalAttachmentWriterConfig {
            root,
            maximum_store_bytes: None,
            maximum_objects: None,
        })
        .await
    }

    /// Opens with explicit quota overrides (bounded by protocol maxima) for deterministic tests.
    pub async fn open_with_limits(config: LocalAttachmentWriterConfig) -> Result<Self> {
        tokio::task::spawn_blocking(move || Self::open_sync(&config))
            .await
            .map_err(|e| super::join_error(&e))?
    }

    fn open_sync(config: &LocalAttachmentWriterConfig) -> Result<Self> {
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

        let publish_lock_path = root.join(".staging").join(PUBLISH_LOCK_NAME);
        let publish_file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&publish_lock_path)
            .map_err(super::native::io_error)?;
        publish_file.lock().map_err(super::native::io_error)?;
        let prev_gen = read_publish_generation(&publish_file).unwrap_or(0);
        let next_gen = prev_gen.wrapping_add(1).max(1);
        let mut usage = scan_existing_files(&files_dir)?;
        usage.generation = next_gen;
        let _ = write_publish_generation(&publish_file, next_gen);
        let _ = publish_file.unlock();

        Ok(Self {
            root,
            files_dir: Arc::new(files_dir),
            staging_dir: Arc::new(staging_dir),
            _shared_lock: Arc::new(lock_file),
            publish_lock: Arc::new(Mutex::new(publish_file)),
            usage: Arc::new(Mutex::new(usage)),
            max_store_bytes: config
                .maximum_store_bytes
                .unwrap_or(MAXIMUM_FILE_ATTACHMENT_STORE_BYTES),
            max_objects: config
                .maximum_objects
                .unwrap_or(MAXIMUM_FILE_ATTACHMENT_OBJECTS),
            live_sinks: Arc::new(tokio::sync::Semaphore::new(MAXIMUM_LIVE_STAGING_SINKS)),
            io: Arc::new(tokio::sync::Semaphore::new(16)),
            #[cfg(test)]
            flush_tasks: Arc::new(AtomicU64::new(0)),
        })
    }
}

fn read_publish_generation(mut file: &File) -> Option<u64> {
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut buf = [0_u8; 8];
    file.read_exact(&mut buf).ok()?;
    Some(u64::from_le_bytes(buf))
}

fn write_publish_generation(mut file: &File, generation: u64) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&generation.to_le_bytes())?;
    file.flush()
}

fn sweep_orphaned_staging(staging_dir: &native::Directory) -> Result<()> {
    for entry in staging_dir.entries().map_err(super::native::io_error)? {
        let entry = entry.map_err(super::native::io_error)?;
        let name = entry.file_name();
        if matches!(name.to_str(), Some(STAGING_LOCK_NAME | PUBLISH_LOCK_NAME)) {
            continue;
        }
        if entry
            .file_type()
            .map_err(super::native::io_error)?
            .is_file()
        {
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
        generation: 0,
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
    buffer: Vec<u8>,
    name: String,
    declared_bytes: Option<u64>,
    written: u64,
    digest: Option<Sha256>,
    publish_lock: Arc<Mutex<File>>,
    usage: Arc<Mutex<StoreUsage>>,
    max_store_bytes: u64,
    max_objects: usize,
    _live_permit: tokio::sync::OwnedSemaphorePermit,
    io: Arc<tokio::sync::Semaphore>,
    committed: bool,
    #[cfg(test)]
    flush_tasks: Arc<AtomicU64>,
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

impl StagingSink {
    async fn flush_buffer(&mut self) -> Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let mut file = self
            .file
            .take()
            .ok_or_else(|| MediaError::Io("staging file already closed".into()))?;
        let mut digest = self
            .digest
            .take()
            .ok_or_else(|| MediaError::Io("staging digest already finalized".into()))?;
        let mut buf = std::mem::take(&mut self.buffer);
        let permit = self
            .io
            .clone()
            .acquire_owned()
            .await
            .expect("attachment writer semaphore open");
        #[cfg(test)]
        self.flush_tasks.fetch_add(1, Ordering::Relaxed);
        let (file, digest, mut buf, write_res) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let res = file.write_all(&buf).map_err(super::native::io_error);
            if res.is_ok() {
                digest.update(&buf);
            }
            buf.clear();
            (file, digest, buf, res)
        })
        .await
        .map_err(|e| super::join_error(&e))?;
        if buf.capacity() > WRITE_COALESCE_BYTES * 2 {
            buf.shrink_to(WRITE_COALESCE_BYTES);
        }
        self.file = Some(file);
        self.digest = Some(digest);
        self.buffer = buf;
        write_res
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
        let live_permit = self
            .live_sinks
            .clone()
            .try_acquire_owned()
            .map_err(|_| MediaError::AdmissionFull("live attachment staging files".into()))?;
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

        let initial_cap = declared_bytes.map_or(64 * 1024, |len| {
            usize::try_from(len.min(WRITE_COALESCE_BYTES as u64)).unwrap_or(WRITE_COALESCE_BYTES)
        });
        Ok(Box::new(StagingSink {
            root: self.root.clone(),
            files_dir: self.files_dir.clone(),
            staging_dir: self.staging_dir.clone(),
            staging_name,
            file: Some(file),
            buffer: Vec::with_capacity(initial_cap),
            name: options.name,
            declared_bytes,
            written: 0,
            digest: Some(Sha256::new()),
            publish_lock: self.publish_lock.clone(),
            usage: self.usage.clone(),
            max_store_bytes: self.max_store_bytes,
            max_objects: self.max_objects,
            _live_permit: live_permit,
            io: self.io.clone(),
            committed: false,
            #[cfg(test)]
            flush_tasks: self.flush_tasks.clone(),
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
        let mut remaining = chunk;
        while !remaining.is_empty() {
            let space = WRITE_COALESCE_BYTES.saturating_sub(self.buffer.len());
            if space == 0 {
                self.flush_buffer().await?;
                continue;
            }
            let take = remaining.len().min(space);
            self.buffer.extend_from_slice(&remaining[..take]);
            remaining = &remaining[take..];
            if self.buffer.len() >= WRITE_COALESCE_BYTES {
                self.flush_buffer().await?;
            }
        }
        self.written = next_written;
        Ok(())
    }

    async fn finish(mut self: Box<Self>) -> Result<FileRef> {
        if self.declared_bytes.is_some_and(|d| d != self.written) {
            return Err(MediaError::InvalidInput(
                "incomplete verbatim file stream".into(),
            ));
        }
        let mut file = self
            .file
            .take()
            .ok_or_else(|| MediaError::Io("staging file already closed".into()))?;
        let mut digest = self
            .digest
            .take()
            .ok_or_else(|| MediaError::Io("staging digest already finalized".into()))?;
        let pending_buf = std::mem::take(&mut self.buffer);
        let root = self.root.clone();
        let files_dir = self.files_dir.clone();
        let staging_dir = self.staging_dir.clone();
        let staging_name = self.staging_name.clone();
        let publish_lock = self.publish_lock.clone();
        let usage = self.usage.clone();
        let max_store_bytes = self.max_store_bytes;
        let max_objects = self.max_objects;
        let written = self.written;
        let leaf_name = self.name.clone();
        let permit = self
            .io
            .clone()
            .acquire_owned()
            .await
            .expect("attachment writer semaphore open");
        #[cfg(test)]
        if !pending_buf.is_empty() {
            self.flush_tasks.fetch_add(1, Ordering::Relaxed);
        }

        let publish_res = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if !pending_buf.is_empty() {
                file.write_all(&pending_buf)
                    .map_err(super::native::io_error)?;
                digest.update(&pending_buf);
            }
            file.sync_all().map_err(super::native::io_error)?;
            drop(file);

            let digest_hex = hex::encode(digest.finalize());
            let id = MediaId::new(digest_hex.clone())?;
            let file_ref = FileRef::new(id, leaf_name, written)?;

            publish_staged_object(
                &root,
                &files_dir,
                &staging_dir,
                &staging_name,
                &publish_lock,
                &usage,
                max_store_bytes,
                max_objects,
                &digest_hex,
                file_ref.name(),
                written,
            )?;
            Ok(file_ref)
        })
        .await
        .map_err(|_| super::publication_unknown())?;

        let file_ref = publish_res?;
        self.committed = true;
        Ok(file_ref)
    }
}

struct FileUnlockGuard<'a>(&'a File);
impl Drop for FileUnlockGuard<'_> {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[allow(clippy::too_many_arguments)]
fn publish_staged_object(
    root: &Path,
    files_dir: &native::Directory,
    staging_dir: &native::Directory,
    staging_name: &Path,
    publish_lock: &Mutex<File>,
    usage: &Mutex<StoreUsage>,
    max_store_bytes: u64,
    max_objects: usize,
    digest_hex: &str,
    leaf_name: &str,
    written: u64,
) -> Result<()> {
    let lock_file = publish_lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    lock_file.lock().map_err(super::native::io_error)?;
    let _unlock = FileUnlockGuard(&lock_file);

    let mut usage_guard = usage
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let disk_gen = read_publish_generation(&lock_file).unwrap_or(0);
    if disk_gen != usage_guard.generation {
        let mut refreshed = scan_existing_files(files_dir)?;
        refreshed.generation = disk_gen;
        *usage_guard = refreshed;
    }

    let already_counted = usage_guard.objects.contains_key(digest_hex);
    if !already_counted {
        if usage_guard.objects.len() >= max_objects {
            return Err(MediaError::AdmissionFull(
                "attachment file store 4,096-object limit exceeded".into(),
            ));
        }
        if usage_guard.total_bytes.saturating_add(written) > max_store_bytes {
            return Err(MediaError::AdmissionFull(
                "attachment file store 2 GiB quota exceeded".into(),
            ));
        }
    }

    let shard_dir = super::native::create_directory(files_dir, digest_hex[..2].as_ref())?;
    let digest_dir = super::native::create_directory(&shard_dir, digest_hex.as_ref())?;

    let (canonical_existing, exact_leaf_exists, alias_count) =
        inspect_digest_directory(&digest_dir, leaf_name, written)?;
    if exact_leaf_exists {
        let _ = staging_dir.remove_child(staging_name);
    } else if let Some(existing_leaf) = canonical_existing {
        if alias_count >= MAXIMUM_ALIASES_PER_OBJECT {
            return Err(MediaError::AdmissionFull(
                "attachment filename alias limit exceeded for digest".into(),
            ));
        }
        link_existing_alias(root, &digest_dir, digest_hex, &existing_leaf, leaf_name)
            .map_err(super::native::io_error)?;
        let _ = staging_dir.remove_child(staging_name);
        digest_dir
            .sync_all()
            .map_err(|_| super::publication_unknown())?;
    } else {
        link_staged_file(
            root,
            staging_dir,
            staging_name,
            &digest_dir,
            digest_hex,
            leaf_name,
        )
        .map_err(super::native::io_error)?;
        let _ = staging_dir.remove_child(staging_name);
        digest_dir
            .sync_all()
            .and_then(|()| shard_dir.sync_all())
            .and_then(|()| files_dir.sync_all())
            .map_err(|_| super::publication_unknown())?;
    }

    if !already_counted {
        usage_guard.objects.insert(digest_hex.to_owned(), written);
        usage_guard.total_bytes = usage_guard.total_bytes.saturating_add(written);
    }
    let next_gen = usage_guard.generation.wrapping_add(1).max(1);
    usage_guard.generation = next_gen;
    let _ = write_publish_generation(&lock_file, next_gen);
    Ok(())
}

fn inspect_digest_directory(
    digest_dir: &native::Directory,
    target_leaf: &str,
    expected_bytes: u64,
) -> Result<(Option<OsString>, bool, usize)> {
    let mut canonical: Option<OsString> = None;
    let mut exact_exists = false;
    let mut count = 0_usize;
    for entry in digest_dir.entries().map_err(super::native::io_error)? {
        let entry = entry.map_err(super::native::io_error)?;
        if !entry
            .file_type()
            .map_err(super::native::io_error)?
            .is_file()
        {
            continue;
        }
        count += 1;
        let name = entry.file_name();
        let file = native::open_relative_file_no_follow(digest_dir, Path::new(&name))
            .map_err(super::native::io_error)?;
        if file.metadata().map_err(super::native::io_error)?.len() != expected_bytes {
            return Err(MediaError::Corrupt(
                "existing verbatim file alias differs in length".into(),
            ));
        }
        if name.to_str() == Some(target_leaf) {
            exact_exists = true;
        }
        if canonical.is_none() {
            canonical = Some(name);
        }
    }
    Ok((canonical, exact_exists, count))
}

#[cfg(unix)]
fn link_existing_alias(
    _root: &Path,
    digest_dir: &native::Directory,
    _digest_hex: &str,
    existing_leaf: &OsString,
    new_leaf: &str,
) -> std::io::Result<()> {
    digest_dir.link_child(digest_dir, Path::new(existing_leaf), Path::new(new_leaf))
}

#[cfg(windows)]
fn link_existing_alias(
    root: &Path,
    _digest_dir: &native::Directory,
    digest_hex: &str,
    existing_leaf: &OsString,
    new_leaf: &str,
) -> std::io::Result<()> {
    let base = root.join("files").join(&digest_hex[..2]).join(digest_hex);
    std::fs::hard_link(base.join(existing_leaf), base.join(new_leaf))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LocalAttachmentReader;
    use rsi_media_protocol::FileRead as _;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[allow(clippy::too_many_lines)]
    async fn aliases_share_physical_inode_and_quotas_hold_across_concurrency_instances_and_reopen()
    {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("attachments");
        let writer_a = Arc::new(
            LocalAttachmentWriter::open_with_limits(LocalAttachmentWriterConfig {
                root: root.clone(),
                maximum_store_bytes: Some(200 * 1024),
                maximum_objects: Some(2),
            })
            .await
            .unwrap(),
        );
        let writer_b = Arc::new(
            LocalAttachmentWriter::open_with_limits(LocalAttachmentWriterConfig {
                root: root.clone(),
                maximum_store_bytes: Some(200 * 1024),
                maximum_objects: Some(2),
            })
            .await
            .unwrap(),
        );
        let reader = LocalAttachmentReader::open(root.clone()).await.unwrap();

        // 1. Fragmented small chunks coalesce into <= 1 blocking flush for a 120 KiB payload.
        let payload_one = vec![0x5a_u8; 120 * 1024];
        let mut sink = writer_a
            .begin_publish(
                FilePublishOptions {
                    name: "alpha.bin".into(),
                },
                Some(payload_one.len() as u64),
            )
            .await
            .unwrap();
        for small_slice in payload_one.chunks(371) {
            sink.write_chunk(small_slice).await.unwrap();
        }
        assert_eq!(
            writer_a.flush_tasks.load(Ordering::Relaxed),
            0,
            "120 KiB fragmented chunks must stay inside the 512 KiB coalescing buffer before finish"
        );
        let ref_alpha = sink.finish().await.unwrap();
        assert_eq!(writer_a.flush_tasks.load(Ordering::Relaxed), 1);

        // 2. Second alias for the same digest from a SEPARATE writer instance links to the SAME physical inode!
        let ref_beta = writer_b
            .publish_bytes(
                FilePublishOptions {
                    name: "beta.bin".into(),
                },
                &payload_one,
            )
            .await
            .unwrap();
        assert_eq!(ref_alpha.id(), ref_beta.id());
        let path_alpha = reader.local_path(&ref_alpha).unwrap();
        let path_beta = reader.local_path(&ref_beta).unwrap();
        assert!(
            same_file::is_same_file(&path_alpha, &path_beta).unwrap(),
            "distinct filename aliases for the same digest must share one physical inode"
        );
        reader.verify(&ref_alpha).await.unwrap();
        reader.verify(&ref_beta).await.unwrap();

        // 3. Concurrent distinct finishes near the 200 KiB limit (each 70 KiB -> 120 + 70 = 190 <= 200, but 120 + 70 + 70 = 260 > 200):
        //    Exactly ONE succeeds and ONE rejects with AdmissionFull!
        let p2 = vec![0x11_u8; 70 * 1024];
        let p3 = vec![0x22_u8; 70 * 1024];
        let mut s2 = writer_a
            .begin_publish(
                FilePublishOptions {
                    name: "race1.bin".into(),
                },
                Some(p2.len() as u64),
            )
            .await
            .unwrap();
        let mut s3 = writer_b
            .begin_publish(
                FilePublishOptions {
                    name: "race2.bin".into(),
                },
                Some(p3.len() as u64),
            )
            .await
            .unwrap();
        s2.write_chunk(&p2).await.unwrap();
        s3.write_chunk(&p3).await.unwrap();
        let (r2, r3) = tokio::join!(s2.finish(), s3.finish());
        let successes = [r2.is_ok(), r3.is_ok()]
            .into_iter()
            .filter(|&ok| ok)
            .count();
        assert_eq!(
            successes, 1,
            "concurrent finishes across instances must admit at most one 70 KiB object within remaining 80 KiB quota"
        );
        let failure = r2.err().or_else(|| r3.err()).unwrap();
        assert!(matches!(failure, MediaError::AdmissionFull(_)));

        // 4. Reopen at the 2-object limit still enforces the exact quota.
        drop((writer_a, writer_b));
        let reopened = LocalAttachmentWriter::open_with_limits(LocalAttachmentWriterConfig {
            root,
            maximum_store_bytes: Some(200 * 1024),
            maximum_objects: Some(2),
        })
        .await
        .unwrap();
        let third = reopened
            .publish_bytes(
                FilePublishOptions {
                    name: "tiny.bin".into(),
                },
                b"1",
            )
            .await;
        assert!(matches!(third, Err(MediaError::AdmissionFull(_))));
    }
}
