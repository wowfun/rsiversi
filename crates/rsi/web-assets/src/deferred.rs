//! Workbench bytes admitted with the generation, retained on first delivery.

use super::{
    AdmittedFile, AssetDirectory, AssetError, AssetResult, SharedAssetPool, asset_metadata,
    check_eof, io_error, open_file, read_asset_bytes,
};
use rsi_api_protocol::{ApiError, RetainedBytes};
use sha2::{Digest as _, Sha256};
use std::{fs::File, io::Read, path::Path, sync::Arc};
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
pub(super) enum AssetFile {
    Resident(Arc<AdmittedFile>),
    Deferred(Arc<DeferredAsset>),
}

#[derive(Debug)]
pub(super) struct DeferredAsset {
    source: Source,
    size: usize,
    digest: [u8; 32],
    pool: SharedAssetPool,
    loaded: OnceCell<Arc<AdmittedFile>>,
}

#[derive(Debug)]
pub(super) enum Source {
    Directory {
        directory: Arc<AssetDirectory>,
        name: String,
    },
    Tree {
        file: Arc<File>,
        offset: u64,
    },
}

pub(super) fn cold(path: &str) -> bool {
    let path = path.strip_prefix("document/").unwrap_or(path);
    Path::new(path).extension().is_some_and(|ext| {
        ext.eq_ignore_ascii_case("map")
            || ext.eq_ignore_ascii_case("woff2")
            || ext.eq_ignore_ascii_case("woff")
            || ext.eq_ignore_ascii_case("ttf")
            || ext.eq_ignore_ascii_case("txt")
            || ext.eq_ignore_ascii_case("md")
    }) || path.starts_with("assets/chunks/")
        || path.starts_with("assets/vendor/")
        || matches!(
            path,
            "preview-local.html"
                | "preview-online.html"
                | "plugin-sandbox.html"
                | "assets/preview-layout.js"
                | "assets/preview-xls.js"
                | "assets/chat-import.js"
                | "assets/kernel/i18n-zh.js"
        )
}

fn named_map_digest(name: &str) -> Option<[u8; 32]> {
    let stem = name.strip_suffix(".map")?.rsplit('/').next()?;
    hex::FromHex::from_hex(stem.strip_prefix("sha256-")?).ok()
}

fn map_size(directory: &AssetDirectory, name: &str) -> AssetResult<usize> {
    // statat's no-follow flag only protects the last component.
    #[cfg(unix)]
    if !name.contains('/') {
        use rustix::fs::{AtFlags, FileType, statat};
        let stat = statat(directory, name, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|error| io_error(error.into()))?;
        return super::asset_size(
            FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile,
            stat.st_size.cast_unsigned(),
        );
    }
    let file = open_file(directory, name).map_err(io_error)?;
    Ok(asset_metadata(&file)?.0)
}

impl super::DirectoryReader<'_> {
    pub(super) fn open(
        &mut self,
        directory: &Arc<AssetDirectory>,
        name: &str,
        defer: bool,
        stop: Option<&CancellationToken>,
    ) -> AssetResult<AssetFile> {
        use super::StampedFile;

        let source = || Source::Directory {
            directory: Arc::clone(directory),
            name: name.to_owned(),
        };
        // A filename supplies an expectation, never a verified stamp for a hard link.
        if defer && let Some(digest) = named_map_digest(name) {
            let size = map_size(directory, name)?;
            return Ok(AssetFile::deferred(source(), size, digest, self.pool));
        }
        let file = open_file(directory, name).map_err(io_error)?;
        let (size, metadata) = asset_metadata(&file)?;
        let Some(stamp) = super::alias_stamp(&metadata) else {
            return AssetFile::admit(file, size, defer.then(source), self.pool, stop);
        };
        let stamps = self.stamps.get_or_insert_with(|| {
            std::mem::take(
                &mut *self
                    .pool
                    .by_stamp
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            )
        });
        if let Some(entry) = stamps.get_mut(&stamp) {
            match entry {
                StampedFile::Resident(weak) => {
                    if let Some(resident) = weak.upgrade() {
                        return Ok(if defer {
                            AssetFile::deferred(source(), size, resident.digest, self.pool)
                        } else {
                            AssetFile::Resident(resident)
                        });
                    }
                }
                StampedFile::Deferred(weak) if defer => {
                    if let Some(previous) = weak.upgrade() {
                        let asset = DeferredAsset::new(source(), size, previous.digest, self.pool);
                        *weak = Arc::downgrade(&asset);
                        return Ok(AssetFile::Deferred(asset));
                    }
                }
                StampedFile::Deferred(_) => {}
            }
        }
        let admitted = AssetFile::admit(file, size, defer.then(source), self.pool, stop)?;
        stamps.insert(
            stamp,
            match &admitted {
                AssetFile::Resident(file) => StampedFile::Resident(Arc::downgrade(file)),
                AssetFile::Deferred(file) => StampedFile::Deferred(Arc::downgrade(file)),
            },
        );
        Ok(admitted)
    }
}

impl AssetFile {
    pub(super) fn admit(
        mut file: impl Read,
        size: usize,
        source: Option<Source>,
        pool: &SharedAssetPool,
        stop: Option<&CancellationToken>,
    ) -> AssetResult<Self> {
        let Some(source) = source else {
            return read_asset_bytes(file, size, pool, stop).map(Self::Resident);
        };
        let mut hash = Sha256::new();
        let mut scratch = [0; 16 * 1024];
        let mut remaining = size;
        rsi_counters::observe!(Hashing);
        while remaining != 0 {
            if stop.is_some_and(CancellationToken::is_cancelled) {
                return Err(AssetError::Closed);
            }
            let count = remaining.min(scratch.len());
            file.read_exact(&mut scratch[..count]).map_err(io_error)?;
            hash.update(&scratch[..count]);
            remaining -= count;
        }
        check_eof(&mut file)?;
        Ok(Self::deferred(source, size, hash.finalize().into(), pool))
    }

    pub(super) fn deferred(
        source: Source,
        size: usize,
        digest: [u8; 32],
        pool: &SharedAssetPool,
    ) -> Self {
        Self::Deferred(DeferredAsset::new(source, size, digest, pool))
    }

    pub(super) fn digest(&self) -> [u8; 32] {
        match self {
            Self::Resident(file) => file.digest,
            Self::Deferred(file) => file.digest,
        }
    }

    pub(super) fn update(&self, aggregate: &mut Sha256, path: &str) {
        let size = match self {
            Self::Resident(file) => file.bytes.len(),
            Self::Deferred(file) => file.size,
        };
        aggregate.update((path.len() as u64).to_le_bytes());
        aggregate.update(path.as_bytes());
        aggregate.update((size as u64).to_le_bytes());
        aggregate.update(self.digest());
    }

    pub(super) fn resident(&self) -> &RetainedBytes {
        let Self::Resident(file) = self else {
            unreachable!("the index and renderer catalog are always resident")
        };
        &file.bytes
    }

    pub(super) async fn bytes(&self) -> rsi_api_protocol::Result<RetainedBytes> {
        let file = match self {
            Self::Resident(file) => file,
            Self::Deferred(asset) => {
                asset
                    .loaded
                    .get_or_try_init(|| {
                        let asset = Arc::clone(asset);
                        async move {
                            tokio::task::spawn_blocking(move || asset.load())
                                .await
                                .map_err(|_| ApiError::Unavailable)?
                                .map_err(|_| ApiError::Unavailable)
                        }
                    })
                    .await?
            }
        };
        Ok(file.bytes.clone())
    }
}

impl DeferredAsset {
    fn new(source: Source, size: usize, digest: [u8; 32], pool: &SharedAssetPool) -> Arc<Self> {
        Arc::new(Self {
            source,
            size,
            digest,
            pool: pool.clone(),
            loaded: OnceCell::new(),
        })
    }

    fn load(&self) -> AssetResult<Arc<AdmittedFile>> {
        let loaded = match &self.source {
            Source::Directory { directory, name } => {
                let file = open_file(directory, name).map_err(io_error)?;
                if asset_metadata(&file)?.0 != self.size {
                    return Err(AssetError::Invalid("changed Web asset length".into()));
                }
                read_asset_bytes(file, self.size, &self.pool, None)?
            }
            Source::Tree { file, offset } => {
                let range = TreeReader {
                    file,
                    offset: *offset,
                }
                .take(self.size as u64);
                read_asset_bytes(range, self.size, &self.pool, None)?
            }
        };
        if loaded.digest != self.digest {
            return Err(AssetError::Invalid("changed Web asset digest".into()));
        }
        Ok(loaded)
    }
}

// Concurrent reads from the pinned archive must not share a seek position.
struct TreeReader<'a> {
    file: &'a File,
    offset: u64,
}
impl Read for TreeReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        #[cfg(unix)]
        let read = std::os::unix::fs::FileExt::read_at(self.file, buf, self.offset)?;
        #[cfg(windows)]
        let read = std::os::windows::fs::FileExt::seek_read(self.file, buf, self.offset)?;
        self.offset += read as u64;
        Ok(read)
    }
}

#[test]
fn changed_bytes_resume_after_the_first_mismatch_with_one_exact_reservation() {
    let size = 144 * 1024 + 11;
    let pool = SharedAssetPool::with_budget(rsi_api_protocol::ByteBudget::new(2 * size).unwrap());
    let mut data = vec![b'a'; size];
    let first = read_asset_bytes(data.as_slice(), size, &pool, None).unwrap();
    data[19 * 1024] = b'b';
    data[size - 1] = b'c';
    let changed = read_asset_bytes(data.as_slice(), size, &pool, None).unwrap();
    assert_eq!(pool.used(), 2 * size);
    assert_eq!(first.bytes.as_bytes()[19 * 1024], b'a');
    assert_eq!(changed.bytes.as_bytes(), data);
    drop(changed);
    assert!(read_asset_bytes(&data[..size - 1], size, &pool, None).is_err());
    data.push(b'd');
    assert!(read_asset_bytes(data.as_slice(), size, &pool, None).is_err());
    assert_eq!(pool.used(), size);
}

#[test]
fn stopping_between_resident_chunks_releases_the_candidate() {
    const CHUNK: usize = 128 * 1024;
    struct Reader(CancellationToken);
    impl Read for Reader {
        fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
            assert!(!self.0.is_cancelled());
            assert!(bytes.len() <= CHUNK);
            bytes.fill(1);
            self.0.cancel();
            Ok(bytes.len())
        }
    }
    let pool = SharedAssetPool::new();
    let stop = CancellationToken::new();
    let result = read_asset_bytes(Reader(stop.clone()), CHUNK + 1, &pool, Some(&stop));
    assert!(matches!(result, Err(AssetError::Closed)));
    assert_eq!(pool.used(), 0);
}

#[cfg(all(test, unix))]
#[test]
fn overlapping_readers_index_only_aliases_and_keep_sharing_after_a_failed_read() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("first.js"), b"one").unwrap();
    std::fs::write(root.path().join("other.js"), b"two").unwrap();
    for name in ["first.js", "other.js"] {
        std::fs::hard_link(
            root.path().join(name),
            root.path().join(format!("also-{name}")),
        )
        .unwrap();
    }
    std::fs::write(root.path().join("single.js"), b"one").unwrap();
    let directory = Arc::new(super::open_directory(root.path()).unwrap());
    let pool = SharedAssetPool::with_budget(rsi_api_protocol::ByteBudget::new(6).unwrap());
    let mut first = pool.reader();
    let file = first.open(&directory, "first.js", false, None).unwrap();
    let single = first.open(&directory, "single.js", false, None).unwrap();
    assert!(std::ptr::eq(
        single.resident().as_bytes(),
        file.resident().as_bytes()
    ));
    drop(single);
    let mut other = pool.reader();
    let same = other.open(&directory, "first.js", false, None).unwrap();
    let second = other.open(&directory, "other.js", false, None).unwrap();
    assert!(std::ptr::eq(
        file.resident().as_bytes(),
        same.resident().as_bytes()
    ));
    assert_eq!(pool.used(), 6);
    drop(other);
    assert!(first.open(&directory, "missing.js", false, None).is_err());
    drop(first);
    assert_eq!(pool.by_stamp.lock().unwrap().len(), 2);
    drop((file, same, second));
    assert_eq!(pool.used(), 0);
}

#[cfg(all(test, target_os = "linux"))]
#[tokio::test]
async fn digest_named_map_opens_only_on_delivery() {
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
    let root = tempfile::tempdir().unwrap();
    let name = format!("sha256-{:x}.map", Sha256::digest(b"{}"));
    let path = root.path().join(&name);
    std::fs::write(&path, b"{}").unwrap();
    let watch = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(&watch, &path, WatchFlags::OPEN).unwrap();
    let directory = Arc::new(super::open_directory(root.path()).unwrap());
    let pool = SharedAssetPool::with_budget(rsi_api_protocol::ByteBudget::new(2).unwrap());
    let file = pool.reader().open(&directory, &name, true, None).unwrap();
    let mut buffer = [0_u8; 128];
    assert_eq!(
        rustix::io::read(&watch, &mut buffer[..]),
        Err(rustix::io::Errno::AGAIN)
    );
    assert_eq!(file.bytes().await.unwrap().as_bytes(), b"{}");
    assert!(rustix::io::read(&watch, &mut buffer[..]).unwrap() > 0);

    std::os::unix::fs::symlink(root.path(), root.path().join("linked")).unwrap();
    assert!(
        pool.reader()
            .open(&directory, &format!("linked/{name}"), true, None)
            .is_err()
    );
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink("ordinary.map", &path).unwrap();
    std::fs::write(root.path().join("ordinary.map"), b"{}").unwrap();
    assert!(pool.reader().open(&directory, &name, true, None).is_err());
}
