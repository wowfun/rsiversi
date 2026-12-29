use crate::{Error, Result, invalid};
use rsi_files_native_fs::{Directory, EntryKind};
use std::{
    fs::File,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
};

#[derive(Debug)]
pub(crate) struct Dir {
    pub path: PathBuf,
    pub directory: Directory,
    #[cfg(windows)]
    pin: Option<rsi_files_native_fs::NamespaceLease>,
}

#[derive(Debug)]
pub(crate) struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn finished_lease_does_not_remain_locked_through_an_inherited_descriptor() {
        let temporary = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let directory = Dir::open(&temporary.path().join("store"), true).unwrap();
        for shared in [false, true] {
            let lease = directory.lock("lease", shared).unwrap();
            // dup retains the same open file description as a concurrent fork.
            let inherited = lease.0.try_clone().unwrap();
            assert!(matches!(directory.lock("lease", false), Err(Error::Busy)));
            drop(lease);
            let next = directory
                .lock("lease", false)
                .expect("the finished owner releases its lock before descriptor close");
            drop(inherited);
            assert!(matches!(directory.lock("lease", false), Err(Error::Busy)));
            drop(next);
            assert!(directory.lock("lease", false).is_ok());
        }
    }
}
impl Dir {
    #[cfg_attr(
        windows,
        allow(
            clippy::unused_self,
            clippy::unnecessary_wraps,
            reason = "Windows pins the namespace at admission; Unix verifies the retained directory here"
        )
    )]
    pub fn verify_namespace(&self) -> Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            let named = rsi_files_native_fs::open_absolute_directory_no_follow(&self.path)?
                .dir_metadata()?;
            let retained = self.directory.dir_metadata()?;
            if (named.dev(), named.ino()) != (retained.dev(), retained.ino()) {
                return Err(invalid("package directory namespace changed"));
            }
        }
        Ok(())
    }

    pub fn open(path: &Path, create: bool) -> Result<Self> {
        let directory = if create {
            rsi_files_native_fs::create_absolute_directory_no_follow(path)?
        } else {
            rsi_files_native_fs::open_absolute_directory_no_follow(path)?
        };
        #[cfg(windows)]
        let directory = if create {
            rsi_files_native_fs::set_private_directory_permissions_no_follow(path)?
        } else {
            directory
        };
        Self::admit(path, directory, true)
    }
    /// Opens an existing private directory strictly for read-only observation:
    /// never creates directories, lock files, or Windows namespace pin files,
    /// and never alters directory permissions.
    pub fn open_readonly(path: &Path) -> Result<Option<Self>> {
        let directory = match rsi_files_native_fs::open_absolute_directory_no_follow(path) {
            Ok(directory) => directory,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        Self::admit(path, directory, false).map(Some)
    }
    /// Opens an existing relative child directory strictly for read-only observation.
    pub fn child_readonly(&self, relative: &Path) -> Result<Option<Self>> {
        let directory =
            match rsi_files_native_fs::open_relative_directory_no_follow(&self.directory, relative)
            {
                Ok(directory) => directory,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error.into()),
            };
        Self::admit(&self.path.join(relative), directory, false).map(Some)
    }
    fn admit(path: &Path, directory: Directory, pin_namespace: bool) -> Result<Self> {
        #[cfg(windows)]
        let pin = if pin_namespace {
            Some(directory.pin_namespace()?)
        } else {
            None
        };
        #[cfg(not(windows))]
        let _ = pin_namespace;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            let metadata = directory.dir_metadata()?;
            if metadata.uid() != rustix::process::geteuid().as_raw() || metadata.mode() & 0o077 != 0
            {
                return Err(invalid("package directory is not private and owned"));
            }
        }
        Ok(Self {
            path: path.into(),
            directory,
            #[cfg(windows)]
            pin,
        })
    }
    pub fn child(&self, relative: &Path, create: bool) -> Result<Self> {
        let directory =
            match rsi_files_native_fs::open_relative_directory_no_follow(&self.directory, relative)
            {
                Ok(directory) => directory,
                Err(error) if create && error.kind() == std::io::ErrorKind::NotFound => {
                    self.create_path(relative)?
                }
                Err(error) => return Err(error.into()),
            };
        Self::admit(&self.path.join(relative), directory, true)
    }
    fn create_path(&self, relative: &Path) -> Result<Directory> {
        use rsi_files_native_fs::{
            DirectoryCreationError, create_directory_no_follow, open_relative_directory_no_follow,
        };
        let mut current = None;
        for component in relative.components() {
            let std::path::Component::Normal(name) = component else {
                return Err(invalid("invalid child directory"));
            };
            let parent = current.as_ref().unwrap_or(&self.directory);
            current = Some(match create_directory_no_follow(parent, name) {
                Ok(directory) => directory,
                Err(DirectoryCreationError::NotCreated(error))
                    if error.kind() == std::io::ErrorKind::AlreadyExists =>
                {
                    open_relative_directory_no_follow(parent, Path::new(name))?
                }
                Err(error) => return Err(invalid(error.to_string())),
            });
        }
        current.ok_or_else(|| invalid("missing child directory"))
    }
    pub fn read(&self, name: &str, maximum: usize) -> Result<Vec<u8>> {
        let file =
            rsi_files_native_fs::open_relative_file_no_follow(&self.directory, Path::new(name))?;
        if !file.metadata()?.is_file() {
            return Err(invalid("expected regular file"));
        }
        let mut bytes = Vec::new();
        file.take(maximum as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > maximum {
            return Err(invalid("document size limit"));
        }
        Ok(bytes)
    }
    pub fn remove_file(&self, name: &str) -> Result<()> {
        self.directory.remove_child(Path::new(name))?;
        self.directory.sync_all()?;
        Ok(())
    }
    pub fn write(&self, name: &str, bytes: &[u8], replace: bool) -> Result<()> {
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|e| invalid(e.to_string()))?;
        let staging = format!(".write-{}", hex::encode(random));
        let mut file = rsi_files_native_fs::create_relative_private_file_no_follow(
            &self.directory,
            Path::new(&staging),
        )?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        self.rename(&staging, name, EntryKind::File, replace)
    }
    pub fn rename(&self, from: &str, to: &str, kind: EntryKind, replace: bool) -> Result<()> {
        #[cfg(windows)]
        self.pin
            .as_ref()
            .ok_or_else(|| invalid("read-only package directory cannot publish"))?
            .publish_child(Path::new(from), Path::new(to), kind, replace)?;
        #[cfg(unix)]
        {
            let _ = kind;
            rustix::fs::renameat_with(
                &self.directory,
                from,
                &self.directory,
                to,
                if replace {
                    rustix::fs::RenameFlags::empty()
                } else {
                    rustix::fs::RenameFlags::NOREPLACE
                },
            )?;
        }
        self.directory.sync_all()?;
        Ok(())
    }
    pub fn lock(&self, name: &str, shared: bool) -> Result<Lock> {
        let file = match rsi_files_native_fs::create_relative_private_file_no_follow(
            &self.directory,
            Path::new(name),
        ) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                #[cfg(windows)]
                {
                    rsi_files_native_fs::open_relative_file_read_write_no_follow(
                        &self.directory,
                        Path::new(name),
                    )?
                }
                #[cfg(unix)]
                {
                    rsi_files_native_fs::open_relative_file_no_follow(
                        &self.directory,
                        Path::new(name),
                    )?
                }
            }
            Err(error) => return Err(error.into()),
        };
        if !file.metadata()?.is_file() || file.metadata()?.len() != 0 {
            return Err(invalid("invalid lease file"));
        }
        #[cfg(windows)]
        rsi_files_native_fs::verify_private_file(&file)?;
        #[cfg(unix)]
        let file = if shared {
            drop(file);
            rsi_files_native_fs::open_relative_file_no_follow(&self.directory, Path::new(name))?
        } else {
            file
        };
        let result = if shared {
            file.try_lock_shared()
        } else {
            file.try_lock()
        };
        result.map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => Error::Busy,
            std::fs::TryLockError::Error(error) => Error::Io(error),
        })?;
        Ok(Lock(file))
    }
    /// Locks an existing 0-byte lock file without creating it. Returns `Ok(None)`
    /// if the file does not exist and `Err(Error::Busy)` if contended.
    pub fn try_lock_existing(&self, name: &str, shared: bool) -> Result<Option<Lock>> {
        #[cfg(windows)]
        let opened = rsi_files_native_fs::open_relative_file_read_write_no_follow(
            &self.directory,
            Path::new(name),
        );
        #[cfg(unix)]
        let opened =
            rsi_files_native_fs::open_relative_file_no_follow(&self.directory, Path::new(name));
        let file = match opened {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() != 0 {
            return Err(invalid("invalid lease file"));
        }
        #[cfg(windows)]
        rsi_files_native_fs::verify_private_file(&file)?;
        let result = if shared {
            file.try_lock_shared()
        } else {
            file.try_lock()
        };
        result.map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => Error::Busy,
            std::fs::TryLockError::Error(error) => Error::Io(error),
        })?;
        Ok(Some(Lock(file)))
    }
    /// Probes whether an existing lease file is currently held by any live shared
    /// or exclusive lock, without creating or modifying files.
    pub fn is_locked(&self, name: &str) -> Result<bool> {
        #[cfg(windows)]
        let opened = rsi_files_native_fs::open_relative_file_read_write_no_follow(
            &self.directory,
            Path::new(name),
        );
        #[cfg(unix)]
        let opened =
            rsi_files_native_fs::open_relative_file_no_follow(&self.directory, Path::new(name));
        let file = match opened {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() != 0 {
            return Err(invalid("invalid lease file"));
        }
        #[cfg(windows)]
        rsi_files_native_fs::verify_private_file(&file)?;
        match file.try_lock() {
            Ok(()) => {
                let _ = file.unlock();
                Ok(false)
            }
            Err(std::fs::TryLockError::WouldBlock) => Ok(true),
            Err(std::fs::TryLockError::Error(error)) => Err(Error::Io(error)),
        }
    }
    pub fn names(&self, maximum: usize) -> Result<Vec<(String, EntryKind)>> {
        let mut names = Vec::new();
        for entry in self.directory.entries()? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            #[cfg(windows)]
            if name == ".rsi-namespace-pin" {
                continue;
            }
            if names.len() == maximum {
                return Err(invalid("directory entry capacity"));
            }
            names.push((name, entry.file_type()?));
        }
        Ok(names)
    }
}
