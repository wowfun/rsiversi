//! Unix root acquisition and private directory modes.
pub(super) use super::native::Store;
use super::native::{directory, io_error};
use super::{Path, Result};
use rsi_files_native_fs as native;
use std::os::unix::fs::PermissionsExt as _;

pub(super) fn make_private(directory: &native::Directory) -> Result<()> {
    let mode = directory
        .dir_metadata()
        .map_err(io_error)?
        .permissions()
        .mode();
    if mode & 0o7777 == 0o700 {
        return Ok(());
    }
    directory
        .try_clone()
        .map_err(io_error)?
        .into_std_file()
        .set_permissions(std::fs::Permissions::from_mode(0o700))
        .map_err(io_error)
}

impl Store {
    pub(super) fn open(root: &Path) -> Result<Self> {
        let path = native::resolve_absolute_root_alias(root, true).map_err(io_error)?;
        let root = native::create_absolute_directory_no_follow(&path).map_err(io_error)?;
        Ok(Self {
            objects: directory(&root, "objects")?,
            ancestry_synced: std::sync::atomic::AtomicBool::new(false),
            verified_cache: super::native::VerifiedMediaCache::default(),
        })
    }
}
