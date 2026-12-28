//! Shared descriptor-relative immutable object publication and reads.
use super::{
    ByteBudget, File, MediaError, MediaId, MediaRef, ObjectHeader, Ordering, Path, PathBuf, Result,
    StoredMedia, TEMP_SEQUENCE, decode_object, publication_unknown, read_error, read_opened_file,
};
use rsi_files_native_fs as native;
use std::collections::VecDeque;
use std::io::{self, Write as _};
use std::sync::Mutex;

const MAXIMUM_VERIFIED_MEDIA_ENTRIES: usize = 128;
const MAXIMUM_VERIFIED_MEDIA_BYTES: usize = 8 * 1024 * 1024;

#[cfg(unix)]
type Namespace = native::Directory;
#[cfg(windows)]
type Namespace = native::NamespaceLease;

#[derive(Clone, Debug)]
struct CachedMedia {
    stamp: native::FileStamp,
    file_bytes: usize,
    reference: MediaRef,
    body: bytes::Bytes,
}

#[derive(Debug, Default)]
struct VerifiedMediaCacheState {
    entries: VecDeque<(MediaId, CachedMedia)>,
    total_bytes: usize,
    #[cfg(test)]
    hits: u64,
    #[cfg(test)]
    misses: u64,
}

#[derive(Debug, Default)]
pub(super) struct VerifiedMediaCache(Mutex<VerifiedMediaCacheState>);

impl VerifiedMediaCache {
    fn get(&self, id: &MediaId, stamp: &native::FileStamp) -> Option<CachedMedia> {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let idx = state.entries.iter().position(|(key, _)| key == id)?;
        if &state.entries[idx].1.stamp != stamp {
            if let Some((_, old)) = state.entries.remove(idx) {
                state.total_bytes = state.total_bytes.saturating_sub(old.body.len());
            }
            return None;
        }
        let item = state.entries.remove(idx)?;
        let cached = item.1.clone();
        state.entries.push_back(item);
        #[cfg(test)]
        {
            state.hits = state.hits.saturating_add(1);
        }
        Some(cached)
    }

    fn insert(&self, id: MediaId, entry: CachedMedia) {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(test)]
        {
            state.misses = state.misses.saturating_add(1);
        }
        let len = entry.body.len();
        if len > MAXIMUM_VERIFIED_MEDIA_BYTES {
            return;
        }
        if let Some(existing) = state.entries.iter().position(|(key, _)| key == &id)
            && let Some((_, old)) = state.entries.remove(existing)
        {
            state.total_bytes = state.total_bytes.saturating_sub(old.body.len());
        }
        while state.entries.len() >= MAXIMUM_VERIFIED_MEDIA_ENTRIES
            || state.total_bytes.saturating_add(len) > MAXIMUM_VERIFIED_MEDIA_BYTES
        {
            let Some((_, evicted)) = state.entries.pop_front() else {
                break;
            };
            state.total_bytes = state.total_bytes.saturating_sub(evicted.body.len());
        }
        state.total_bytes = state.total_bytes.saturating_add(len);
        state.entries.push_back((id, entry));
    }

    fn evict(&self, id: &MediaId) {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = state.entries.iter().position(|(key, _)| key == id)
            && let Some((_, old)) = state.entries.remove(existing)
        {
            state.total_bytes = state.total_bytes.saturating_sub(old.body.len());
        }
    }

    #[cfg(test)]
    pub(super) fn stats(&self) -> (u64, u64, usize) {
        let state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (state.hits, state.misses, state.entries.len())
    }
}

struct CachedMediaOwner {
    data: bytes::Bytes,
    _reservation: rsi_api_protocol::ByteReservation,
}

impl AsRef<[u8]> for CachedMediaOwner {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

#[derive(Debug)]
pub(super) struct Store {
    pub(super) objects: native::Directory,
    #[cfg(unix)]
    pub(super) ancestry_synced: std::sync::atomic::AtomicBool,
    pub(super) verified_cache: VerifiedMediaCache,
    #[cfg(windows)]
    pub(super) objects_namespace: Namespace,
    #[cfg(windows)]
    pub(super) _root_namespace: Namespace,
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "Result::map_err consumes the native error."
)]
pub(super) fn io_error(error: io::Error) -> MediaError {
    if native::is_link_rejection(&error) {
        MediaError::Corrupt("Media path contains a link or non-directory".into())
    } else {
        MediaError::Io(error.to_string())
    }
}

pub(super) fn acquire_root(path: &Path, create: bool) -> Result<(PathBuf, native::Directory)> {
    let root = native::resolve_absolute_root_alias(path, create).map_err(io_error)?;
    let directory = if create {
        native::create_absolute_directory_no_follow(&root)
    } else {
        native::open_absolute_directory_no_follow(&root)
    }
    .map_err(io_error)?;
    Ok((root, directory))
}

pub(super) fn create_directory(
    parent: &native::Directory,
    name: &std::ffi::OsStr,
) -> Result<native::Directory> {
    match native::create_directory_no_follow(parent, name) {
        Ok(directory) => Ok(directory),
        Err(native::DirectoryCreationError::NotCreated(error))
            if error.kind() == io::ErrorKind::AlreadyExists =>
        {
            native::open_relative_directory_no_follow(parent, Path::new(name)).map_err(io_error)
        }
        Err(
            native::DirectoryCreationError::NotCreated(error)
            | native::DirectoryCreationError::Created(error),
        ) => Err(io_error(error)),
    }
}

pub(super) fn directory(parent: &native::Directory, name: &str) -> Result<native::Directory> {
    let directory = create_directory(parent, name.as_ref())?;
    #[cfg(unix)]
    super::unix::make_private(&directory)?;
    #[cfg(windows)]
    directory.verify_private().map_err(io_error)?;
    Ok(directory)
}

impl Store {
    fn namespace(&self) -> &Namespace {
        #[cfg(unix)]
        {
            &self.objects
        }
        #[cfg(windows)]
        {
            &self.objects_namespace
        }
    }

    pub(super) fn get(&self, id: &MediaId, reads: &ByteBudget) -> Result<StoredMedia> {
        let shard =
            native::open_relative_directory_no_follow(&self.objects, Path::new(&id.as_str()[..2]))
                .map_err(|e| object_read_error(&e, id))?;
        read(&shard, id, reads, &self.verified_cache)
    }

    pub(super) fn put(&self, media: &StoredMedia, reads: &ByteBudget) -> Result<()> {
        self.put_with_sync(media, reads, Namespace::sync_all)
    }

    pub(super) fn put_with_sync(
        &self,
        media: &StoredMedia,
        reads: &ByteBudget,
        mut sync: impl FnMut(&Namespace) -> io::Result<()>,
    ) -> Result<()> {
        #[cfg(unix)]
        if !self.ancestry_synced.load(Ordering::Relaxed) {
            // Concurrent first writers may both flush. Only a completed walk
            // covers later publications, and there is no shared payload.
            self.objects.sync_parent_entries().map_err(io_error)?;
            self.ancestry_synced.store(true, Ordering::Relaxed);
        }
        let id = &media.reference.id;
        let shard = directory(&self.objects, &id.as_str()[..2])?;
        #[cfg(windows)]
        let pinned = shard.pin_namespace().map_err(io_error)?;
        #[cfg(windows)]
        let namespace = &pinned;
        #[cfg(unix)]
        let namespace = &shard;
        match read(&shard, id, reads, &self.verified_cache) {
            Ok(existing) => {
                verify_existing(&existing, media)?;
                return sync(namespace)
                    .and_then(|()| sync(self.namespace()))
                    .map_err(|_| publication_unknown());
            }
            Err(MediaError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
        let header = serde_json::to_vec(&ObjectHeader::from(&media.reference))
            .map_err(|e| MediaError::Io(e.to_string()))?;
        let (staging, mut file) = staging(&shard, id)?;
        let result = (|| {
            file.write_all(&header)
                .and_then(|()| file.write_all(b"\n"))
                .and_then(|()| file.write_all(&media.bytes))
                .and_then(|()| file.sync_all())
                .map_err(io_error)?;
            drop(file);
            match namespace.link_child(&shard, &staging, &object_name(id)) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    let existing = read(&shard, id, reads, &self.verified_cache)?;
                    verify_existing(&existing, media)?;
                }
                Err(e) => return Err(io_error(e)),
            }
            namespace
                .remove_child(&staging)
                .map_err(|_| publication_unknown())?;
            sync(namespace)
                .and_then(|()| sync(self.namespace()))
                .map_err(|_| publication_unknown())
        })();
        if result.is_err() {
            let _ = namespace.remove_child(&staging);
        }
        result
    }
}

fn object_name(id: &MediaId) -> PathBuf {
    format!("{id}.rsi-media").into()
}

fn read(
    shard: &native::Directory,
    id: &MediaId,
    reads: &ByteBudget,
    cache: &VerifiedMediaCache,
) -> Result<StoredMedia> {
    let file = native::open_relative_file_no_follow(shard, &object_name(id))
        .map_err(|e| object_read_error(&e, id))?;
    let stamp = native::file_stamp(&file).map_err(|e| object_read_error(&e, id))?;
    if let Some(cached) = cache.get(id, &stamp) {
        let reservation = reads
            .reserve(cached.file_bytes)
            .map_err(|_| MediaError::AdmissionFull("local Media read bytes".into()))?;
        let bytes = bytes::Bytes::from_owner(CachedMediaOwner {
            data: cached.body,
            _reservation: reservation,
        });
        return Ok(StoredMedia {
            reference: cached.reference,
            bytes,
        });
    }
    let media = match decode_object(
        read_opened_file(file, id, reads, super::MAXIMUM_ENVELOPE_BYTES)?,
        id,
    ) {
        Ok(media) => media,
        Err(err) => {
            cache.evict(id);
            return Err(err);
        }
    };
    if let Ok(file_bytes) = usize::try_from(stamp.len) {
        cache.insert(
            id.clone(),
            CachedMedia {
                stamp,
                file_bytes,
                reference: media.reference.clone(),
                body: bytes::Bytes::copy_from_slice(&media.bytes),
            },
        );
    }
    Ok(media)
}

fn verify_existing(existing: &StoredMedia, expected: &StoredMedia) -> Result<()> {
    if existing.reference != expected.reference || existing.bytes != expected.bytes {
        return Err(MediaError::Corrupt(
            "existing MediaId has different content".into(),
        ));
    }
    Ok(())
}

fn staging(shard: &native::Directory, id: &MediaId) -> Result<(PathBuf, File)> {
    for _ in 0..64 {
        let sequence = TEMP_SEQUENCE
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
            .map_err(|_| MediaError::Io("Media staging sequence exhausted".into()))?;
        let name = PathBuf::from(format!(".{id}.{}.{sequence}.tmp", std::process::id()));
        match native::create_relative_private_file_no_follow(shard, &name) {
            Ok(file) => return Ok((name, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(io_error(e)),
        }
    }
    Err(MediaError::Io(
        "Media staging collision limit exceeded".into(),
    ))
}

fn object_read_error(error: &io::Error, id: &MediaId) -> MediaError {
    if native::is_link_rejection(error) {
        MediaError::Corrupt("Media path contains a link or non-directory".into())
    } else {
        read_error(error, id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest as _, Sha256};

    #[test]
    #[ignore = "opt-in process-exit probe of private staging residue"]
    fn interrupted_staging_survives_restart() {
        const CHILD_ROOT: &str = "RSI_MEDIA_STAGING_CRASH_ROOT";
        let bytes = bytes::Bytes::from_static(b"isolated interrupted media publication");
        let id = MediaId::new(hex::encode(Sha256::digest(&bytes))).unwrap();
        if let Some(root) = std::env::var_os(CHILD_ROOT) {
            let store = Store::open(Path::new(&root)).unwrap();
            let shard = directory(&store.objects, &id.as_str()[..2]).unwrap();
            // Stop at the actual staging primitive, before put can publish or clean up.
            let (_, mut file) = staging(&shard, &id).unwrap();
            file.write_all(&bytes).unwrap();
            file.sync_all().unwrap();
            std::process::exit(87);
        }
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("media");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native::tests::interrupted_staging_survives_restart",
                "--ignored",
            ])
            .env(CHILD_ROOT, &root)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(87));
        let shard = root.join("objects").join(&id.as_str()[..2]);
        let entries = std::fs::read_dir(&shard)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(entries.len(), 1);
        let residue = &entries[0];
        assert_eq!(residue.extension().unwrap(), "tmp");
        assert_eq!(std::fs::read(residue).unwrap(), bytes);
        let media = StoredMedia {
            reference: super::super::MediaRef {
                id: id.clone(),
                mime: "image/png".into(),
                bytes: bytes.len() as u64,
                width: 1,
                height: 1,
            },
            bytes,
        };
        let store = Store::open(&root).unwrap();
        let budget = ByteBudget::default();
        assert!(matches!(
            store.get(&id, &budget),
            Err(MediaError::NotFound(_))
        ));
        store.put(&media, &budget).unwrap();
        assert_eq!(store.get(&id, &budget).unwrap().bytes, media.bytes);
        assert!(
            residue.is_file(),
            "restart must not delete a possibly live writer's file"
        );
        eprintln!(
            "staging_residue files=1 bytes={} retry=readable",
            media.bytes.len()
        );
    }

    #[test]
    fn verified_media_cache_hits_unchanged_objects_preserves_budget_and_detects_corruption() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("media");
        let bytes = bytes::Bytes::from_static(b"cached immutable media payload bytes");
        let id = MediaId::new(hex::encode(Sha256::digest(&bytes))).unwrap();
        let media = StoredMedia {
            reference: super::super::MediaRef {
                id: id.clone(),
                mime: "image/png".into(),
                bytes: bytes.len() as u64,
                width: 1,
                height: 1,
            },
            bytes: bytes.clone(),
        };
        let store = Store::open(&root).unwrap();
        let budget = ByteBudget::default();
        store.put(&media, &budget).unwrap();
        let path = super::super::object_path(&root, &id);
        let file_bytes = usize::try_from(std::fs::metadata(&path).unwrap().len()).unwrap();

        let first = store.get(&id, &budget).unwrap();
        assert_eq!(first.bytes, bytes);
        assert_eq!(budget.used(), file_bytes);
        assert_eq!(store.verified_cache.stats(), (0, 1, 1));
        drop(first);
        assert_eq!(budget.used(), 0);

        // Second read hits the verified cache, charges exact envelope bytes while live, and releases on drop.
        let second = store.get(&id, &budget).unwrap();
        assert_eq!(second.bytes, bytes);
        assert_eq!(budget.used(), file_bytes);
        assert_eq!(store.verified_cache.stats(), (1, 1, 1));
        let slice = second.bytes.slice(0..4);
        drop(second);
        assert_eq!(budget.used(), file_bytes);
        drop(slice);
        assert_eq!(budget.used(), 0);

        // In-place corruption with same length + bumped mtime invalidates cache and fails closed!
        let mut raw = std::fs::read(&path).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0xFF;
        std::fs::write(&path, &raw).unwrap();
        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(10);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(future)
            .unwrap();
        assert!(matches!(
            store.get(&id, &budget),
            Err(MediaError::Corrupt(_))
        ));
        assert_eq!(store.verified_cache.stats().2, 0);
        assert_eq!(budget.used(), 0);

        // Cold reopen starts with an empty verified cache and rejects disk corruption immediately.
        let cold = Store::open(&root).unwrap();
        assert!(matches!(
            cold.get(&id, &budget),
            Err(MediaError::Corrupt(_))
        ));
    }
}
