//! Workbench bytes admitted with the generation, retained on first delivery.

use super::{
    AdmittedFile, AssetDirectory, AssetError, AssetResult, SharedAssetPool, asset_metadata,
    asset_size, check_eof, io_error, open_file, read_asset_bytes,
};
use rsi_api_protocol::{ApiError, RetainedBytes};
use sha2::{Digest as _, Sha256};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};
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
        root: PathBuf,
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
                | "assets/icons.svg"
                | "assets/preview-layout.js"
                | "assets/preview-xls.js"
                | "assets/chat-import.js"
                | "assets/mcp-import.js"
        )
}

impl AssetFile {
    pub(super) fn open(
        directory: &Arc<AssetDirectory>,
        root: &Path,
        name: &str,
        defer: bool,
        pool: &SharedAssetPool,
        stop: Option<&CancellationToken>,
    ) -> AssetResult<Self> {
        let file = open_file(directory, root, name).map_err(io_error)?;
        let (size, stamp) = asset_metadata(&file)?;
        if let Some(stamp) = stamp {
            if !defer {
                if let Some(admitted) = pool.lookup_resident_stamp(stamp) {
                    return Ok(Self::Resident(admitted));
                }
            } else if let Some(digest) = pool.lookup_digest_stamp(stamp) {
                let asset = Self::deferred(
                    Source::Directory {
                        directory: Arc::clone(directory),
                        root: root.to_owned(),
                        name: name.to_owned(),
                    },
                    size,
                    digest,
                    pool,
                );
                pool.record_stamp(stamp, &asset);
                return Ok(asset);
            }
        }
        let source = defer.then(|| Source::Directory {
            directory: Arc::clone(directory),
            root: root.to_owned(),
            name: name.to_owned(),
        });
        let admitted = Self::admit(file, size, source, pool, stop)?;
        if let Some(stamp) = stamp {
            pool.record_stamp(stamp, &admitted);
        }
        Ok(admitted)
    }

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
        Self::Deferred(Arc::new(DeferredAsset {
            source,
            size,
            digest,
            pool: pool.clone(),
            loaded: OnceCell::new(),
        }))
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
    pub(super) fn digest(&self) -> [u8; 32] {
        self.digest
    }

    fn load(&self) -> AssetResult<Arc<AdmittedFile>> {
        let loaded = match &self.source {
            Source::Directory {
                directory,
                root,
                name,
            } => {
                let file = open_file(directory, root, name).map_err(io_error)?;
                if asset_size(&file)? != self.size {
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
