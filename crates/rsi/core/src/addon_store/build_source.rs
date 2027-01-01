use super::{NativeAddonError, NativeAddonReceipt, NativeAddonStore, Result, source};
use crate::writer_lock::WriterLock;
use sha2::{Digest as _, Sha256};
use std::{fs::File, os::unix::fs::MetadataExt as _, path::Path};

/// A captured non-executing build declaration with pinned source-directory access.
pub struct NativeAddonBuild {
    source: source::ManifestSource,
    build: source::Build,
    manifest_digest: [u8; 32],
}
impl std::fmt::Debug for NativeAddonBuild {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeAddonBuild")
            .field("id", &self.id())
            .finish_non_exhaustive()
    }
}
impl NativeAddonBuild {
    /// Captures a validated manifest; the output artifact need not exist yet.
    pub fn open(path: &Path) -> Result<Self> {
        let mut source = source::open_manifest(path)?;
        let build = Self::take_build(&mut source.manifest)?;
        let manifest_digest = rsi_counters::observe!(Hashing, Sha256::digest(&source.bytes)).into();
        Ok(Self {
            source,
            build,
            manifest_digest,
        })
    }
    fn take_build(manifest: &mut source::Manifest) -> Result<source::Build> {
        let build = manifest
            .build
            .take()
            .ok_or(NativeAddonError::Invalid("build declaration required"))?;
        if build.command[0].contains('=') {
            return Err(NativeAddonError::Invalid(
                "build executable cannot be an environment assignment",
            ));
        }
        if build
            .watch
            .iter()
            .any(|path| manifest.artifact.starts_with(path))
        {
            return Err(NativeAddonError::Invalid(
                "watch includes the build artifact",
            ));
        }
        Ok(build)
    }
    /// Captured local addon identity.
    pub fn id(&self) -> &super::NativeAddonId {
        &self.source.manifest.id
    }
    /// Whether this declaration supplies explicit inputs for a watch loop.
    pub fn has_watch_inputs(&self) -> bool {
        !self.build.watch.is_empty()
    }
    /// Polls the retained declaration. An incomplete edit can be retried.
    /// A different valid declaration or lost directory authority ends the watch (None).
    pub fn watch_fingerprint(&self) -> Result<Option<String>> {
        if self.check_root().is_err() {
            return Ok(None);
        }
        let bytes = self.current_manifest()?;
        if bytes != self.source.bytes {
            Self::take_build(&mut source::Manifest::parse(&bytes)?)?;
            return Ok(None);
        }
        self.hash_inputs().map(Some)
    }

    /// Hashes the current bounded explicit inputs, rejecting a changed manifest or root.
    pub fn fingerprint(&self) -> Result<String> {
        self.check_root()?;
        if self.current_manifest()? != self.source.bytes {
            return Err(NativeAddonError::Conflict);
        }
        self.hash_inputs()
    }
    fn current_manifest(&self) -> Result<Vec<u8>> {
        let current = rsi_files_native_fs::open_relative_file_no_follow(
            &self.source.manifest_directory,
            self.source
                .path
                .file_name()
                .ok_or(NativeAddonError::Conflict)?
                .as_ref(),
        )?;
        source::bounded_read(current, super::MAXIMUM_NATIVE_ADDON_MANIFEST_BYTES)
    }
    fn hash_inputs(&self) -> Result<String> {
        rsi_counters::observe!(Fingerprinting);
        rsi_counters::observe!(Hashing);
        let mut hash = Sha256::new();
        hash.update(b"rsi.native-build-inputs/v1\0");
        hash.update(self.manifest_digest);
        let inputs = crate::source_inputs::fingerprint(self.source.directory(), &self.build.watch)
            .map_err(|error| {
                use crate::source_inputs::InputError;
                match error {
                    InputError::Capacity(resource) => NativeAddonError::Capacity(resource),
                    InputError::Invalid(message) => NativeAddonError::Invalid(message),
                    InputError::Changed => NativeAddonError::Conflict,
                    InputError::Io(error)
                        if rsi_files_native_fs::is_link_rejection(&error)
                            || error.raw_os_error()
                                == Some(rustix::io::Errno::NXIO.raw_os_error()) =>
                    {
                        NativeAddonError::Invalid("regular build inputs required")
                    }
                    InputError::Io(error) => error.into(),
                }
            })?;
        hash.update(inputs.as_bytes());
        self.check_root()?;
        Ok(hex::encode(hash.finalize()))
    }
    pub(crate) fn lock(&self) -> Result<WriterLock> {
        let directory =
            rsi_files_native_fs::open_absolute_directory_no_follow(self.cwd())?.into_std_file();
        let lock = WriterLock::acquire(directory).map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => NativeAddonError::Busy,
            std::fs::TryLockError::Error(error) => NativeAddonError::Io(error),
        })?;
        self.check_root()?;
        Ok(lock)
    }
    pub(crate) fn command(&self) -> &[String] {
        &self.build.command
    }
    pub(crate) fn timeout_seconds(&self) -> u64 {
        self.build.timeout_seconds
    }
    pub(crate) fn cwd(&self) -> &Path {
        self.source
            .manifest
            .source_root
            .as_deref()
            .unwrap_or_else(|| {
                self.source
                    .path
                    .parent()
                    .expect("validated manifest parent")
            })
    }
    pub(crate) fn install(
        &self,
        store: &NativeAddonStore,
        fingerprint: &str,
        cancelled: impl Fn() -> bool,
    ) -> Result<NativeAddonReceipt> {
        let check = || {
            if cancelled() || self.fingerprint()? != fingerprint {
                return Err(NativeAddonError::Conflict);
            }
            Ok(())
        };
        check()?;
        let artifact: File = rsi_files_native_fs::open_relative_file_no_follow(
            self.source.directory(),
            &self.source.manifest.artifact,
        )?;
        store.install_checked(self.source.manifest.clone(), artifact, check)
    }
    fn check_root(&self) -> Result<()> {
        let manifest_parent = self
            .source
            .path
            .parent()
            .expect("validated manifest parent");
        check_directory(manifest_parent, &self.source.manifest_directory)?;
        if let Some(directory) = &self.source.source_directory {
            check_directory(self.cwd(), directory)?;
        }
        Ok(())
    }
}

fn check_directory(path: &Path, directory: &rsi_files_native_fs::Directory) -> Result<()> {
    let current = rsi_files_native_fs::open_absolute_directory_no_follow(path)?.dir_metadata()?;
    let original = directory.dir_metadata()?;
    if (current.dev(), current.ino()) != (original.dev(), original.ino()) {
        return Err(NativeAddonError::Conflict);
    }
    Ok(())
}
