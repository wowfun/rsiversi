use super::{
    BoundedWriter, BufWriter, File, MAXIMUM_TEMPORARY_NAME_ATTEMPTS, NEXT_TEMPORARY_SEQUENCE,
    Ordering, Path, PathBuf, Read, Serialize, StorageError, Write, io_error,
};
#[cfg(not(windows))]
use std::fs::{self, OpenOptions};

pub(super) fn read_file_bounded(path: &Path, maximum_bytes: usize) -> std::io::Result<Vec<u8>> {
    let (file, length) = open_document(path)?;
    read_bounded(file, length, maximum_bytes)
}

fn read_bounded(file: File, length: u64, maximum_bytes: usize) -> std::io::Result<Vec<u8>> {
    let too_large = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("JSON storage document exceeds {maximum_bytes} bytes"),
        )
    };
    let size = usize::try_from(length)
        .ok()
        .filter(|&size| size <= maximum_bytes)
        .ok_or_else(too_large)?;
    let mut bytes = Vec::with_capacity(size);
    file.take(maximum_bytes as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > maximum_bytes {
        return Err(too_large());
    }
    Ok(bytes)
}

#[cfg(windows)]
fn open_document(path: &Path) -> std::io::Result<(File, u64)> {
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let name = path.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
    let directory = rsi_files_native_fs::open_absolute_directory_no_follow(parent)?;
    open_child(&directory, Path::new(name))
}

#[cfg(any(unix, windows))]
fn open_child(
    directory: &rsi_files_native_fs::Directory,
    name: &Path,
) -> std::io::Result<(File, u64)> {
    let file = match rsi_files_native_fs::open_relative_file_no_follow(directory, name) {
        #[cfg(unix)]
        Err(error) if rsi_files_native_fs::is_link_rejection(&error) => {
            return Err(not_regular_file("JSON storage document"));
        }
        result => result?,
    };
    #[cfg(windows)]
    rsi_files_native_fs::verify_private_file(&file)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(not_regular_file("JSON storage document"));
    }
    #[cfg(unix)]
    check_permissions(&meta)?;
    Ok((file, meta.len()))
}

#[cfg(not(windows))]
fn open_document(path: &Path) -> std::io::Result<(File, u64)> {
    let label = "JSON storage document";
    let initial = fs::symlink_metadata(path)?;
    if !initial.file_type().is_file() {
        return Err(not_regular_file(label));
    }
    let file = open_file_no_follow(path)?;
    let opened = file.metadata()?;
    let current = fs::symlink_metadata(path)?;
    if !opened.file_type().is_file() || !current.file_type().is_file() {
        return Err(not_regular_file(label));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if initial.dev() != opened.dev()
            || initial.ino() != opened.ino()
            || current.dev() != opened.dev()
            || current.ino() != opened.ino()
        {
            return Err(changed_file(label));
        }
        check_permissions(&opened)?;
    }
    #[cfg(not(any(unix, windows)))]
    if initial.len() != opened.len()
        || current.len() != opened.len()
        || initial.modified().ok() != opened.modified().ok()
        || current.modified().ok() != opened.modified().ok()
    {
        return Err(changed_file(label));
    }
    Ok((file, opened.len()))
}

#[cfg(not(windows))]
fn open_file_no_follow(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_CLOEXEC | libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    options.open(path)
}

fn not_regular_file(label: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("{label} must be a regular non-symlink file"),
    )
}

#[cfg(not(windows))]
fn changed_file(label: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("{label} changed while opening"),
    )
}

#[cfg(unix)]
fn check_permissions(meta: &fs::Metadata) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt as _;
    if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o022 != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "JSON storage document requires user ownership and exclusive write permission",
        ));
    }
    Ok(())
}

#[cfg(any(unix, windows))]
#[derive(Debug)]
pub(super) struct RootDirectory {
    parent: Parent,
    recovered: bool,
    #[cfg(unix)]
    identity: (u64, u64),
    #[cfg(unix)]
    durable: bool,
}

#[cfg(any(unix, windows))]
impl RootDirectory {
    fn directory(&self) -> &rsi_files_native_fs::Directory {
        #[cfg(unix)]
        {
            &self.parent
        }
        #[cfg(windows)]
        {
            self.parent.directory()
        }
    }

    fn open(path: &Path, create: bool) -> Result<Option<Self>, StorageError> {
        let directory = if create {
            publication_directory(path)?
        } else {
            #[cfg(windows)]
            use rsi_files_native_fs::open_absolute_directory_no_follow as open_directory;
            match open_directory(path) {
                Ok(directory) => directory,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(io_error(error)),
            }
        };
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt as _;
            let meta = directory.dir_metadata().map_err(io_error)?;
            (meta.dev(), meta.ino())
        };
        Ok(Some(Self {
            #[cfg(unix)]
            parent: directory,
            #[cfg(windows)]
            parent: directory.pin_namespace().map_err(io_error)?,
            recovered: false,
            #[cfg(unix)]
            identity,
            #[cfg(unix)]
            durable: create,
        }))
    }

    #[cfg(unix)]
    fn admit(&mut self, path: &Path, publish: bool) -> Result<(), StorageError> {
        use std::os::unix::fs::MetadataExt as _;
        let meta = match fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(StorageError::RecoveryRequired);
            }
            result => result.map_err(io_error)?,
        };
        if (meta.dev(), meta.ino()) != self.identity {
            return Err(StorageError::RecoveryRequired);
        }
        if publish && !self.durable {
            rsi_files_native_fs::sync_directory_ancestors(path).map_err(io_error)?;
            self.durable = true;
        }
        Ok(())
    }
}

#[cfg(any(unix, windows))]
pub(super) fn namespace(
    root: &super::JsonRoot,
    create: bool,
) -> Result<std::sync::MutexGuard<'_, Option<RootDirectory>>, StorageError> {
    let mut slot = root
        .namespace
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match slot.as_mut() {
        None => *slot = RootDirectory::open(&root.path, create)?,
        #[cfg(unix)]
        Some(existing) => existing.admit(&root.path, create)?,
        #[cfg(windows)]
        Some(_) => {}
    }
    Ok(slot)
}

#[cfg(any(unix, windows))]
pub(super) fn read_single(
    root: &super::JsonRoot,
    name: &Path,
) -> Result<Option<Vec<u8>>, StorageError> {
    let mut slot = namespace(root, false)?;
    let Some(retained) = slot.as_mut() else {
        return Ok(None);
    };
    let bytes = super::optional_document(
        open_child(retained.directory(), name)
            .and_then(|(file, length)| read_bounded(file, length, root.maximum_document_bytes)),
    )?;
    if bytes.is_some() && !retained.recovered {
        retained.parent.sync_all().map_err(io_error)?;
        retained.recovered = true;
    }
    Ok(bytes)
}

#[cfg(not(any(unix, windows)))]
pub(super) fn read_single(_: &super::JsonRoot, _: &Path) -> Result<Option<Vec<u8>>, StorageError> {
    require_native_platform()?;
    Ok(None)
}

#[cfg(any(unix, windows))]
pub(super) fn atomic_write(
    path: &Path,
    maximum_bytes: usize,
    document: &impl Serialize,
) -> Result<(), StorageError> {
    let parent = path.parent().ok_or_else(|| {
        StorageError::InvalidInput("JSON storage path has no parent directory".into())
    })?;
    let directory = publication_directory(parent)?;
    write_in(
        &directory,
        path,
        maximum_bytes,
        document,
        |from, to| directory.publish_child(from, to, rsi_files_native_fs::EntryKind::File, true),
        || directory.sync_all(),
    )
}

#[cfg(not(any(unix, windows)))]
pub(super) fn atomic_write(_: &Path, _: usize, _: &impl Serialize) -> Result<(), StorageError> {
    require_native_platform()
}

#[cfg(any(unix, windows))]
pub(super) fn write_single(
    path: &Path,
    root: &super::JsonRoot,
    document: &super::single::Document<'_>,
) -> Result<(), StorageError> {
    write_single_with_sync(path, root, document, Parent::sync_all)
}

#[cfg(not(any(unix, windows)))]
pub(super) fn write_single(
    _: &Path,
    _: &super::JsonRoot,
    _: &super::single::Document<'_>,
) -> Result<(), StorageError> {
    require_native_platform()
}

#[cfg(unix)]
type Parent = rsi_files_native_fs::Directory;
#[cfg(windows)]
type Parent = rsi_files_native_fs::NamespaceLease;

#[cfg(any(unix, windows))]
pub(super) fn write_single_with_sync(
    path: &Path,
    root: &super::JsonRoot,
    document: &super::single::Document<'_>,
    sync: impl FnOnce(&Parent) -> std::io::Result<()>,
) -> Result<(), StorageError> {
    let mut slot = namespace(root, true)?;
    let retained = slot
        .as_mut()
        .expect("single-document publication created the root");
    let parent = &retained.parent;
    let directory = retained.directory();
    write_in(
        directory,
        path,
        root.maximum_document_bytes,
        document,
        |from, to| parent.publish_child(from, to, rsi_files_native_fs::EntryKind::File, true),
        || sync(parent),
    )?;
    retained.recovered = true;
    Ok(())
}

#[cfg(any(unix, windows))]
fn write_in(
    directory: &rsi_files_native_fs::Directory,
    path: &Path,
    maximum_bytes: usize,
    document: &impl Serialize,
    publish: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
    sync: impl FnOnce() -> std::io::Result<()>,
) -> Result<(), StorageError> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| StorageError::InvalidInput("JSON storage file name is invalid".into()))?;
    let (temporary, file) = create_temporary_file(directory, name)?;
    let stage = (|| {
        encode_document(document, &mut BoundedWriter::new(&file, maximum_bytes))?;
        file.sync_all().map_err(io_error)?;
        drop(file);
        publish(&temporary, Path::new(name)).map_err(io_error)
    })();
    if let Err(error) = stage {
        let _ = directory.remove_child(&temporary);
        return Err(error);
    }
    sync().map_err(|error| StorageError::OutcomeUnknown(error.to_string()))
}

pub(super) fn encode_document(
    document: &impl Serialize,
    writer: &mut BoundedWriter<impl Write>,
) -> Result<(), StorageError> {
    let mut buffer = BufWriter::new(writer);
    serde_json::to_writer(&mut buffer, document)
        .and_then(|()| buffer.flush().map_err(serde_json::Error::io))
        .map_err(|error| {
            if buffer.get_ref().limit_exceeded() {
                StorageError::InvalidInput(error.to_string())
            } else {
                StorageError::Io(error.to_string())
            }
        })
}

#[cfg(unix)]
pub(super) fn publication_directory(
    parent: &Path,
) -> Result<rsi_files_native_fs::Directory, StorageError> {
    super::directory_exists(parent)?;
    rsi_storage::create_private_directories(parent)?;
    open_directory(parent).map_err(io_error)
}

#[cfg(unix)]
fn open_directory(path: &Path) -> std::io::Result<rsi_files_native_fs::Directory> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?;
    rsi_files_native_fs::Directory::from_opened_file(file)
}

#[cfg(windows)]
pub(super) fn publication_directory(
    parent: &Path,
) -> Result<rsi_files_native_fs::Directory, StorageError> {
    rsi_files_native_fs::create_absolute_directory_and_sync_no_follow(parent).map_err(io_error)
}

#[cfg(unix)]
pub(super) fn sync_parent_directory(parent: &Path) -> Result<(), StorageError> {
    File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(io_error)
}

#[cfg(windows)]
pub(super) fn sync_parent_directory(parent: &Path) -> Result<(), StorageError> {
    rsi_files_native_fs::sync_absolute_directory_no_follow(parent).map_err(io_error)
}

#[cfg(not(any(unix, windows)))]
pub(super) fn sync_parent_directory(_parent: &Path) -> Result<(), StorageError> {
    require_native_platform()
}

#[cfg(any(unix, windows))]
pub(super) fn create_temporary_file(
    parent: &rsi_files_native_fs::Directory,
    file_name: &str,
) -> Result<(PathBuf, File), StorageError> {
    for _ in 0..MAXIMUM_TEMPORARY_NAME_ATTEMPTS {
        let sequence = NEXT_TEMPORARY_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let name = PathBuf::from(format!(
            ".{file_name}.{}.{sequence}.tmp",
            std::process::id()
        ));
        match rsi_files_native_fs::create_relative_private_file_no_follow(parent, &name) {
            Ok(file) => return Ok((name, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(io_error(error)),
        }
    }
    Err(StorageError::Io("temporary names exhausted".into()))
}

pub(super) const WRITER_LOCK_FILE: &str = ".writer.lock";

#[derive(Debug)]
pub(super) struct WriterLease(#[allow(dead_code)] File);

impl Drop for WriterLease {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[cfg(any(unix, windows))]
pub(super) fn acquire_writer_lock(
    root: &super::JsonRoot,
    create_root: bool,
) -> Result<Option<WriterLease>, StorageError> {
    let slot = namespace(root, create_root)?;
    let Some(parent) = slot.as_ref() else {
        return Ok(None);
    };
    let directory = parent.directory();
    let lock_name = Path::new(WRITER_LOCK_FILE);
    #[cfg(unix)]
    let file: File = {
        use rustix::fs::{Mode, OFlags, openat};
        if let Ok(kind) = directory.child_kind(lock_name)
            && kind != rsi_files_native_fs::EntryKind::File
        {
            return Err(super::corrupt(
                "JSON storage writer lock is not a regular file",
            ));
        }
        openat(
            directory,
            lock_name,
            OFlags::CREATE | OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(io_error)?
        .into()
    };
    #[cfg(windows)]
    let file = match rsi_files_native_fs::open_relative_private_file_no_follow(directory, lock_name)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            rsi_files_native_fs::create_relative_private_file_no_follow(directory, lock_name)
                .map_err(io_error)?
        }
        Err(error) => return Err(io_error(error)),
    };
    if let Err(error) = file.try_lock() {
        let error: std::io::Error = error.into();
        if error.kind() == std::io::ErrorKind::WouldBlock {
            return Err(StorageError::Io(
                "JSON storage writer lock is already held by another process".into(),
            ));
        }
        return Err(io_error(error));
    }
    Ok(Some(WriterLease(file)))
}

#[cfg(not(any(unix, windows)))]
pub(super) fn acquire_writer_lock(
    _root: &super::JsonRoot,
    _create_root: bool,
) -> Result<Option<WriterLease>, StorageError> {
    require_native_platform()?;
    Ok(None)
}

pub(super) fn require_native_platform() -> Result<(), StorageError> {
    if cfg!(any(unix, windows)) {
        Ok(())
    } else {
        Err(StorageError::Unsupported(
            "JSON Storage native filesystem protection is unsupported on this platform".into(),
        ))
    }
}
