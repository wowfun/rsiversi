//! Keep the writer lock, staging and publication on one retained directory.

use super::{DocumentState, LocalSettingsConfig, decode_document, encode_document};
use rsi_counters::observe;
use rsi_files_native_fs as native;
use rsi_settings_protocol::{Result, SettingsError, SettingsSection};
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const LOCK_ATTEMPTS: usize = 100;
const LOCK_RETRY_DELAY: Duration = Duration::from_millis(10);
static NEXT_TEMPORARY_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub(super) fn create_empty(config: &LocalSettingsConfig) -> Result<()> {
    if observe!(Budgets, config.maximum_document_bytes < 2) {
        return Err(SettingsError::InvalidInput(
            "Settings document cannot fit an empty object".into(),
        ));
    }
    Writer::acquire(&config.path, &mut DocumentState::default())?.publish(
        b"{}",
        false,
        &NEXT_TEMPORARY_SEQUENCE,
        Publisher::sync_all,
    )
}

pub(super) fn commit(
    state: &mut DocumentState,
    config: &LocalSettingsConfig,
    namespace: String,
    expected: Option<&SettingsSection>,
    replacement: Option<SettingsSection>,
) -> Result<()> {
    let writer = Writer::acquire(&config.path, state)?;
    #[cfg(windows)]
    let file = native::open_relative_file_no_follow(&writer.directory, writer.name);
    #[cfg(unix)]
    let file = super::open_document(&config.path);
    let (mut document, bytes) = decode_document(file, config.maximum_document_bytes)?;
    if observe!(Verification, document.get(&namespace) != expected) {
        return Err(SettingsError::ConcurrentDocumentChange);
    }
    match replacement {
        Some(value) => {
            document.insert(namespace, value);
        }
        None => {
            document.remove(&namespace);
        }
    }
    let encoded = encode_document(&document, bytes, config.maximum_document_bytes)?;
    writer.publish(
        &encoded,
        true,
        &NEXT_TEMPORARY_SEQUENCE,
        Publisher::sync_all,
    )
}

#[cfg(unix)]
type Publisher = native::Directory;
#[cfg(windows)]
type Publisher = native::NamespaceLease;

pub(super) struct Writer<'a> {
    file: File,
    #[cfg(unix)]
    directory: &'a native::Directory,
    #[cfg(windows)]
    directory: native::Directory,
    #[cfg(windows)]
    namespace: native::NamespaceLease,
    name: &'a Path,
}
impl Drop for Writer<'_> {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

#[cfg(unix)]
impl DocumentState {
    fn publication_directory(&mut self, parent: &Path) -> Result<&native::Directory> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};

        let retained = match &self.directory {
            None => false,
            Some(directory) => {
                let opened = directory.dir_metadata().map_err(io_error)?;
                std::fs::metadata(parent).is_ok_and(|named| {
                    observe!(
                        Verification,
                        named.dev() == opened.dev() && named.ino() == opened.ino()
                    )
                })
            }
        };
        if !retained {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .map_err(io_error)?;
            native::sync_directory_ancestors(parent).map_err(io_error)?;
            self.directory = Some(
                File::open(parent)
                    .and_then(native::Directory::from_opened_file)
                    .map_err(io_error)?,
            );
        }
        Ok(self
            .directory
            .as_ref()
            .expect("publication directory acquired"))
    }
}

impl<'a> Writer<'a> {
    pub(super) fn acquire(path: &'a Path, state: &'a mut DocumentState) -> Result<Self> {
        let parent = path
            .parent()
            .ok_or_else(|| SettingsError::InvalidInput("Settings path has no parent".into()))?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| SettingsError::InvalidInput("Settings file name is invalid".into()))?;
        let lock_name = format!(".{name}.lock");

        #[cfg(windows)]
        let (file, directory, namespace) = {
            let _ = state;
            let directory =
                native::create_absolute_directory_and_sync_no_follow(parent).map_err(io_error)?;
            let namespace = directory.pin_namespace().map_err(io_error)?;
            let lock_name = Path::new(&lock_name);
            let file = match native::create_relative_private_file_no_follow(&directory, lock_name) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    native::set_relative_private_file_permissions_no_follow(&directory, lock_name)
                        .map_err(io_error)?;
                    native::open_relative_private_file_no_follow(&directory, lock_name)
                        .map_err(io_error)?
                }
                Err(e) => return Err(io_error(e)),
            };
            (file, directory, namespace)
        };
        #[cfg(unix)]
        let (file, directory) = {
            use std::fs;
            use std::os::unix::fs::{MetadataExt, PermissionsExt};

            let directory = state.publication_directory(parent)?;
            let file = directory
                .open_lock_file(Path::new(&lock_name))
                .map_err(|e| {
                    if e.raw_os_error() == Some(libc::ELOOP) {
                        SettingsError::InvalidInput(
                            "Settings writer lock must not be a symbolic link".into(),
                        )
                    } else {
                        io_error(e)
                    }
                })?;
            let named = fs::symlink_metadata(parent.join(lock_name)).map_err(io_error)?;
            let opened = file.metadata().map_err(io_error)?;
            if observe!(
                Verification,
                named.dev() != opened.dev() || named.ino() != opened.ino()
            ) {
                return Err(SettingsError::InvalidInput(
                    "Settings writer lock must be the named regular file".into(),
                ));
            }
            if opened.mode() & 0o7777 != 0o600 {
                file.set_permissions(fs::Permissions::from_mode(0o600))
                    .map_err(io_error)?;
            }
            (file, directory)
        };
        for _ in 0..LOCK_ATTEMPTS {
            match observe!(Locking, file.try_lock()) {
                Ok(()) => {
                    return Ok(Self {
                        file,
                        directory,
                        #[cfg(windows)]
                        namespace,
                        name: Path::new(name),
                    });
                }
                Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(LOCK_RETRY_DELAY),
                Err(std::fs::TryLockError::Error(e)) => return Err(io_error(e)),
            }
        }
        Err(SettingsError::Io(
            "timed out acquiring the Settings writer lock".into(),
        ))
    }

    fn publish(
        &self,
        bytes: &[u8],
        replace: bool,
        sequence: &AtomicU64,
        sync: impl FnOnce(&Publisher) -> io::Result<()>,
    ) -> Result<()> {
        #[cfg(windows)]
        let publisher = &self.namespace;
        #[cfg(unix)]
        let publisher = self.directory;

        let (staging_name, mut file) = self.stage(sequence)?;
        let result = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        if let Err(error) = result.and_then(|()| {
            publisher.publish_child(&staging_name, self.name, native::EntryKind::File, replace)
        }) {
            let _ = publisher.remove_child(&staging_name);
            return Err(io_error(error));
        }
        sync(publisher).map_err(|error| {
            SettingsError::OutcomeUnknown(format!("Settings directory sync: {error}"))
        })
    }

    fn stage(&self, sequence: &AtomicU64) -> Result<(PathBuf, File)> {
        #[cfg(unix)]
        let directory = self.directory;
        #[cfg(windows)]
        let directory = &self.directory;
        for _ in 0..64 {
            let value = sequence
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
                .map_err(|_| SettingsError::Io("Settings staging sequence exhausted".into()))?;
            let name = PathBuf::from(format!(".settings-{}-{value}.tmp", std::process::id()));
            match native::create_relative_private_file_no_follow(directory, &name) {
                Ok(file) => return Ok((name, file)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(io_error(e)),
            }
        }
        Err(SettingsError::Io(
            "Settings staging collision limit exceeded".into(),
        ))
    }
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "Result::map_err consumes the native error."
)]
fn io_error(error: io::Error) -> SettingsError {
    SettingsError::Io(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn lock_hard_link_cannot_change_another_files_mode() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.json");
        let other = root.path().join("other");
        std::fs::write(&other, b"keep me").unwrap();
        std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::hard_link(&other, root.path().join(".settings.json.lock")).unwrap();
        assert!(Writer::acquire(&path, &mut DocumentState::default()).is_err());
        assert_eq!(
            std::fs::metadata(other).unwrap().permissions().mode() & 0o777,
            0o644
        );
        assert!(!path.exists());
    }
    #[cfg(unix)]
    #[test]
    fn preplaced_temporary_symlink_is_skipped_without_touching_the_link_or_target() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.json");
        let victim = root.path().join("victim");
        std::fs::write(&victim, b"keep me").unwrap();
        let link = root
            .path()
            .join(format!(".settings-{}-0.tmp", std::process::id()));
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        let sequence = AtomicU64::new(0);
        Writer::acquire(&path, &mut DocumentState::default())
            .unwrap()
            .publish(b"published", true, &sequence, Publisher::sync_all)
            .unwrap();
        assert_eq!(sequence.load(Ordering::Relaxed), 2);
        assert_eq!(std::fs::read(&path).unwrap(), b"published");
        assert_eq!(std::fs::read_link(link).unwrap(), victim);
        assert_eq!(std::fs::read(victim).unwrap(), b"keep me");
    }

    #[test]
    fn stale_staging_names_are_skipped_without_removing_their_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().join("private");
        rsi_files_native_fs::create_absolute_directory_and_sync_no_follow(&parent).unwrap();
        let stale = parent.join(format!(".settings-{}-0.tmp", std::process::id()));
        std::fs::write(&stale, b"another writer").unwrap();
        let path = parent.join("settings.json");
        Writer::acquire(&path, &mut DocumentState::default())
            .unwrap()
            .publish(
                b"new document",
                true,
                &AtomicU64::new(0),
                Publisher::sync_all,
            )
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new document");
        assert_eq!(std::fs::read(&stale).unwrap(), b"another writer");
    }

    #[test]
    fn staging_collision_limit_preserves_the_document_and_other_writers() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().join("private");
        rsi_files_native_fs::create_absolute_directory_and_sync_no_follow(&parent).unwrap();
        for sequence in 0..64 {
            std::fs::write(
                parent.join(format!(".settings-{}-{sequence}.tmp", std::process::id())),
                b"stale",
            )
            .unwrap();
        }
        let path = parent.join("settings.json");
        std::fs::write(&path, b"old document").unwrap();
        let sequence = AtomicU64::new(0);
        assert!(
            Writer::acquire(&path, &mut DocumentState::default())
                .unwrap()
                .publish(b"new document", true, &sequence, Publisher::sync_all)
                .is_err()
        );
        assert_eq!(sequence.load(Ordering::Relaxed), 64);
        assert_eq!(std::fs::read(path).unwrap(), b"old document");
        for sequence in 0..64 {
            assert_eq!(
                std::fs::read(
                    parent.join(format!(".settings-{}-{sequence}.tmp", std::process::id()))
                )
                .unwrap(),
                b"stale"
            );
        }
    }

    #[test]
    fn empty_file_respects_the_encoded_limit_before_creating_the_parent() {
        let home = tempfile::tempdir().unwrap();
        let config = LocalSettingsConfig {
            path: home.path().join("missing/settings.json"),
            maximum_document_bytes: 1,
        };
        assert!(matches!(
            create_empty(&config),
            Err(SettingsError::InvalidInput(_))
        ));
        assert!(!home.path().join("missing").exists());
    }

    #[test]
    fn preparing_an_empty_file_cannot_replace_a_concurrent_creator() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("config/settings.json");
        let mut state = DocumentState::default();
        let lock = Writer::acquire(&path, &mut state).unwrap();
        std::fs::write(&path, b"concurrent").unwrap();
        let sequence = AtomicU64::new(0);
        assert!(
            lock.publish(b"{}", false, &sequence, Publisher::sync_all)
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"concurrent");
        assert!(
            !path
                .with_file_name(format!(".settings-{}-0.tmp", std::process::id()))
                .exists()
        );
    }

    #[test]
    fn final_sync_failure_is_unknown_and_the_new_document_is_visible() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("state/settings.json");
        let mut state = DocumentState::default();
        let lock = Writer::acquire(&path, &mut state).unwrap();
        std::fs::write(&path, b"old").unwrap();
        let result = lock.publish(b"new", true, &AtomicU64::new(0), |_| {
            Err(io::Error::other("injected final sync EIO"))
        });
        assert!(matches!(result, Err(SettingsError::OutcomeUnknown(_))));
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert!(
            !path
                .with_file_name(format!(".settings-{}-0.tmp", std::process::id()))
                .exists()
        );
    }
}
