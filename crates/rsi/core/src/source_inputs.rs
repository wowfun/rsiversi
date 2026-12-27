//! Shared bounded input capture for explicitly trusted local build recipes.
use rsi_files_native_fs::{
    Directory, open_relative_directory_no_follow, open_relative_file_no_follow,
};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeSet,
    io::{self, Read as _},
    path::{Component, Path, PathBuf},
};

pub(crate) const MAX_ENTRIES: usize = 1024;
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub(crate) enum InputError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("source input limit: {0}")]
    Capacity(&'static str),
    #[error("source inputs changed during capture")]
    Changed,
    #[error(transparent)]
    Io(#[from] io::Error),
}
type Result<T> = std::result::Result<T, InputError>;
fn invalid(message: &'static str) -> InputError {
    InputError::Invalid(message)
}

pub(crate) fn relative(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty()
        || path.as_os_str().len() > 4096
        || path
            .components()
            .enumerate()
            .any(|(index, part)| index >= 32 || !matches!(part, Component::Normal(_)))
    {
        return Err(invalid(
            "build input must be a bounded confined relative path",
        ));
    }
    Ok(())
}

pub(crate) fn layout(output: &Path, inputs: &[PathBuf]) -> Result<()> {
    relative(output)?;
    let directory = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .filter(|_| output.file_name() == Some(std::ffi::OsStr::new("package.json")))
        .ok_or_else(|| invalid("source output needs a dedicated package.json directory"))?;
    if inputs.is_empty() || inputs.len() > 256 {
        return Err(invalid("source inputs exceed bounds"));
    }
    let directory = path_key(directory);
    for input in inputs {
        relative(input)?;
        let input = path_key(input);
        if input.starts_with(&directory) || directory.starts_with(input) {
            return Err(invalid("source output overlaps observed inputs"));
        }
    }
    Ok(())
}
pub(crate) fn path_key(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(path.to_string_lossy().to_uppercase())
    }
    #[cfg(not(windows))]
    {
        path.to_owned()
    }
}

/// Reads only through the retained directory authority, with finite traversal and bytes.
pub(crate) fn fingerprint(root: &Directory, inputs: &[PathBuf]) -> Result<String> {
    fingerprint_with(root, inputs, |_| {})
}

fn fingerprint_with(
    root: &Directory,
    inputs: &[PathBuf],
    mut observe: impl FnMut(Entry<'_>),
) -> Result<String> {
    rsi_counters::observe!(Fingerprinting);
    rsi_counters::observe!(Hashing);
    let mut hash = Sha256::new();
    hash.update(b"rsi.source-inputs/v1\0");
    let mut buffer = vec![0; 64 * 1024];
    walk(root, inputs, |path, entry| {
        let spelling = path.as_os_str().as_encoded_bytes();
        hash.update((spelling.len() as u64).to_le_bytes());
        hash.update(spelling);
        match &entry {
            Entry::Missing => hash.update(b"missing"),
            Entry::Directory(..) => hash.update(b"directory"),
            Entry::File(file, before, metadata) => {
                hash.update(b"file");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt as _;
                    hash.update(metadata.mode().to_le_bytes());
                }
                let mut reader = (*file).take(metadata.len() + 1);
                rsi_counters::observe!(Hashing);
                let mut content = Sha256::new();
                let mut count = 0;
                loop {
                    let length = reader.read(&mut buffer)?;
                    if length == 0 {
                        break;
                    }
                    count += length as u64;
                    content.update(&buffer[..length]);
                }
                if count != metadata.len() || &file_snapshot(file)?.0 != before {
                    return Err(InputError::Changed);
                }
                hash.update(count.to_le_bytes());
                hash.update(content.finalize());
            }
        }
        observe(entry);
        Ok(())
    })?;
    Ok(format!("{:x}", hash.finalize()))
}

enum Entry<'a> {
    Missing,
    Directory(&'a Directory, &'a Stamp),
    File(&'a std::fs::File, Stamp, &'a std::fs::Metadata),
}

fn walk(
    root: &Directory,
    inputs: &[PathBuf],
    mut visit: impl FnMut(&Path, Entry<'_>) -> Result<()>,
) -> Result<()> {
    if inputs.len() > MAX_ENTRIES {
        return Err(InputError::Capacity("build input entries"));
    }
    let mut pending: Vec<_> = inputs.iter().cloned().map(|path| (path, false)).collect();
    pending.sort();
    let mut visited = BTreeSet::new();
    let mut total = 0;
    while let Some((path, regular_file)) = pending.pop() {
        relative(&path)?;
        if !visited.insert(path.clone()) {
            continue;
        }
        if !regular_file {
            match open_relative_directory_no_follow(root, &path) {
                Ok(directory) => {
                    let before = directory_stamp(&directory)?;
                    visit(&path, Entry::Directory(&directory, &before))?;
                    let start = pending.len();
                    for child in directory.entries()? {
                        if visited.len() + pending.len() >= MAX_ENTRIES {
                            return Err(InputError::Capacity("build input entries"));
                        }
                        let child = child?;
                        let regular = match child.file_type()? {
                            rsi_files_native_fs::EntryKind::File => true,
                            rsi_files_native_fs::EntryKind::Directory => false,
                            _ => return Err(invalid("regular build inputs required")),
                        };
                        pending.push((path.join(child.file_name()), regular));
                    }
                    if directory_stamp(&directory)? != before {
                        return Err(InputError::Changed);
                    }
                    pending[start..].sort();
                    continue;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    visit(&path, Entry::Missing)?;
                    continue;
                }
                Err(error) if error.kind() == io::ErrorKind::NotADirectory => {}
                Err(error) => return Err(error.into()),
            }
        }
        let file = open_relative_file_no_follow(root, &path)?;
        let (stamp, metadata) = file_snapshot(&file)?;
        if !metadata.is_file() {
            return Err(invalid("regular build inputs required"));
        }
        if metadata.len() > MAX_FILE_BYTES.min(MAX_TOTAL_BYTES - total) {
            return Err(InputError::Capacity("build input bytes"));
        }
        total += metadata.len();
        visit(&path, Entry::File(&file, stamp, &metadata))?;
    }
    Ok(())
}

/// Metadata and notifications are change hints only. Publication always reads content.
#[cfg(any(test, target_os = "linux", windows))]
#[derive(Debug)]
pub(crate) struct Observation {
    stamps: Vec<Option<Stamp>>,
    #[cfg(target_os = "linux")]
    pub(crate) signal: Option<std::os::fd::OwnedFd>,
}

#[cfg(any(test, target_os = "linux", windows))]
impl Observation {
    pub(crate) fn scan(
        root: &Directory,
        inputs: &[PathBuf],
        previous: Option<&Self>,
    ) -> Result<(Self, Option<String>)> {
        let mut observed = Self {
            stamps: Vec::with_capacity(inputs.len()),
            #[cfg(target_os = "linux")]
            signal: watch_parents(root, inputs).ok(),
        };
        let mut record = |entry: Entry<'_>| {
            let stamp = match entry {
                Entry::Missing => None,
                Entry::File(_, stamp, _) => Some(stamp),
                Entry::Directory(directory, stamp) => {
                    #[cfg(not(target_os = "linux"))]
                    let _ = directory;
                    #[cfg(target_os = "linux")]
                    if let Some(fd) = &observed.signal
                        && directory.watch_subtree_dir(fd).is_err()
                    {
                        observed.signal = None;
                    }
                    Some(stamp.to_owned())
                }
            };
            observed.stamps.push(stamp);
        };
        let content = if let Some(previous) = previous {
            walk(root, inputs, |_, entry| {
                record(entry);
                Ok(())
            })?;
            (observed.stamps != previous.stamps)
                .then(|| fingerprint(root, inputs))
                .transpose()?
        } else {
            // Arm the new watches during the first or periodic content pass.
            Some(fingerprint_with(root, inputs, record)?)
        };
        Ok((observed, content))
    }
}

// Explicit file inputs can be replaced by rename, or absent at the start.
#[cfg(target_os = "linux")]
fn watch_parents(root: &Directory, inputs: &[PathBuf]) -> io::Result<std::os::fd::OwnedFd> {
    let fd = rsi_files_native_fs::init_subtree_signal()?;
    let parents: BTreeSet<_> = inputs.iter().filter_map(|p| p.parent()).collect();
    for parent in parents {
        if parent.as_os_str().is_empty() {
            root.watch_subtree_dir(&fd)?;
        } else {
            open_relative_directory_no_follow(root, parent)?.watch_subtree_dir(&fd)?;
        }
    }
    Ok(fd)
}

#[cfg(unix)]
type Stamp = (u64, u64, u64, i64, i64, i64, i64, u32);
#[cfg(windows)]
type Stamp = rsi_files_native_fs::FileVersion;
#[cfg(unix)]
fn metadata_stamp(metadata: &std::fs::Metadata) -> Stamp {
    rsi_counters::observe!(Fingerprinting);
    use std::os::unix::fs::MetadataExt as _;
    (
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.ctime(),
        metadata.ctime_nsec(),
        metadata.mode(),
    )
}
fn file_snapshot(file: &std::fs::File) -> io::Result<(Stamp, std::fs::Metadata)> {
    let metadata = file.metadata()?;
    #[cfg(unix)]
    let stamp = metadata_stamp(&metadata);
    #[cfg(windows)]
    let stamp = {
        rsi_counters::observe!(Fingerprinting);
        rsi_files_native_fs::file_version(file)?
    };
    Ok((stamp, metadata))
}
fn directory_stamp(directory: &Directory) -> io::Result<Stamp> {
    #[cfg(unix)]
    {
        Ok(metadata_stamp(&directory.dir_metadata()?))
    }
    #[cfg(windows)]
    {
        rsi_counters::observe!(Fingerprinting);
        directory.version()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn one_change_signal_covers_nested_content_and_missing_siblings() {
        use tokio::io::{Interest, unix::AsyncFd};

        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().canonicalize().unwrap();
        std::fs::create_dir_all(path.join("tree/branch")).unwrap();
        std::fs::write(path.join("tree/branch/input"), "first").unwrap();
        let root = rsi_files_native_fs::open_absolute_directory_no_follow(&path).unwrap();
        let inputs = ["tree".into(), "missing".into()];

        for name in ["tree/branch/input", "missing"] {
            let (observed, _) = Observation::scan(&root, &inputs, None).unwrap();
            let signal =
                AsyncFd::with_interest(observed.signal.unwrap(), Interest::READABLE).unwrap();
            std::fs::write(path.join(name), "other").unwrap();
            let ready = tokio::time::timeout(std::time::Duration::from_secs(3), signal.readable())
                .await
                .expect("input signal")
                .unwrap();
            assert!(ready.ready().is_readable());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_inside_an_input_directory_is_never_an_input_file() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().canonicalize().unwrap();
        std::fs::create_dir(path.join("tree")).unwrap();
        std::fs::write(path.join("outside"), "sensitive").unwrap();
        std::os::unix::fs::symlink("../outside", path.join("tree/link")).unwrap();
        let root = rsi_files_native_fs::open_absolute_directory_no_follow(&path).unwrap();
        let inputs = ["tree".into()];
        assert!(Observation::scan(&root, &inputs, None).is_err());
        assert!(fingerprint(&root, &inputs).is_err());
    }

    #[test]
    fn explicit_tree_tracks_missing_added_and_changed_files_and_rejects_escape() {
        let temporary = tempfile::tempdir().unwrap();
        let path =
            rsi_files_native_fs::resolve_absolute_root_alias(temporary.path(), false).unwrap();
        std::fs::create_dir(path.join("tree")).unwrap();
        std::fs::write(path.join("tree/input"), "first").unwrap();
        let root = rsi_files_native_fs::open_absolute_directory_no_follow(&path).unwrap();
        let inputs = vec![PathBuf::from("tree"), PathBuf::from("missing")];
        let (first_hint, first) = Observation::scan(&root, &inputs, None).unwrap();
        let first = first.unwrap();
        let (_, unchanged) = Observation::scan(&root, &inputs, Some(&first_hint)).unwrap();
        assert!(unchanged.is_none());
        assert_eq!(first, fingerprint(&root, &inputs).unwrap());
        std::fs::write(path.join("tree/input"), "other").unwrap();
        // Same-size writes can share a filesystem timestamp; only content is identity.
        let (edited_hint, edited) = Observation::scan(&root, &inputs, None).unwrap();
        let edited = edited.unwrap();
        assert_ne!(first, edited);
        std::fs::write(path.join("missing"), "added").unwrap();
        let (_, added) = Observation::scan(&root, &inputs, Some(&edited_hint)).unwrap();
        assert_eq!(added.unwrap(), fingerprint(&root, &inputs).unwrap());
        assert_ne!(edited, fingerprint(&root, &inputs).unwrap());
        assert!(fingerprint(&root, &[PathBuf::from("../outside")]).is_err());
        let file = std::fs::File::create(path.join("too-large")).unwrap();
        file.set_len(MAX_FILE_BYTES + 1).unwrap();
        assert!(fingerprint(&root, &[PathBuf::from("too-large")]).is_err());
    }
}
