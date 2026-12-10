use super::{
    BoundedWriter, BufWriter, File, MAXIMUM_TEMPORARY_NAME_ATTEMPTS, NEXT_TEMPORARY_SEQUENCE,
    Ordering, Path, PathBuf, Read, Serialize, StorageError, Write, io_error,
};
#[cfg(not(windows))]
use std::fs::{self, OpenOptions};

pub(super) fn read_file_bounded(path: &Path, maximum_bytes: usize) -> std::io::Result<Vec<u8>> {
    let (file, length) = open_document(path)?;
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
    let file = rsi_files_native_fs::open_relative_file_no_follow(&directory, Path::new(name))?;
    rsi_files_native_fs::verify_private_file(&file)?;
    let length = file.metadata()?.len();
    Ok((file, length))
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
        if opened.uid() != rustix::process::geteuid().as_raw() || opened.mode() & 0o022 != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "JSON storage document requires user ownership and exclusive write permission",
            ));
        }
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

#[cfg(not(windows))]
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

#[cfg(any(unix, windows))]
pub(super) fn atomic_write(
    path: &Path,
    maximum_bytes: usize,
    document: &impl Serialize,
) -> Result<(), StorageError> {
    atomic_write_with_sync(
        path,
        maximum_bytes,
        document,
        rsi_files_native_fs::Directory::sync_all,
    )
}

#[cfg(not(any(unix, windows)))]
pub(super) fn atomic_write(_: &Path, _: usize, _: &impl Serialize) -> Result<(), StorageError> {
    require_native_platform()
}

#[cfg(any(unix, windows))]
pub(super) fn atomic_write_with_sync(
    path: &Path,
    maximum_bytes: usize,
    document: &impl Serialize,
    sync: impl FnOnce(&rsi_files_native_fs::Directory) -> std::io::Result<()>,
) -> Result<(), StorageError> {
    use rsi_files_native_fs as native;
    let parent = path.parent().ok_or_else(|| {
        StorageError::InvalidInput("JSON storage path has no parent directory".into())
    })?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| StorageError::InvalidInput("JSON storage file name is invalid".into()))?;
    let directory = publication_directory(parent)?;
    let (temporary, file) = create_temporary_file(&directory, name)?;
    let result = (|| {
        let mut writer = BoundedWriter::new(BufWriter::new(&file), maximum_bytes);
        encode_document(document, &mut writer)?;
        writer
            .flush()
            .and_then(|()| file.sync_all())
            .map_err(io_error)?;
        drop(writer);
        drop(file);
        directory
            .publish_child(&temporary, Path::new(name), native::EntryKind::File, true)
            .map_err(io_error)?;
        sync(&directory).map_err(|error| StorageError::OutcomeUnknown(error.to_string()))
    })();
    if result.is_err() {
        let _ = directory.remove_child(&temporary);
    }
    result
}

pub(super) fn encode_document(
    document: &impl Serialize,
    writer: &mut BoundedWriter<impl Write>,
) -> Result<(), StorageError> {
    serde_json::to_writer(&mut *writer, document).map_err(|error| {
        if writer.limit_exceeded() {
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
    use std::os::unix::fs::OpenOptionsExt as _;
    super::directory_exists(parent)?;
    rsi_storage::create_private_directories(parent)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(parent)
        .map_err(io_error)?;
    rsi_files_native_fs::Directory::from_opened_file(file).map_err(io_error)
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

#[cfg(unix)]
pub(super) fn acquire_writer_lock(root: &Path, create_root: bool) -> Result<Option<WriterLease>, StorageError> {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    if create_root {
        let _ = publication_directory(root)?;
    } else if !super::directory_exists(root)? {
        return Ok(None);
    }
    let path = root.join(WRITER_LOCK_FILE);
    if let Ok(meta) = fs::symlink_metadata(&path)
        && !meta.file_type().is_file()
    {
        return Err(super::corrupt("JSON storage writer lock is not a regular file"));
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(&path)
        .map_err(io_error)?;
    let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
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

#[cfg(windows)]
pub(super) fn acquire_writer_lock(root: &Path, create_root: bool) -> Result<Option<WriterLease>, StorageError> {
    let dir = if create_root {
        publication_directory(root)?
    } else {
        match rsi_files_native_fs::open_absolute_directory_no_follow(root) {
            Ok(dir) => dir,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(error)),
        }
    };
    let lock_name = Path::new(WRITER_LOCK_FILE);
    let file = match rsi_files_native_fs::open_relative_private_file_no_follow(&dir, lock_name) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            rsi_files_native_fs::create_relative_private_file_no_follow(&dir, lock_name)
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
pub(super) fn acquire_writer_lock(_root: &Path, _create_root: bool) -> Result<Option<WriterLease>, StorageError> {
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
