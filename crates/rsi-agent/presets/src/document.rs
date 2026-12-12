//! Working copies retain the opened preset directory throughout publication.
use crate::catalog::{io_error, read_utf8_file};
use crate::{COMPOSITION_FILE, PresetError, Result};
use rsi_files_native_fs::{
    Directory, EntryKind, FileStamp, create_relative_private_file_no_follow, file_stamp,
    open_absolute_directory_no_follow, open_relative_file_no_follow, stamp_version,
};
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn open_directory(path: &Path) -> Result<Directory> {
    #[cfg(unix)]
    let directory = rsi_files_native_fs::resolve_absolute_root_alias(path, false)
        .and_then(|resolved| open_absolute_directory_no_follow(&resolved));
    #[cfg(windows)]
    let directory = open_absolute_directory_no_follow(path);
    directory.map_err(|error| io_error("open preset directory", path, error))
}

fn open_source(directory: &Directory) -> std::io::Result<(File, FileStamp)> {
    let file = open_relative_file_no_follow(directory, Path::new(COMPOSITION_FILE))?;
    let stamp = file_stamp(&file)?;
    Ok((file, stamp))
}

pub(crate) fn read(path: &Path, maximum: u64) -> Result<(String, String)> {
    let directory = open_directory(path)?;
    let broken = |reason: &str| PresetError::BrokenPreset {
        id: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        reason: reason.to_owned(),
    };
    let (file, stamp) = open_source(&directory)
        .map_err(|_| broken("the composition file is unavailable or not a regular file"))?;
    if stamp.len > maximum {
        return Err(broken(&format!(
            "the composition file {COMPOSITION_FILE} exceeds {maximum} bytes"
        )));
    }
    let content = read_utf8_file(
        &file,
        &path.join(COMPOSITION_FILE),
        "read composition",
        stamp.len,
        maximum,
    )?;
    if file_stamp(&file).map_err(|error| io_error("check read version", path, error))? != stamp {
        return Err(PresetError::RevisionConflict);
    }
    Ok((content, stamp_version(&stamp)))
}

fn verify(directory: &Directory, expected: &str) -> Result<()> {
    let (_, current) = open_source(directory).map_err(|_| PresetError::RevisionConflict)?;
    if stamp_version(&current) != expected {
        return Err(PresetError::RevisionConflict);
    }
    Ok(())
}

pub(crate) fn check_revision(path: &Path, expected: &str) -> Result<()> {
    verify(&open_directory(path)?, expected)
}

pub(crate) fn replace(path: &Path, expected: &str, content: &str) -> Result<()> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let directory = open_directory(path)?;
    let serial = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temporary = PathBuf::from(format!(".rsi-edit-{}-{serial}.tmp", std::process::id()));
    let mut file = create_relative_private_file_no_follow(&directory, &temporary)
        .map_err(|error| io_error("stage preset", path, error))?;
    let written = file
        .write_all(content.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    let publish = written
        .map_err(|error| io_error("write staged preset", path, error))
        .and_then(|()| verify(&directory, expected))
        .and_then(|()| {
            directory
                .publish_child(
                    &temporary,
                    Path::new(COMPOSITION_FILE),
                    EntryKind::File,
                    true,
                )
                .map_err(|error| io_error("publish preset", path, error))
        });
    if publish.is_err() {
        let _ = directory.remove_child(&temporary);
    }
    publish?;
    directory
        .sync_all()
        .map_err(|error| io_error("sync published preset", path, error))
}

#[cfg(all(windows, test))]
#[test]
fn rejects_verbatim_input_without_reopening_by_path() {
    let temp = tempfile::tempdir().unwrap();
    let verbatim = temp.path().canonicalize().unwrap();
    assert!(open_directory(&verbatim).is_err());
}
