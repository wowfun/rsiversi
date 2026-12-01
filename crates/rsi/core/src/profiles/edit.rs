use super::{
    ApplicationProfileId, HostProfileId, MAXIMUM_PROFILE_DOCUMENT_BYTES, ProfileCatalog,
    ProfileCatalogError, STANDARD_HOST_PROFILE, reject_builtin_target, reject_legacy_application,
};
use rsi_files_native_fs::open_absolute_directory_no_follow;
use rsi_host::{Host, HostProfileEditPreview};
use sha2::{Digest as _, Sha256};
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

#[cfg(unix)]
use rustix::fs::{Mode, OFlags, openat};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

mod leaf;
pub use leaf::HostLeafEdit;

#[cfg(unix)]
pub(super) type EditDirectory = File;
#[cfg(windows)]
pub(super) type EditDirectory = rsi_files_native_fs::Directory;

pub(super) fn open_edit_directory(path: &Path) -> Result<EditDirectory, ProfileEditError> {
    let directory = open_absolute_directory_no_follow(path)?;
    #[cfg(unix)]
    return Ok(directory.into_std_file());
    #[cfg(windows)]
    return Ok(directory);
}

/// Failure before source publication. No variant reports a Runtime apply result.
#[derive(Debug, thiserror::Error)]
pub enum ProfileEditError {
    /// Source selection was not a writable user catalog document.
    #[error(transparent)]
    Catalog(#[from] ProfileCatalogError),
    /// The proposed program failed pure compilation or factory resolution.
    #[error(transparent)]
    Preview(#[from] rsi_host::HostError),
    /// The source, parent identity or captured dependencies changed since preview.
    #[error("Profile sources changed; preview the edit again")]
    Conflict,
    /// Another cooperating writer currently owns this Profile directory.
    #[error("Profile directory is locked by another writer")]
    Busy,
    /// The root or prospective bytes exceeded the catalog's document bound.
    #[error("Profile source exceeds the document byte limit")]
    TooLarge,
    /// A source was a symlink, special file or lacked a stable native identity.
    #[error("Profile edit requires a regular source and a stable directory")]
    InvalidSource,
    /// The selected identity is not one existing plugin leaf.
    #[error("Profile target must be an existing plugin leaf")]
    NotLeaf,
    /// Enabling the leaf would remain blocked by this disabled ancestor.
    #[error("Profile leaf is blocked by disabled ancestor {0}")]
    DisabledAncestor(String),
    /// The literal configuration exceeds the leaf editor's closed input bounds.
    #[error("Profile leaf configuration exceeds its JSON bounds")]
    ConfigurationBounds,
    /// A native operation failed before the root was published.
    #[error("Profile source operation failed: {0}")]
    Io(#[from] std::io::Error),
}

/// One source publication, independent of Profile apply, restart or rollback.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileEditReceipt {
    /// Selected source path when the edit was previewed.
    pub path: PathBuf,
    /// Complete prospective source-program digest accepted by pure preview.
    pub source_digest: String,
    /// Whether directory sync completed after successful atomic replacement.
    pub directory_synced: bool,
}

/// One bounded, non-cloneable edit bound to a source and a frozen Host.
/// Dropping it performs no write; committing consumes its authority exactly once.
pub struct ProfileEdit<'host> {
    host: &'host Host,
    path: PathBuf,
    directory: EditDirectory,
    #[cfg(windows)]
    directory_identity: [u8; 24],
    original: Vec<u8>,
    proposed: Vec<u8>,
    effective: HostProfileEditPreview,
    review_digest: String,
    prepared: bool,
}

impl std::fmt::Debug for ProfileEdit<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProfileEdit")
            .field("path", &self.path)
            .field("original_bytes", &self.original.len())
            .field("proposed_bytes", &self.proposed.len())
            .field("effective", &self.effective)
            .field("prepared", &self.prepared)
            .finish_non_exhaustive()
    }
}

impl ProfileCatalog {
    /// Previews one existing user Host source against an explicit frozen Host.
    pub fn preview_host_edit<'host>(
        &self,
        host: &'host Host,
        id: &HostProfileId,
        contents: &[u8],
    ) -> Result<ProfileEdit<'host>, ProfileEditError> {
        reject_builtin_target(
            "Host Profile",
            id.as_str(),
            id.as_str() == STANDARD_HOST_PROFILE,
        )?;
        ProfileEdit::preview(host, self.host_path(id), contents)
    }

    /// Previews one existing user Application source, including an invalid old source.
    pub fn preview_application_edit<'host>(
        &self,
        host: &'host Host,
        id: &ApplicationProfileId,
        contents: &[u8],
    ) -> Result<ProfileEdit<'host>, ProfileEditError> {
        reject_builtin_target(
            "Application Profile",
            id.as_str(),
            self.applications.profiles().contains_key(id),
        )?;
        if id.as_str() == "session" {
            return Err(ProfileCatalogError::RetiredApplication.into());
        }
        let path = self.application_path(id);
        reject_legacy_application(&path)?;
        ProfileEdit::preview(host, path, contents)
    }
}

impl<'host> ProfileEdit<'host> {
    fn preview(
        host: &'host Host,
        path: PathBuf,
        contents: &[u8],
    ) -> Result<Self, ProfileEditError> {
        if contents.len() > MAXIMUM_PROFILE_DOCUMENT_BYTES {
            return Err(ProfileEditError::TooLarge);
        }
        let parent = path.parent().ok_or(ProfileEditError::InvalidSource)?;
        let directory = open_edit_directory(parent)?;
        #[cfg(windows)]
        let directory_identity = directory.version()?.identity;
        let original = read_root(&directory, &path)?.0;
        let effective = host.preview_file_edit(&path, contents)?;
        let mut review = Sha256::new();
        super::hash_component(&mut review, b"domain", b"rsi.profile.edit.v1");
        super::hash_path(&mut review, b"path", &path);
        #[cfg(unix)]
        {
            let identity = directory.metadata()?;
            super::hash_component(
                &mut review,
                b"directory-device",
                &identity.dev().to_le_bytes(),
            );
            super::hash_component(
                &mut review,
                b"directory-inode",
                &identity.ino().to_le_bytes(),
            );
        }
        #[cfg(windows)]
        {
            super::hash_component(&mut review, b"directory-identity", &directory_identity);
        }
        super::hash_component(&mut review, b"original", &sha256(&original));
        super::hash_component(
            &mut review,
            b"proposed",
            effective.proposed.source_digest().as_bytes(),
        );
        super::hash_component(&mut review, b"host", host.composition_digest()?.as_bytes());
        let edit = Self {
            host,
            path,
            directory,
            #[cfg(windows)]
            directory_identity,
            original,
            proposed: contents.to_vec(),
            effective,
            review_digest: hex::encode(review.finalize()),
            prepared: false,
        };
        edit.check_root()?;
        // The compiled root must be the exact selected source, not a redirected path.
        let root = edit
            .effective
            .sources
            .iter()
            .find(|source| same_compiled_root_path(&source.path, &edit.path))
            .ok_or(ProfileEditError::Conflict)?;
        if root.sha256 != sha256(&edit.proposed) {
            return Err(ProfileEditError::Conflict);
        }
        Ok(edit)
    }

    /// Original explicit source bytes, potentially containing user secrets.
    pub fn original_source(&self) -> &[u8] {
        &self.original
    }

    /// Prospective explicit source bytes, potentially containing user secrets.
    pub fn proposed_source(&self) -> &[u8] {
        &self.proposed
    }

    /// Redacted effective tree and resolved identities; see [`Self::is_prepared`].
    pub const fn effective(&self) -> &HostProfileEditPreview {
        &self.effective
    }

    /// Whether the enabled proposal and any changed disabled config were prepared.
    pub const fn is_prepared(&self) -> bool {
        self.prepared
    }

    /// Selected writable root; includes cannot be selected through this value.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stable comparison key for the root, proposal and frozen composition, not a credential.
    pub fn review_digest(&self) -> &str {
        &self.review_digest
    }

    /// Publishes exactly this source edit, without applying or rolling back a Runtime.
    pub fn commit_once(self) -> Result<ProfileEditReceipt, ProfileEditError> {
        let _lock = self.acquire_writer_lock()?;
        #[cfg_attr(windows, allow(unused_variables))]
        let mode = self.check_root()?;
        self.check_dependencies()?;
        let mut staged = Staged::create(&self.directory)?;
        {
            let file = staged.file.as_mut().expect("fresh staged file handle");
            #[cfg(unix)]
            file.set_permissions(std::fs::Permissions::from_mode(mode & 0o777))?;
            file.write_all(&self.proposed)?;
            file.sync_all()?;
        }
        drop(staged.file.take());
        self.check_root()?;
        self.check_dependencies()?;
        let target_name = self
            .path
            .file_name()
            .ok_or(ProfileEditError::InvalidSource)?;
        #[cfg(unix)]
        rustix::fs::renameat(&self.directory, &staged.name, &self.directory, target_name)
            .map_err(std::io::Error::from)?;
        #[cfg(windows)]
        self.directory.publish_child(
            Path::new(&staged.name),
            Path::new(target_name),
            rsi_files_native_fs::EntryKind::File,
            true,
        )?;
        staged.published = true;
        // No fallible operation after publication may pretend the source was unwritten.
        let directory_synced = self.directory.sync_all().is_ok();
        Ok(ProfileEditReceipt {
            path: self.path.clone(),
            source_digest: self.effective.proposed.source_digest().to_owned(),
            directory_synced,
        })
    }

    fn acquire_writer_lock(&self) -> Result<crate::writer_lock::WriterLock, ProfileEditError> {
        #[cfg(unix)]
        let lock_file = self.directory.try_clone()?;
        #[cfg(windows)]
        let lock_file = {
            use std::os::windows::fs::OpenOptionsExt as _;
            let root = std::env::temp_dir().join("rsi-profile-locks");
            std::fs::create_dir_all(&root)?;
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .share_mode(0x0000_0001 | 0x0000_0002)
                .open(root.join(format!("{}.lock", hex::encode(self.directory_identity))))?
        };
        crate::writer_lock::WriterLock::acquire(lock_file).map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => ProfileEditError::Busy,
            std::fs::TryLockError::Error(error) => ProfileEditError::Io(error),
        })
    }

    fn check_root(&self) -> Result<u32, ProfileEditError> {
        let parent = self.path.parent().ok_or(ProfileEditError::InvalidSource)?;
        let current = open_edit_directory(parent).map_err(|_| ProfileEditError::Conflict)?;
        #[cfg(unix)]
        {
            let current = current.metadata()?;
            let opened = self.directory.metadata()?;
            if current.dev() != opened.dev() || current.ino() != opened.ino() {
                return Err(ProfileEditError::Conflict);
            }
        }
        #[cfg(windows)]
        {
            let current_id = current
                .version()
                .map_err(|_| ProfileEditError::Conflict)?
                .identity;
            let opened_id = self
                .directory
                .version()
                .map_err(|_| ProfileEditError::Conflict)?
                .identity;
            if current_id != self.directory_identity || opened_id != self.directory_identity {
                return Err(ProfileEditError::Conflict);
            }
        }
        let (bytes, mode) = read_root(&self.directory, &self.path)?;
        if sha256(&bytes) != sha256(&self.original) {
            return Err(ProfileEditError::Conflict);
        }
        Ok(mode)
    }

    fn check_dependencies(&self) -> Result<(), ProfileEditError> {
        let current = self
            .host
            .preview_file_edit(&self.path, &self.proposed)
            .map_err(|_| ProfileEditError::Conflict)?;
        if current.sources != self.effective.sources || current.proposed != self.effective.proposed
        {
            return Err(ProfileEditError::Conflict);
        }
        Ok(())
    }
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

#[cfg(unix)]
fn same_compiled_root_path(compiled: &Path, selected: &Path) -> bool {
    compiled == selected
}

#[cfg(windows)]
fn same_compiled_root_path(compiled: &Path, selected: &Path) -> bool {
    strip_verbatim_disk_prefix(compiled) == strip_verbatim_disk_prefix(selected)
}

#[cfg(windows)]
fn strip_verbatim_disk_prefix(path: &Path) -> PathBuf {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    let is_verbatim_drive = units.len() >= 7
        && units[0..4]
            == [
                u16::from(b'\\'),
                u16::from(b'\\'),
                u16::from(b'?'),
                u16::from(b'\\'),
            ]
        && ((u16::from(b'A')..=u16::from(b'Z')).contains(&units[4])
            || (u16::from(b'a')..=u16::from(b'z')).contains(&units[4]))
        && units[5] == u16::from(b':')
        && (units[6] == u16::from(b'\\') || units[6] == u16::from(b'/'));
    if is_verbatim_drive {
        PathBuf::from(OsString::from_wide(&units[4..]))
    } else {
        path.to_path_buf()
    }
}

#[cfg(unix)]
pub(super) fn read_root(directory: &File, path: &Path) -> Result<(Vec<u8>, u32), ProfileEditError> {
    let name = path.file_name().ok_or(ProfileEditError::InvalidSource)?;
    let file = openat(
        directory,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map(File::from)
    .map_err(std::io::Error::from)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(ProfileEditError::InvalidSource);
    }
    if metadata.len() > MAXIMUM_PROFILE_DOCUMENT_BYTES as u64 {
        return Err(ProfileEditError::TooLarge);
    }
    let mut bytes = Vec::new();
    file.take(MAXIMUM_PROFILE_DOCUMENT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAXIMUM_PROFILE_DOCUMENT_BYTES {
        return Err(ProfileEditError::TooLarge);
    }
    Ok((bytes, metadata.mode()))
}

#[cfg(windows)]
pub(super) fn read_root(
    directory: &rsi_files_native_fs::Directory,
    path: &Path,
) -> Result<(Vec<u8>, u32), ProfileEditError> {
    let name = Path::new(path.file_name().ok_or(ProfileEditError::InvalidSource)?);
    match directory.child_kind(name) {
        Ok(rsi_files_native_fs::EntryKind::File) => {}
        Ok(_) => return Err(ProfileEditError::InvalidSource),
        Err(error) if rsi_files_native_fs::is_link_rejection(&error) => {
            return Err(ProfileEditError::InvalidSource);
        }
        Err(error) => return Err(ProfileEditError::Io(error)),
    }
    let file =
        rsi_files_native_fs::open_relative_file_no_follow(directory, name).map_err(|error| {
            if rsi_files_native_fs::is_link_rejection(&error) {
                ProfileEditError::InvalidSource
            } else {
                ProfileEditError::Io(error)
            }
        })?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(ProfileEditError::InvalidSource);
    }
    if metadata.len() > MAXIMUM_PROFILE_DOCUMENT_BYTES as u64 {
        return Err(ProfileEditError::TooLarge);
    }
    let mut bytes = Vec::new();
    file.take(MAXIMUM_PROFILE_DOCUMENT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAXIMUM_PROFILE_DOCUMENT_BYTES {
        return Err(ProfileEditError::TooLarge);
    }
    Ok((bytes, 0))
}

struct Staged<'directory> {
    directory: &'directory EditDirectory,
    name: String,
    file: Option<File>,
    published: bool,
}

impl<'directory> Staged<'directory> {
    fn create(directory: &'directory EditDirectory) -> Result<Self, ProfileEditError> {
        let mut random = [0; 16];
        getrandom::fill(&mut random)
            .map_err(|_| std::io::Error::other("temporary name entropy unavailable"))?;
        let name = format!(".rsi-profile-{}.tmp", hex::encode(random));
        #[cfg(unix)]
        let file = openat(
            directory,
            &name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::RUSR | Mode::WUSR,
        )
        .map(File::from)
        .map_err(std::io::Error::from)?;
        #[cfg(windows)]
        let file = rsi_files_native_fs::create_relative_private_file_no_follow(
            directory,
            Path::new(&name),
        )?;
        Ok(Self {
            directory,
            name,
            file: Some(file),
            published: false,
        })
    }
}

impl Drop for Staged<'_> {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.published {
            #[cfg(unix)]
            let _ = rustix::fs::unlinkat(self.directory, &self.name, rustix::fs::AtFlags::empty());
            #[cfg(windows)]
            let _ = self.directory.remove_child(Path::new(&self.name));
        }
    }
}
