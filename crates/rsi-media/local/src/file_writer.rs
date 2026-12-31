//! Streaming verbatim file publisher into `{data}/attachments/files/<shard>/<sha256>/<name>`.

use async_trait::async_trait;
use once_cell::sync::OnceCell;
use rsi_counters::Mutex;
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
    fs::File,
    io::{Read as _, Seek as _, SeekFrom, Write as _},
    path::{Path, PathBuf},
    sync::{
        Arc,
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

impl LocalAttachmentWriterConfig {
    fn validate(&self) -> std::result::Result<(), String> {
        rsi_counters::observe!(Verification);
        if !self.root.is_absolute() {
            return Err("attachment writer root must be absolute".into());
        }
        rsi_counters::observe!(Budgets);
        if self
            .maximum_store_bytes
            .is_some_and(|bytes| !(1..=MAXIMUM_FILE_ATTACHMENT_STORE_BYTES).contains(&bytes))
            || self
                .maximum_objects
                .is_some_and(|count| !(1..=MAXIMUM_FILE_ATTACHMENT_OBJECTS).contains(&count))
        {
            return Err(
                "attachment writer limits must be positive and within protocol ceilings".into(),
            );
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
struct StoreUsage {
    generation: u64,
    objects: usize,
    total_bytes: u64,
}

/// Immutable verbatim file publisher paired with [`super::LocalAttachmentReader`].
#[derive(Debug)]
pub struct LocalAttachmentWriter {
    store: Arc<AttachmentStore>,
}

#[derive(Debug)]
struct AttachmentStore {
    files_dir: native::Directory,
    staging_dir: native::Directory,
    staging_lease: File,
    quota: OnceCell<Quota>,
    max_store_bytes: u64,
    max_objects: usize,
    live_sinks: Arc<tokio::sync::Semaphore>,
    io: Arc<tokio::sync::Semaphore>,
    #[cfg(test)]
    flush_tasks: AtomicU64,
}

impl Drop for AttachmentStore {
    fn drop(&mut self) {
        // A concurrent process launch can retain the open file description after close.
        let _ = self.staging_lease.unlock();
    }
}

#[derive(Debug)]
struct Quota {
    lock: File,
    usage: Mutex<StoreUsage>,
}

/// Ordinary Meta plugin providing [`FilePublishContract`].
#[derive(Clone, Debug, Default)]
pub struct LocalAttachmentWriterFactory;

#[async_trait]
impl PluginFactory for LocalAttachmentWriterFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config: LocalAttachmentWriterConfig = rsi_counters::observe!(
            Serialization,
            LocalAttachmentWriterConfig::deserialize(desired)
        )
        .map_err(|e| MetaError::InvalidInput(e.to_string()))?;
        config.validate().map_err(MetaError::InvalidInput)?;
        rsi_counters::observe!(Budgets);
        let retained = config.root.as_os_str().len() + 64;
        Ok(PreparedActivation::unchanged_with_state(config, retained))
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config = plan.take_state::<LocalAttachmentWriterConfig>()?;
        let writer = tokio::task::spawn_blocking(move || LocalAttachmentWriter::open_sync(&config))
            .await
            .map_err(|e| MetaError::Activation(e.to_string()))?
            .map(Arc::new)
            .map_err(|e| MetaError::Activation(e.to_string()))?;
        plan.provide_local::<FilePublishContract>(writer)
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
        config.validate().map_err(MediaError::InvalidInput)?;
        tokio::task::spawn_blocking(move || Self::open_sync(&config))
            .await
            .map_err(|e| super::join_error(&e))?
    }

    fn open_sync(config: &LocalAttachmentWriterConfig) -> Result<Self> {
        let (_, root_dir) = super::native::acquire_root(&config.root, true)?;
        let files_dir = super::native::create_directory(&root_dir, "files".as_ref())?;
        let staging_dir = super::native::create_directory(&root_dir, ".staging".as_ref())?;
        #[cfg(unix)]
        super::unix::make_private(&staging_dir)?;

        let lock_file = staging_dir
            .open_lock_file(Path::new(STAGING_LOCK_NAME))
            .map_err(super::native::io_error)?;
        if rsi_counters::observe!(Locking, lock_file.try_lock()).is_ok() {
            sweep_orphaned_staging(&staging_dir)?;
            let _ = lock_file.unlock();
        }
        rsi_counters::observe!(Locking, lock_file.lock_shared())
            .map_err(super::native::io_error)?;

        Ok(Self {
            store: Arc::new(AttachmentStore {
                files_dir,
                staging_dir,
                staging_lease: lock_file,
                quota: OnceCell::new(),
                max_store_bytes: config
                    .maximum_store_bytes
                    .unwrap_or(MAXIMUM_FILE_ATTACHMENT_STORE_BYTES),
                max_objects: config
                    .maximum_objects
                    .unwrap_or(MAXIMUM_FILE_ATTACHMENT_OBJECTS),
                live_sinks: Arc::new(tokio::sync::Semaphore::new(MAXIMUM_LIVE_STAGING_SINKS)),
                io: Arc::new(tokio::sync::Semaphore::new(16)),
                #[cfg(test)]
                flush_tasks: AtomicU64::new(0),
            }),
        })
    }
}

fn read_publish_generation(mut file: &File) -> std::io::Result<u64> {
    file.seek(SeekFrom::Start(0))?;
    let mut buf = [0; 8];
    match file.read_exact(&mut buf) {
        Ok(()) => Ok(u64::from_le_bytes(buf)),
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Ok(0),
        Err(error) => Err(error),
    }
}

fn write_publish_generation(mut file: &File, generation: u64) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&generation.to_le_bytes())
}

fn sweep_orphaned_staging(staging_dir: &native::Directory) -> Result<()> {
    let mut removed = false;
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
            removed |= staging_dir.remove_child(Path::new(&name)).is_ok();
        }
    }
    if removed {
        let _ = staging_dir.sync_all();
    }
    Ok(())
}

fn scan_existing_files(files_dir: &native::Directory, generation: u64) -> Result<StoreUsage> {
    rsi_counters::observe!(Counting);
    let mut objects = 0;
    let mut total_bytes = 0_u64;
    for shard in files_dir.entries().map_err(super::native::io_error)? {
        let shard = shard.map_err(super::native::io_error)?;
        if !shard.file_type().map_err(super::native::io_error)?.is_dir() {
            continue;
        }
        let shard_name = shard.file_name();
        let Some(prefix) = shard_name.to_str().filter(|name| name.len() == 2) else {
            continue;
        };
        let shard_dir =
            native::open_relative_directory_no_follow(files_dir, Path::new(&shard_name))
                .map_err(super::native::io_error)?;
        for digest in shard_dir.entries().map_err(super::native::io_error)? {
            let digest = digest.map_err(super::native::io_error)?;
            if !digest
                .file_type()
                .map_err(super::native::io_error)?
                .is_dir()
            {
                continue;
            }
            let digest_name = digest.file_name();
            let Some(id) = digest_name.to_str().filter(|id| id.starts_with(prefix)) else {
                continue;
            };
            if MediaId::new(id).is_err() {
                continue;
            }
            let digest_dir =
                native::open_relative_directory_no_follow(&shard_dir, Path::new(&digest_name))
                    .map_err(super::native::io_error)?;
            for entry in digest_dir.entries().map_err(super::native::io_error)? {
                let entry = entry.map_err(super::native::io_error)?;
                if entry
                    .file_type()
                    .map_err(super::native::io_error)?
                    .is_file()
                {
                    let file = native::open_relative_file_no_follow(
                        &digest_dir,
                        Path::new(&entry.file_name()),
                    )
                    .map_err(super::native::io_error)?;
                    let len = file.metadata().map_err(super::native::io_error)?.len();
                    objects += 1;
                    total_bytes = total_bytes.saturating_add(len);
                    break;
                }
            }
        }
    }
    Ok(StoreUsage {
        generation,
        objects,
        total_bytes,
    })
}

fn create_staging_file(staging_dir: &native::Directory) -> Result<(PathBuf, File)> {
    rsi_counters::observe!(Budgets);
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
    upload: Option<Upload>,
    options: FilePublishOptions,
    declared_bytes: Option<u64>,
    written: u64,
}

// Keep cleanup and the staging lease with the bytes, including while a
// blocking worker outlives its caller.
struct Upload {
    store: Arc<AttachmentStore>,
    staging_name: Option<PathBuf>,
    file: Option<File>,
    buffer: Vec<u8>,
    digest: Sha256,
    _live_permit: tokio::sync::OwnedSemaphorePermit,
}

impl std::fmt::Debug for StagingSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StagingSink")
            .field("written", &self.written)
            .finish_non_exhaustive()
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        drop(self.file.take());
        if let Some(name) = &self.staging_name {
            let _ = self.store.staging_dir.remove_child(name);
        }
    }
}

impl Upload {
    fn start(store: &Arc<AttachmentStore>, declared_bytes: Option<u64>) -> Result<Self> {
        rsi_counters::observe!(Budgets);
        let live_permit = store
            .live_sinks
            .clone()
            .try_acquire_owned()
            .map_err(|_| MediaError::AdmissionFull("live attachment staging files".into()))?;
        let initial_cap = declared_bytes.map_or(64 * 1024, |len| {
            rsi_counters::observe!(Budgets);
            usize::try_from(len.min(WRITE_COALESCE_BYTES as u64)).expect("bounded upload buffer")
        });
        Ok(Self {
            store: Arc::clone(store),
            staging_name: None,
            file: None,
            buffer: Vec::with_capacity(initial_cap),
            digest: rsi_counters::observe!(Hashing, Sha256::new()),
            _live_permit: live_permit,
        })
    }

    async fn io_slot(&self) -> tokio::sync::OwnedSemaphorePermit {
        rsi_counters::observe!(Budgets);
        self.store
            .io
            .clone()
            .acquire_owned()
            .await
            .expect("attachment writer semaphore open")
    }

    fn write_buffer(&mut self) -> Result<()> {
        #[cfg(test)]
        self.store.flush_tasks.fetch_add(1, Ordering::Relaxed);
        let file = if let Some(file) = &mut self.file {
            file
        } else {
            let (name, file) = create_staging_file(&self.store.staging_dir)?;
            self.staging_name = Some(name);
            self.file.insert(file)
        };
        file.write_all(&self.buffer)
            .map_err(super::native::io_error)?;
        self.buffer.clear();
        Ok(())
    }

    fn finish_staging(&mut self) -> Result<()> {
        self.write_buffer()?;
        self.file
            .take()
            .expect("flushed file")
            .sync_data()
            .map_err(super::native::io_error)
    }

    fn publish(
        mut self,
        options: FilePublishOptions,
        written: u64,
        mut sync: impl FnMut(&native::Directory) -> std::io::Result<()>,
    ) -> Result<FileRef> {
        let digest = std::mem::take(&mut self.digest).chain_update(&self.buffer);
        let id = MediaId::from_sha256(digest.finalize().into());
        let file_ref = FileRef::from_upload(id, options, written)?;
        let buffered = self.file.is_none().then_some(self.buffer.as_slice());
        let (directory, shard) = if let Some((shard, Some(directory))) =
            self.store.directories(&file_ref)?
            && self.store.reuse(&directory, &file_ref, buffered)?
        {
            (directory, shard)
        } else {
            self.finish_staging()?;
            self.store.install(
                self.staging_name.as_deref().expect("flushed file"),
                &file_ref,
            )?
        };
        sync(&directory)
            .and_then(|()| sync(&shard))
            .and_then(|()| sync(&self.store.files_dir))
            .map_err(|_| super::publication_unknown())?;
        Ok(file_ref)
    }
}

#[async_trait]
impl FilePublish for LocalAttachmentWriter {
    async fn begin_publish(
        &self,
        options: FilePublishOptions,
        declared_bytes: Option<u64>,
    ) -> Result<Box<dyn FilePublishSink>> {
        if let Some(len) = declared_bytes {
            self.store.admit_file(len)?;
        }
        Ok(Box::new(StagingSink {
            upload: Some(Upload::start(&self.store, declared_bytes)?),
            options,
            declared_bytes,
            written: 0,
        }))
    }
}

fn interrupted_write() -> MediaError {
    MediaError::Io("previous attachment write interrupted".into())
}

#[async_trait]
impl FilePublishSink for StagingSink {
    async fn write_chunk(&mut self, chunk: &[u8]) -> Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        let mut upload = self.upload.as_mut().ok_or_else(interrupted_write)?;
        // The stored count is at most 32 MiB and a Rust slice fits in isize.
        let next_written = self.written + chunk.len() as u64;
        if let Some(declared) = self.declared_bytes {
            if rsi_counters::observe!(Budgets, next_written > declared) {
                return Err(MediaError::InvalidInput(
                    "file stream exceeds declared length".into(),
                ));
            }
        } else {
            upload.store.admit_file(next_written)?;
        }
        let mut remaining = chunk;
        while !remaining.is_empty() {
            // A full final buffer can share the publication dispatch.
            if upload.buffer.len() == WRITE_COALESCE_BYTES {
                let mut pending = self.upload.take().expect("active upload");
                let permit = pending.io_slot().await;
                let flushed = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    pending.digest.update(&pending.buffer);
                    pending.write_buffer()?;
                    Ok::<_, MediaError>(pending)
                })
                .await
                .map_err(|e| super::join_error(&e))??;
                upload = self.upload.insert(flushed);
            }
            let take = remaining
                .len()
                .min(WRITE_COALESCE_BYTES - upload.buffer.len());
            upload.buffer.extend_from_slice(&remaining[..take]);
            remaining = &remaining[take..];
        }
        self.written = next_written;
        Ok(())
    }

    async fn finish(self: Box<Self>) -> Result<FileRef> {
        let Self {
            upload,
            options,
            declared_bytes,
            written,
        } = *self;
        let upload = upload.ok_or_else(interrupted_write)?;
        if declared_bytes.is_some_and(|d| rsi_counters::observe!(Verification, d != written)) {
            return Err(MediaError::InvalidInput(
                "incomplete verbatim file stream".into(),
            ));
        }
        let permit = upload.io_slot().await;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            upload.publish(options, written, native::Directory::sync_all)
        })
        .await
        .map_err(|_| super::publication_unknown())?
    }
}

struct FileUnlockGuard<'a>(&'a File);
impl Drop for FileUnlockGuard<'_> {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl AttachmentStore {
    fn admit_file(&self, len: u64) -> Result<()> {
        rsi_counters::observe!(Budgets);
        if len > MAXIMUM_FILE_ATTACHMENT_BYTES {
            return Err(MediaError::InvalidInput(
                "verbatim file exceeds 32 MiB maximum".into(),
            ));
        }
        rsi_counters::observe!(Budgets);
        if len > self.max_store_bytes {
            return Err(MediaError::AdmissionFull(
                "attachment file exceeds store byte quota".into(),
            ));
        }
        Ok(())
    }

    fn directories(
        &self,
        reference: &FileRef,
    ) -> Result<Option<(native::Directory, Option<native::Directory>)>> {
        let id = reference.id().as_str();
        let Some(parent) = optional(native::open_relative_directory_no_follow(
            &self.files_dir,
            Path::new(&id[..2]),
        ))?
        else {
            return Ok(None);
        };
        let digest = optional(native::open_relative_directory_no_follow(
            &parent,
            Path::new(id),
        ))?;
        Ok(Some((parent, digest)))
    }

    fn quota(&self) -> Result<&Quota> {
        self.quota.get_or_try_init(|| {
            #[cfg(unix)]
            self.files_dir
                .sync_parent_entries()
                .map_err(super::native::io_error)?;
            Ok(Quota {
                lock: self
                    .staging_dir
                    .open_lock_file(Path::new(PUBLISH_LOCK_NAME))
                    .map_err(super::native::io_error)?,
                usage: Mutex::default(),
            })
        })
    }

    fn reuse(
        &self,
        directory: &native::Directory,
        reference: &FileRef,
        buffered: Option<&[u8]>,
    ) -> Result<bool> {
        // Even the writer's first retry must have durable ancestors.
        let quota = self.quota()?;
        if verify_name(directory, reference, buffered)? {
            return Ok(true);
        }
        // A peer can publish the same name before we acquire the lock.
        quota.update(|_, _| reuse_digest(directory, reference, buffered))
    }

    fn install(
        &self,
        staging_name: &Path,
        file_ref: &FileRef,
    ) -> Result<(native::Directory, native::Directory)> {
        self.quota()?.update(|lock, usage| {
            // Another writer can win a link or consume the quota while our bytes sync.
            let digest_hex = file_ref.id().as_str();
            let leaf_name = file_ref.name();
            let written = file_ref.bytes();
            let shard = Path::new(&digest_hex[..2]);
            let existing = if let Some((parent, child)) = self.directories(file_ref)? {
                if let Some(directory) = child
                    && reuse_digest(&directory, file_ref, None)?
                {
                    return Ok((directory, parent));
                }
                Some(parent)
            } else {
                None
            };
            let generation = read_publish_generation(lock).map_err(super::native::io_error)?;
            rsi_counters::observe!(Verification);
            if generation == 0 || generation != usage.generation {
                *usage = scan_existing_files(&self.files_dir, generation)?;
            }
            rsi_counters::observe!(Budgets);
            if usage.objects >= self.max_objects {
                return Err(MediaError::AdmissionFull(
                    "attachment file store object limit exceeded".into(),
                ));
            }
            rsi_counters::observe!(Budgets);
            let total_bytes = usage.total_bytes.saturating_add(written);
            if total_bytes > self.max_store_bytes {
                return Err(MediaError::AdmissionFull(
                    "attachment file store byte quota exceeded".into(),
                ));
            }
            let shard_dir = match existing {
                Some(directory) => directory,
                None => super::native::create_directory(&self.files_dir, shard.as_os_str())?,
            };
            let digest_dir = super::native::create_directory(&shard_dir, digest_hex.as_ref())?;
            // A peer must rescan even if this worker exits after linking but before sync.
            let next = generation.wrapping_add(1).max(1);
            write_publish_generation(lock, next).map_err(super::native::io_error)?;
            digest_dir
                .link_child(&self.staging_dir, staging_name, Path::new(leaf_name))
                .map_err(super::native::io_error)?;
            usage.generation = next;
            usage.objects += 1;
            usage.total_bytes = total_bytes;
            Ok((digest_dir, shard_dir))
        })
    }
}

fn optional<T>(result: std::io::Result<T>) -> Result<Option<T>> {
    match result {
        Ok(entry) => Ok(Some(entry)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(super::native::io_error(error)),
    }
}

impl Quota {
    fn update<T>(&self, f: impl FnOnce(&File, &mut StoreUsage) -> Result<T>) -> Result<T> {
        let mut usage = self
            .usage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rsi_counters::observe!(Locking, self.lock.lock()).map_err(super::native::io_error)?;
        let _unlock = FileUnlockGuard(&self.lock);
        f(&self.lock, &mut usage)
    }
}

fn verify_name(
    directory: &native::Directory,
    reference: &FileRef,
    buffered: Option<&[u8]>,
) -> Result<bool> {
    let Some(file) = optional(native::open_relative_file_no_follow(
        directory,
        Path::new(reference.name()),
    ))?
    else {
        return Ok(false);
    };
    super::files::verify_file(file, reference, buffered, || false)?;
    Ok(true)
}

fn reuse_digest(
    directory: &native::Directory,
    reference: &FileRef,
    buffered: Option<&[u8]>,
) -> Result<bool> {
    if verify_name(directory, reference, buffered)? {
        return Ok(true);
    }

    let target = Path::new(reference.name());
    // Count only when adding a name. Only the chosen inode supplies bytes.
    rsi_counters::observe!(Counting);
    let mut source = None;
    let mut count = 0;
    for entry in directory.entries().map_err(super::native::io_error)? {
        let entry = entry.map_err(super::native::io_error)?;
        if entry
            .file_type()
            .map_err(super::native::io_error)?
            .is_file()
        {
            count += 1;
            rsi_counters::observe!(Budgets);
            if count >= MAXIMUM_ALIASES_PER_OBJECT {
                return Err(MediaError::AdmissionFull(
                    "attachment filename alias limit exceeded for digest".into(),
                ));
            }
            source.get_or_insert_with(|| entry.file_name());
        }
    }
    let Some(name) = source else {
        return Ok(false);
    };
    let file = native::open_relative_file_no_follow(directory, Path::new(&name))
        .map_err(super::native::io_error)?;
    super::files::verify_file(file, reference, buffered, || false)?;
    directory
        .link_child(directory, Path::new(&name), target)
        .map_err(super::native::io_error)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LocalAttachmentReader;
    use rsi_media_protocol::FileRead as _;

    async fn start(writer: &LocalAttachmentWriter) -> Box<dyn FilePublishSink> {
        writer
            .begin_publish(FilePublishOptions::new("test.bin").unwrap(), None)
            .await
            .unwrap()
    }

    async fn assert_waiting(future: impl Future) {
        let mut pending = std::pin::pin!(future);
        assert!(
            std::future::poll_fn(|cx| {
                std::task::Poll::Ready(pending.as_mut().poll(cx).is_pending())
            })
            .await
        );
    }

    fn staged_count(root: &Path) -> usize {
        std::fs::read_dir(root.join(".staging"))
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".upload.")
            })
            .count()
    }

    #[tokio::test]
    async fn cancelling_while_waiting_for_io_removes_staged_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("attachments");
        let writer = LocalAttachmentWriter::open(root.clone()).await.unwrap();
        let chunk = vec![1; 64 * 1024];
        for finishing in [false, true] {
            let mut sink = start(&writer).await;
            for _ in 0..9 {
                sink.write_chunk(&chunk).await.unwrap();
            }
            assert_eq!(staged_count(&root), 1);
            let _held = writer.store.io.acquire_many(16).await.unwrap();
            if finishing {
                assert_waiting(sink.finish()).await;
            } else {
                assert_waiting(async {
                    for _ in 0..8 {
                        sink.write_chunk(&chunk).await.unwrap();
                    }
                })
                .await;
                assert!(matches!(sink.finish().await, Err(MediaError::Io(_))));
            }
            assert_eq!(staged_count(&root), 0, "finishing={finishing}");
            assert_eq!(
                writer.store.live_sinks.available_permits(),
                MAXIMUM_LIVE_STAGING_SINKS
            );
        }
    }

    #[tokio::test]
    async fn buffering_does_not_reserve_or_require_an_idle_worker() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("attachments");
        let writer = LocalAttachmentWriter::open(root.clone()).await.unwrap();
        let held = writer.store.io.acquire_many(16).await.unwrap();
        let mut sink = start(&writer).await;
        sink.write_chunk(b"ok").await.unwrap();
        assert_eq!(staged_count(&root), 0);
        drop(held);
        let reference = sink.finish().await.unwrap();
        LocalAttachmentReader::open(root)
            .await
            .unwrap()
            .verify(&reference)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn final_buffer_shares_the_publish_worker_even_at_an_exact_boundary() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("attachments");
        let writer = LocalAttachmentWriter::open(root.clone()).await.unwrap();
        let reader = LocalAttachmentReader::open(root.clone()).await.unwrap();
        for (len, dispatches) in [
            (0, 1),
            (WRITE_COALESCE_BYTES, 1),
            (2 * WRITE_COALESCE_BYTES + 1, 3),
        ] {
            let data = vec![7; len];
            let reference = writer
                .publish_bytes(FilePublishOptions::new("test.bin").unwrap(), &data)
                .await
                .unwrap();
            assert_eq!(reference.id().as_str(), hex::encode(Sha256::digest(data)));
            reader.verify(&reference).await.unwrap();
            assert_eq!(staged_count(&root), 0);
            assert_eq!(
                writer.store.flush_tasks.swap(0, Ordering::Relaxed),
                dispatches
            );
        }
    }

    #[test]
    fn a_dispatched_flush_owns_the_lease_and_cleanup_after_cancellation() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("attachments");
            let writer = LocalAttachmentWriter::open(root.clone()).await.unwrap();
            let mut sink = start(&writer).await;
            let (release, hold) = std::sync::mpsc::channel();
            let blocker = tokio::task::spawn_blocking(move || hold.recv());
            let chunk = vec![1; 64 * 1024];
            assert_waiting(async {
                for _ in 0..9 {
                    sink.write_chunk(&chunk).await.unwrap();
                }
            })
            .await;
            drop(sink);
            let available = writer.store.live_sinks.available_permits();
            release.send(()).unwrap();
            blocker.await.unwrap().unwrap();
            tokio::task::spawn_blocking(|| {}).await.unwrap();
            assert_eq!(staged_count(&root), 0);
            assert_eq!(available, MAXIMUM_LIVE_STAGING_SINKS - 1);
            assert_eq!(
                writer.store.live_sinks.available_permits(),
                MAXIMUM_LIVE_STAGING_SINKS
            );
        });
    }

    #[tokio::test]
    async fn idle_reopen_and_cancel_leave_publication_state_absent() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("attachments");
        let staging = root.join(".staging");
        let marker = staging.join(PUBLISH_LOCK_NAME);
        let writer = LocalAttachmentWriter::open(root.clone()).await.unwrap();
        // A concurrent fork can retain the open file description until exec.
        #[cfg(unix)]
        let _inherited = writer.store.staging_lease.try_clone().unwrap();
        drop(writer);
        let orphan = staging.join(".upload.42.1.tmp");
        std::fs::write(&orphan, b"orphan").unwrap();
        drop(LocalAttachmentWriter::open(root.clone()).await.unwrap());
        assert!(!orphan.try_exists().unwrap());
        let writer = LocalAttachmentWriter::open(root).await.unwrap();
        let sink = writer
            .begin_publish(FilePublishOptions::new("a.txt").unwrap(), None)
            .await
            .unwrap();
        drop(sink);
        assert!(!marker.try_exists().unwrap());
    }

    #[tokio::test]
    async fn publication_and_aliases_stay_in_the_original_files_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("attachments");
        let files = root.join("files");
        let saved = temp.path().join("saved");
        std::fs::create_dir(&saved).unwrap();
        let writer = LocalAttachmentWriter::open(root).await.unwrap();
        std::fs::rename(&files, saved.join("files")).unwrap();
        std::fs::create_dir(&files).unwrap();
        let reader = LocalAttachmentReader::open(saved).await.unwrap();
        for name in ["a.txt", "b.txt"] {
            let file = writer
                .publish_bytes(FilePublishOptions::new(name).unwrap(), b"reopen")
                .await
                .unwrap();
            reader.verify(&file).await.unwrap();
        }
        assert_eq!(std::fs::read_dir(files).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn shared_files_cannot_supply_writer_or_publication_locks() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("attachments");
        let staging = root.join(".staging");
        let other = temp.path().join("other");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(&other, b"original").unwrap();
        std::fs::hard_link(&other, staging.join(STAGING_LOCK_NAME)).unwrap();
        assert!(LocalAttachmentWriter::open(root.clone()).await.is_err());
        std::fs::remove_file(staging.join(STAGING_LOCK_NAME)).unwrap();
        let writer = LocalAttachmentWriter::open(root).await.unwrap();
        std::fs::hard_link(&other, staging.join(PUBLISH_LOCK_NAME)).unwrap();
        let result = writer
            .publish_bytes(FilePublishOptions::new("a.txt").unwrap(), b"data")
            .await;
        assert!(result.is_err());
        assert_eq!(std::fs::read(other).unwrap(), b"original");
    }

    #[tokio::test]
    async fn reopening_preserves_a_sink_after_its_writer_drops() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("attachments");
        let writer = LocalAttachmentWriter::open(root.clone()).await.unwrap();
        let mut sink = start(&writer).await;
        sink.write_chunk(&vec![1; WRITE_COALESCE_BYTES + 1])
            .await
            .unwrap();
        drop(writer);
        assert_eq!(staged_count(&root), 1);
        let _peer = LocalAttachmentWriter::open(root.clone()).await.unwrap();
        assert_eq!(staged_count(&root), 1);
        let published = sink.finish().await.unwrap();
        assert_eq!(staged_count(&root), 0);
        let reader = LocalAttachmentReader::open(root).await.unwrap();
        reader.verify(&published).await.unwrap();
    }

    #[tokio::test]
    async fn an_existing_name_or_alias_must_match_the_digest_before_reuse() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("attachments");
        let writer = LocalAttachmentWriter::open(root.clone()).await.unwrap();
        let reader = LocalAttachmentReader::open(root).await.unwrap();
        let options = |name: &str| FilePublishOptions::new(name).unwrap();
        let original = writer
            .publish_bytes(options("one.txt"), b"one")
            .await
            .unwrap();
        let path = reader.local_path(&original).unwrap();
        std::fs::write(&path, b"two").unwrap();
        for name in ["one.txt", "new.txt"] {
            assert!(
                matches!(
                    writer.publish_bytes(options(name), b"one").await,
                    Err(MediaError::Corrupt(_))
                ),
                "{name}"
            );
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        assert!(!path.with_file_name("new.txt").exists());
    }

    #[tokio::test]
    async fn buffered_retries_and_aliases_reuse_the_stored_file_at_quota() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("attachments");
        let writer = LocalAttachmentWriter::open_with_limits(LocalAttachmentWriterConfig {
            root: root.clone(),
            maximum_store_bytes: None,
            maximum_objects: Some(1),
        })
        .await
        .unwrap();
        let reader = LocalAttachmentReader::open(root.clone()).await.unwrap();
        let data = vec![57; WRITE_COALESCE_BYTES];
        let options = |name: &str| FilePublishOptions::new(name).unwrap();
        let file = writer.publish_bytes(options("a"), &data).await.unwrap();
        assert_eq!(writer.store.flush_tasks.swap(0, Ordering::Relaxed), 1);

        let retry = writer.publish_bytes(options("a"), &data).await.unwrap();
        assert_eq!(retry, file);
        let alias = writer.publish_bytes(options("b"), &data).await.unwrap();
        reader.verify(&alias).await.unwrap();
        assert_eq!(writer.store.flush_tasks.load(Ordering::Relaxed), 0);
        assert!(matches!(
            writer.publish_bytes(options("c"), b"extra").await,
            Err(MediaError::AdmissionFull(_))
        ));
        assert_eq!(staged_count(&root), 0);
    }

    #[tokio::test]
    async fn an_exact_streamed_retry_skips_the_final_staging_write() {
        let temp = tempfile::tempdir().unwrap();
        let writer = LocalAttachmentWriter::open(temp.path().to_owned())
            .await
            .unwrap();
        let data = vec![11; WRITE_COALESCE_BYTES + 1];
        let options = FilePublishOptions::new("large.bin").unwrap();
        let original = writer.publish_bytes(options.clone(), &data).await.unwrap();
        assert_eq!(writer.store.flush_tasks.swap(0, Ordering::Relaxed), 2);
        assert_eq!(
            writer.publish_bytes(options, &data).await.unwrap(),
            original
        );
        assert_eq!(writer.store.flush_tasks.load(Ordering::Relaxed), 1);
        assert_eq!(staged_count(temp.path()), 0);
    }

    #[tokio::test]
    async fn exact_retries_still_work_at_the_alias_limit() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("attachments");
        let writer = LocalAttachmentWriter::open(root.clone()).await.unwrap();
        let reader = LocalAttachmentReader::open(root).await.unwrap();
        let original = writer
            .publish_bytes(FilePublishOptions::new("one.txt").unwrap(), b"one")
            .await
            .unwrap();
        let path = reader.local_path(&original).unwrap();
        for n in 1..MAXIMUM_ALIASES_PER_OBJECT {
            std::fs::hard_link(&path, path.with_file_name(n.to_string())).unwrap();
        }
        let retry = writer
            .publish_bytes(FilePublishOptions::new("one.txt").unwrap(), b"one")
            .await
            .unwrap();
        assert_eq!(retry, original);
        assert!(matches!(
            writer
                .publish_bytes(FilePublishOptions::new("overflow.txt").unwrap(), b"one")
                .await,
            Err(MediaError::AdmissionFull(_))
        ));
        assert!(!path.with_file_name("overflow.txt").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn retry_after_an_unknown_link_rechecks_the_publication_chain() {
        use std::os::unix::fs::MetadataExt as _;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("attachments");
        let writer = LocalAttachmentWriter::open(root.clone()).await.unwrap();
        let upload = || {
            let mut upload = Upload::start(&writer.store, Some(4)).unwrap();
            upload.buffer.extend_from_slice(b"test");
            upload
        };
        let id = hex::encode(Sha256::digest(b"test"));
        let reference = FileRef::new(MediaId::new(&id).unwrap(), "proof.txt", 4).unwrap();
        let files = root.join("files");
        let shard = files.join(&id[..2]);
        let digest = shard.join(&id);
        assert!(matches!(
            upload().publish(FilePublishOptions::new("proof.txt").unwrap(), 4, |_| {
                Err(std::io::Error::other("injected directory sync failure"))
            }),
            Err(MediaError::Api(rsi_api_protocol::ApiError::OutcomeUnknown))
        ));
        assert_eq!(std::fs::read(digest.join("proof.txt")).unwrap(), b"test");
        let mut synced = Vec::new();
        let peer = writer
            .store
            .staging_dir
            .open_lock_file(Path::new(PUBLISH_LOCK_NAME))
            .unwrap();
        let retried = upload()
            .publish(FilePublishOptions::new("proof.txt").unwrap(), 4, |dir| {
                let _quota = writer
                    .store
                    .quota()
                    .unwrap()
                    .usage
                    .try_lock()
                    .expect("publication lock released before receipt");
                peer.try_lock().expect("shared quota file released");
                peer.unlock()?;
                synced.push(dir.dir_metadata()?.ino());
                Ok(())
            })
            .unwrap();
        assert_eq!(retried, reference);
        assert_eq!(writer.store.flush_tasks.load(Ordering::Relaxed), 1);
        assert_eq!(
            synced,
            [digest, shard, files].map(|path| std::fs::metadata(path).unwrap().ino())
        );
    }

    #[tokio::test]
    async fn failed_new_link_invalidates_usage_and_leaves_capacity_for_retry() {
        let temp = tempfile::tempdir().unwrap();
        let config = LocalAttachmentWriterConfig {
            root: temp.path().join("attachments"),
            maximum_store_bytes: Some(1),
            maximum_objects: Some(1),
        };
        let writer = LocalAttachmentWriter::open_with_limits(config.clone())
            .await
            .unwrap();
        let peer = LocalAttachmentWriter::open_with_limits(config.clone())
            .await
            .unwrap();
        let marker = config.root.join(".staging").join(PUBLISH_LOCK_NAME);
        let first = FileRef::new(
            MediaId::new(hex::encode(Sha256::digest(b"a"))).unwrap(),
            "a.txt",
            1,
        )
        .unwrap();
        assert!(
            writer
                .store
                .install(Path::new("missing.tmp"), &first)
                .is_err()
        );
        let interrupted = std::fs::read(&marker).unwrap();
        assert_eq!(interrupted.len(), 8);
        let options = FilePublishOptions::new("b.txt").unwrap();
        let bytes = peer.publish_bytes(options.clone(), b"b").await.unwrap();
        let published = std::fs::read(&marker).unwrap();
        assert_ne!(published, interrupted);
        assert_eq!(
            writer.publish_bytes(options.clone(), b"b").await.unwrap(),
            bytes
        );
        assert_eq!(std::fs::read(&marker).unwrap(), published);
        assert!(matches!(
            writer.publish_bytes(options, b"a").await,
            Err(MediaError::AdmissionFull(_))
        ));
    }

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
        let marker = root.join(".staging").join(PUBLISH_LOCK_NAME);
        assert!(!marker.try_exists().unwrap());

        // 1. Fragmented small chunks coalesce into <= 1 blocking flush for a 120 KiB payload.
        let payload_one = vec![0x5a_u8; 120 * 1024];
        let mut sink = writer_a
            .begin_publish(
                FilePublishOptions::new("alpha.bin").unwrap(),
                Some(payload_one.len() as u64),
            )
            .await
            .unwrap();
        for small_slice in payload_one.chunks(371) {
            sink.write_chunk(small_slice).await.unwrap();
        }
        assert_eq!(
            writer_a.store.flush_tasks.load(Ordering::Relaxed),
            0,
            "120 KiB fragmented chunks must stay inside the 512 KiB coalescing buffer before finish"
        );
        let ref_alpha = sink.finish().await.unwrap();
        let first_generation = std::fs::read(&marker).unwrap();
        assert_eq!(first_generation.len(), 8);
        assert_eq!(writer_a.store.flush_tasks.load(Ordering::Relaxed), 1);

        // 2. Second alias for the same digest from a SEPARATE writer instance links to the SAME physical inode!
        let ref_beta = writer_b
            .publish_bytes(FilePublishOptions::new("beta.bin").unwrap(), &payload_one)
            .await
            .unwrap();
        assert_eq!(ref_alpha.id(), ref_beta.id());
        assert_eq!(std::fs::read(&marker).unwrap(), first_generation);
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
                FilePublishOptions::new("race1.bin").unwrap(),
                Some(p2.len() as u64),
            )
            .await
            .unwrap();
        let mut s3 = writer_b
            .begin_publish(
                FilePublishOptions::new("race2.bin").unwrap(),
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
            .publish_bytes(FilePublishOptions::new("tiny.bin").unwrap(), b"1")
            .await;
        assert!(matches!(third, Err(MediaError::AdmissionFull(_))));
    }
}
