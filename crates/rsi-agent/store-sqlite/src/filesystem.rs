use super::*;

pub(super) fn read_retry(
    reader: &mut impl std::io::Read,
    buffer: &mut [u8],
) -> std::io::Result<usize> {
    loop {
        match reader.read(buffer) {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

pub(super) struct OfflineStore {
    pub(super) connection: Connection,
    pub(super) root: PathBuf,
    pub(super) writer_lock: Option<WriterLease>,
    #[cfg(windows)]
    _namespace: rsi_files_native_fs::NamespaceLease,
}

/// Temporarily elevates `PRAGMA synchronous = FULL` on an autocommit writer connection and
/// restores `NORMAL` on drop after any enclosed transaction settles.
pub(super) struct SynchronousFullGuard<'a>(&'a mut Connection);

impl<'a> SynchronousFullGuard<'a> {
    pub(super) fn enter(connection: &'a mut Connection) -> Result<Self> {
        if !connection.is_autocommit() {
            return Err(StoreError::Io(
                "cannot elevate SQLite synchronous mode inside an active transaction".into(),
            ));
        }
        connection
            .execute_batch("PRAGMA synchronous = FULL;")
            .map_err(sql_error)?;
        Ok(Self(connection))
    }
}

impl std::ops::Deref for SynchronousFullGuard<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.0
    }
}

impl std::ops::DerefMut for SynchronousFullGuard<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        self.0
    }
}

impl Drop for SynchronousFullGuard<'_> {
    fn drop(&mut self) {
        if self.0.is_autocommit() {
            let _ = self.0.execute_batch("PRAGMA synchronous = NORMAL;");
        }
    }
}

pub(super) fn open_offline_catalog(path: &Path) -> Result<Option<OfflineStore>> {
    let root = existing_root(path)?;
    let writer_lock = match acquire_existing_writer_lock(&root) {
        Ok(lease) => Some(lease),
        Err(StoreError::NotFound(_)) => None,
        Err(error) => return Err(error),
    };
    let database_path = root.join("sessions.sqlite3");
    if sqlite_file_metadata(&database_path, "SQLite database")?.is_none() {
        if writer_lock.is_some() && empty_store_root(&root)? {
            return Ok(None);
        }
        return Err(StoreError::NotFound(database_path.display().to_string()));
    }
    #[cfg(windows)]
    let namespace = if writer_lock.is_some() {
        pin_store_root(&root)?
    } else {
        pin_store_root_with(&root, "sessions.sqlite3")?
    };
    reject_uncheckpointed_wal(&root)?;
    let connection = open_verification_database(&database_path)?;
    configure_reader(&connection)?;
    let version = pragma_user_version(&connection)?;
    if version != AGENT_STORE_SCHEMA_VERSION {
        return Err(StoreError::SchemaMismatch {
            expected: AGENT_STORE_SCHEMA_VERSION,
            actual: version,
        });
    }
    validate_schema_shape(&connection)?;
    Ok(Some(OfflineStore {
        connection,
        root,
        writer_lock,
        #[cfg(windows)]
        _namespace: namespace,
    }))
}

pub(super) const WRITER_LOCK: &str = ".writer.lock";

pub(super) fn empty_store_root(root: &Path) -> Result<bool> {
    let mut entries = fs::read_dir(root).map_err(io_error)?;
    let Some(first) = entries.next().transpose().map_err(io_error)? else {
        return Ok(true);
    };
    Ok(first.file_name() == WRITER_LOCK
        && first.file_type().map_err(io_error)?.is_file()
        && entries.next().transpose().map_err(io_error)?.is_none())
}

#[cfg(windows)]
pub(super) fn pin_store_root(root: &Path) -> Result<rsi_files_native_fs::NamespaceLease> {
    pin_store_root_with(root, WRITER_LOCK)
}

#[cfg(windows)]
fn pin_store_root_with(root: &Path, anchor: &str) -> Result<rsi_files_native_fs::NamespaceLease> {
    rsi_files_native_fs::open_absolute_directory_no_follow(root)
        .and_then(|directory| directory.pin_namespace_with_existing_child(Path::new(anchor)))
        .map_err(io_error)
}

pub(super) fn prepare_root(path: &Path) -> Result<PathBuf> {
    let path = normalized_root_path(path)?;
    prepare_owned_directory(&path, "Store root")?;
    #[cfg(unix)]
    let path = fs::canonicalize(path).map_err(io_error)?;
    Ok(path)
}

pub(super) fn existing_root(path: &Path) -> Result<PathBuf> {
    let path = normalized_root_path(path)?;
    let metadata = fs::symlink_metadata(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            StoreError::NotFound(path.display().to_string())
        } else {
            io_error(error)
        }
    })?;
    if !metadata.is_dir() {
        return Err(StoreError::Invalid(
            "SQLite Agent Store root must be a real directory".into(),
        ));
    }
    #[cfg(unix)]
    let path = fs::canonicalize(path).map_err(io_error)?;
    #[cfg(windows)]
    rsi_files_native_fs::open_absolute_directory_no_follow(&path).map_err(io_error)?;
    Ok(path)
}

pub(super) fn normalized_root_path(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(StoreError::Invalid(
            "SQLite Agent Store root must be an absolute path".into(),
        ));
    }
    require_native_platform()?;
    #[cfg(windows)]
    rsi_files_native_fs::resolve_absolute_root_alias(path, true)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    // A trailing separator or `.` makes lstat follow the preceding link.
    // Components remove that syntax without resolving links or collapsing `..`.
    Ok(path.components().collect())
}

pub(super) fn prepare_owned_directory(path: &Path, label: &str) -> Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            create_private_directories(path)?;
            fs::symlink_metadata(path).map_err(io_error)?
        }
        result => result.map_err(io_error)?,
    };
    if !metadata.is_dir() {
        return Err(StoreError::Invalid(format!(
            "{label} must be a real directory"
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if metadata.permissions().mode() & 0o7777 != 0o700 {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(io_error)?;
        }
    }
    #[cfg(windows)]
    rsi_files_native_fs::set_private_directory_permissions_no_follow(path).map_err(io_error)?;
    Ok(())
}

pub(super) fn prepare_cas_staging_directory(path: &Path) -> Result<()> {
    prepare_owned_directory(path, "CAS staging directory")?;
    let mut orphaned = 0;
    for entry in fs::read_dir(path).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        if cfg!(windows) && entry.file_name() == ".rsi-namespace-pin" {
            let (_, metadata) = super::cas::open_cas_file(&entry.path()).map_err(io_error)?;
            if metadata.len() != 0 {
                return Err(StoreError::Corrupt(
                    "CAS staging namespace guard is not empty".into(),
                ));
            }
            continue;
        }
        if orphaned >= MAXIMUM_ORPHANED_CAS_STAGING_FILES {
            return Err(StoreError::Corrupt(format!(
                "CAS staging directory exceeds {MAXIMUM_ORPHANED_CAS_STAGING_FILES} orphaned files"
            )));
        }
        orphaned += 1;
        if !entry.file_type().map_err(io_error)?.is_file() {
            return Err(StoreError::Corrupt(
                "CAS staging entry is not a real regular file".into(),
            ));
        }
        fs::remove_file(entry.path()).map_err(io_error)?;
    }
    if orphaned > 0 {
        sync_directory(path)?;
    }
    Ok(())
}

#[cfg(unix)]
fn create_private_directories(path: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder.create(path).map_err(io_error)
}

#[cfg(windows)]
fn create_private_directories(path: &Path) -> Result<()> {
    rsi_files_native_fs::create_absolute_directory_and_sync_no_follow(path).map_err(io_error)?;
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn create_private_directories(_path: &Path) -> Result<()> {
    require_native_platform()
}

pub(super) fn require_native_platform() -> Result<()> {
    if cfg!(any(unix, windows)) {
        Ok(())
    } else {
        Err(StoreError::Unsupported(
            "Agent Store native filesystem protection is unsupported on this platform".into(),
        ))
    }
}

pub(super) fn sqlite_file_metadata(path: &Path, label: &str) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(metadata)),
        Ok(_) => Err(StoreError::Corrupt(format!(
            "{label} is not a regular file"
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(error)),
    }
}

pub(super) fn reject_uncheckpointed_wal(root: &Path) -> Result<()> {
    let Some(metadata) = sqlite_file_metadata(&root.join("sessions.sqlite3-wal"), "SQLite WAL")?
    else {
        return Ok(());
    };
    if metadata.len() != 0 {
        return Err(StoreError::Invalid(
            "verification requires a cleanly closed Store or SQLite backup; found a nonempty WAL"
                .into(),
        ));
    }
    Ok(())
}

pub(super) fn validate_catalog(root: &Path, path: &Path) -> Result<()> {
    let mut catalog = if sqlite_file_metadata(&root.join("sessions.sqlite3-wal"), "SQLite WAL")?
        .is_some_and(|file| file.len() != 0)
    {
        // Immutable mode skips the WAL. SQLite needs a writable descriptor for
        // exclusive locking, which keeps the WAL index in memory instead of -shm.
        let connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(sql_error)?;
        connection
            .set_db_config(
                rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                true,
            )
            .map_err(sql_error)?;
        connection
            .execute_batch("PRAGMA locking_mode = EXCLUSIVE; PRAGMA query_only = ON;")
            .map_err(sql_error)?;
        connection
    } else {
        open_verification_database(path)?
    };
    initialize_or_validate_schema(&mut catalog, false)?;
    Ok(())
}

pub(super) fn acquire_catalog_lock(root: &Path) -> Result<WriterLease> {
    match acquire_existing_writer_lock(root) {
        Err(StoreError::NotFound(_)) => {
            // A restored backup can omit the lock. Reject an old copy without
            // leaving a new inode behind, then perform normal admission under lease.
            let path = root.join("sessions.sqlite3");
            if sqlite_file_metadata(&path, "SQLite database")?.is_some_and(|file| file.len() != 0) {
                validate_catalog(root, &path)?;
            }
            acquire_writer_lock(root)
        }
        lease => lease,
    }
}

pub(super) fn acquire_writer_lock(root: &Path) -> Result<WriterLease> {
    open_writer_lock(root, true)
}

pub(super) fn acquire_existing_writer_lock(root: &Path) -> Result<WriterLease> {
    open_writer_lock(root, false)
}

fn open_writer_lock(root: &Path, create: bool) -> Result<WriterLease> {
    let path = root.join(WRITER_LOCK);
    #[cfg(unix)]
    let opened = {
        use rustix::fs::{Mode, OFlags, open};

        let access = if create {
            OFlags::RDWR | OFlags::CREATE
        } else {
            OFlags::RDONLY
        };
        open(
            &path,
            access | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::RUSR | Mode::WUSR,
        )
        .map(File::from)
        .map_err(std::io::Error::from)
    };
    #[cfg(windows)]
    let opened = private_file(&path, create);
    #[cfg(not(any(unix, windows)))]
    let opened: std::io::Result<File> = Err(std::io::ErrorKind::Unsupported.into());
    let file = opened.map_err(|error| {
        #[cfg(any(unix, windows))]
        if rsi_files_native_fs::is_link_rejection(&error) {
            return StoreError::Invalid("Store writer lock must not be a symbolic link".into());
        }
        if !create && error.kind() == std::io::ErrorKind::NotFound {
            return StoreError::NotFound(path.display().to_string());
        }
        io_error(error)
    })?;
    rsi_counters::observe!(Locking);
    if let Err(error) = file.try_lock() {
        let error: std::io::Error = error.into();
        if error.kind() == std::io::ErrorKind::WouldBlock {
            return Err(StoreError::WriterLocked);
        }
        return Err(io_error(error));
    }
    let lease = WriterLease(file);
    validate_open_file(&path, &lease.0, "Store writer lock")?;
    Ok(lease)
}

#[cfg(windows)]
pub(super) fn private_file(path: &Path, create: bool) -> std::io::Result<File> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("private file has no parent"))?;
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("private file has no name"))?;
    let directory = rsi_files_native_fs::open_absolute_directory_no_follow(parent)?;
    if create {
        match rsi_files_native_fs::create_relative_private_file_no_follow(
            &directory,
            Path::new(name),
        ) {
            Ok(file) => return Ok(file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    rsi_files_native_fs::set_relative_private_file_permissions_no_follow(
        &directory,
        Path::new(name),
    )?;
    rsi_files_native_fs::open_relative_private_file_no_follow(&directory, Path::new(name))
}

pub(super) fn validate_open_file(path: &Path, file: &File, label: &str) -> Result<()> {
    let path_metadata = fs::symlink_metadata(path).map_err(io_error)?;
    let file_metadata = file.metadata().map_err(io_error)?;
    if !path_metadata.is_file() || !file_metadata.is_file() {
        return Err(StoreError::Corrupt(format!(
            "{label} is not a regular file"
        )));
    }
    #[cfg(unix)]
    let same = {
        use std::os::unix::fs::MetadataExt as _;
        path_metadata.dev() == file_metadata.dev() && path_metadata.ino() == file_metadata.ino()
    };
    #[cfg(not(unix))]
    let same = {
        let opened =
            same_file::Handle::from_file(file.try_clone().map_err(io_error)?).map_err(io_error)?;
        opened == same_file::Handle::from_path(path).map_err(io_error)?
    };
    if !same {
        return Err(StoreError::Corrupt(format!(
            "{label} changed while opening"
        )));
    }
    Ok(())
}

pub(super) fn configure_writer(connection: &Connection) -> Result<()> {
    connection
        .busy_timeout(Duration::from_secs(5))
        .map_err(sql_error)?;
    connection
        .execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA synchronous = NORMAL;
             PRAGMA journal_mode = WAL;
             PRAGMA wal_autocheckpoint = 4096;
             PRAGMA cache_size = -512;",
        )
        .map_err(sql_error)
}

pub(super) fn configure_reader(connection: &Connection) -> Result<()> {
    connection
        .busy_timeout(Duration::from_secs(5))
        .map_err(sql_error)?;
    connection
        .execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA query_only = ON;
             PRAGMA cache_size = -512;",
        )
        .map_err(sql_error)
}

pub(super) fn open_verification_database(path: &Path) -> Result<Connection> {
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::ffi::OsStrExt as _;
        path.as_os_str().as_bytes()
    };
    #[cfg(not(unix))]
    let path_text = path
        .to_str()
        .ok_or_else(|| StoreError::Invalid("SQLite database path is not Unicode".into()))?;
    #[cfg(not(unix))]
    let bytes = path_text.as_bytes();
    let uri = immutable_sqlite_uri(bytes);
    Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(sql_error)
}

pub(super) fn immutable_sqlite_uri(bytes: &[u8]) -> String {
    let mut uri = String::with_capacity(bytes.len().saturating_mul(3).saturating_add(17));
    uri.push_str("file:");
    for byte in bytes {
        if byte.is_ascii_alphanumeric() || matches!(*byte, b'/' | b':' | b'-' | b'.' | b'_' | b'~')
        {
            uri.push(char::from(*byte));
        } else {
            write!(&mut uri, "%{byte:02X}").expect("writing to a String cannot fail");
        }
    }
    uri.push_str("?immutable=1");
    uri
}

// The persistent inode is shared by every opener. Explicit unlock also releases
// an inherited open-file description held briefly by a fork-before-exec child.
pub(super) struct WriterLease(File);

impl Drop for WriterLease {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[cfg(all(test, unix))]
mod lease_tests {
    use super::*;
    #[test]
    fn interrupted_trailing_probes_retry_eof_and_detect_growth() {
        struct InterruptedOnce {
            interrupted: bool,
            bytes: std::io::Cursor<Vec<u8>>,
        }
        impl std::io::Read for InterruptedOnce {
            fn read(&mut self, target: &mut [u8]) -> std::io::Result<usize> {
                if !self.interrupted {
                    self.interrupted = true;
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                self.bytes.read(target)
            }
        }
        for bytes in [vec![], vec![1]] {
            let expected = bytes.len();
            let mut reader = InterruptedOnce {
                interrupted: false,
                bytes: std::io::Cursor::new(bytes),
            };
            assert_eq!(read_retry(&mut reader, &mut [0]).unwrap(), expected);
        }
    }

    #[test]
    fn last_owner_explicitly_unlocks_a_duplicated_open_file_description() {
        let root = tempfile::tempdir().unwrap();
        let lease = acquire_writer_lock(root.path()).unwrap();
        let inherited_description = lease.0.try_clone().unwrap();
        assert!(matches!(
            acquire_writer_lock(root.path()),
            Err(StoreError::WriterLocked)
        ));
        drop(lease);
        let next = acquire_writer_lock(root.path()).unwrap();
        assert!(root.path().join(".writer.lock").is_file());
        drop(inherited_description);
        assert!(matches!(
            acquire_writer_lock(root.path()),
            Err(StoreError::WriterLocked)
        ));
        drop(next);
    }
}
