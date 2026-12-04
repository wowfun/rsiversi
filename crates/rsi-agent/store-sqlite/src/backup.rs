//! Consistent closed-Store backup and physical byte-footprint accounting.

use super::{Path, Result, StoreError, filesystem, io_error, offline_maintenance, session_log};
use rsi_files_native_fs::EntryKind;
use serde::{Deserialize, Serialize};
use std::io::Write as _;

/// Physical byte breakdown of an Agent Store root across SQLite, WAL, Session logs,
/// Context checkpoints, and immutable CAS objects.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct StoreFootprint {
    /// Bytes occupied by `sessions.sqlite3`.
    pub db_bytes: u64,
    /// Bytes occupied by `sessions.sqlite3-wal` (`0` when cleanly closed/truncated).
    pub wal_bytes: u64,
    /// Aggregate bytes occupied by `sessions/<shard>/*.log.zst`.
    pub log_bytes: u64,
    /// Aggregate bytes occupied by `sessions/<shard>/*.ckpt.zst`.
    pub ckpt_bytes: u64,
    /// Aggregate bytes occupied by regular CAS payload files in `cas/`.
    pub cas_bytes: u64,
    /// Sum of `db_bytes + wal_bytes + log_bytes + ckpt_bytes + cas_bytes`.
    pub total_bytes: u64,
}

/// Measures the durable physical byte footprint of an existing Store root without following links.
pub fn store_footprint(root: impl AsRef<Path>) -> Result<StoreFootprint> {
    let root = filesystem::existing_root(root.as_ref())?;
    let root_dir =
        rsi_files_native_fs::open_absolute_directory_no_follow(&root).map_err(io_error)?;
    let db_bytes = optional_regular_file_len(&root_dir, "sessions.sqlite3")?;
    let wal_bytes = optional_regular_file_len(&root_dir, "sessions.sqlite3-wal")?;
    let mut log_bytes = 0_u64;
    let mut ckpt_bytes = 0_u64;

    match rsi_files_native_fs::open_relative_directory_no_follow(&root_dir, Path::new("sessions")) {
        Ok(sessions_dir) => {
            for shard_entry in sessions_dir.entries().map_err(io_error)? {
                let shard_entry = shard_entry.map_err(io_error)?;
                let shard_name = shard_entry.file_name();
                if shard_name == "staging" || (cfg!(windows) && shard_name == ".rsi-namespace-pin")
                {
                    continue;
                }
                if !shard_entry.file_type().map_err(io_error)?.is_dir() {
                    continue;
                }
                let shard_dir = rsi_files_native_fs::open_relative_directory_no_follow(
                    &sessions_dir,
                    Path::new(&shard_name),
                )
                .map_err(io_error)?;
                for file_entry in shard_dir.entries().map_err(io_error)? {
                    let file_entry = file_entry.map_err(io_error)?;
                    let file_name = file_entry.file_name();
                    if cfg!(windows) && file_name == ".rsi-namespace-pin" {
                        continue;
                    }
                    if !file_entry.file_type().map_err(io_error)?.is_file() {
                        continue;
                    }
                    let Some(name_str) = file_name.to_str() else {
                        continue;
                    };
                    let len = regular_file_len(&shard_dir, Path::new(&file_name))?;
                    if name_str.ends_with(".log.zst") {
                        log_bytes = log_bytes.saturating_add(len);
                    } else if name_str.ends_with(".ckpt.zst") {
                        ckpt_bytes = ckpt_bytes.saturating_add(len);
                    }
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_error(error)),
    }

    let mut cas_bytes = 0_u64;
    match rsi_files_native_fs::open_relative_directory_no_follow(&root_dir, Path::new("cas")) {
        Ok(cas_dir) => {
            for entry in cas_dir.entries().map_err(io_error)? {
                let entry = entry.map_err(io_error)?;
                let name = entry.file_name();
                if name == "staging" || (cfg!(windows) && name == ".rsi-namespace-pin") {
                    continue;
                }
                if entry.file_type().map_err(io_error)?.is_file() {
                    let len = regular_file_len(&cas_dir, Path::new(&name))?;
                    cas_bytes = cas_bytes.saturating_add(len);
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_error(error)),
    }

    let total_bytes = db_bytes
        .saturating_add(wal_bytes)
        .saturating_add(log_bytes)
        .saturating_add(ckpt_bytes)
        .saturating_add(cas_bytes);
    Ok(StoreFootprint {
        db_bytes,
        wal_bytes,
        log_bytes,
        ckpt_bytes,
        cas_bytes,
        total_bytes,
    })
}

/// Copies a cleanly closed, settled Agent Store (`sessions.sqlite3`, `sessions/` logs and
/// checkpoints, and `cas/` objects) into an empty private destination directory, omitting
/// `.writer.lock`, `cas/staging`, and `sessions/staging`.
pub fn backup_closed_store(
    src_root: impl AsRef<Path>,
    dst_root: impl AsRef<Path>,
) -> Result<StoreFootprint> {
    let offline = filesystem::open_offline_catalog(src_root.as_ref())?;
    if let Some(offline) = &offline {
        offline_maintenance::require_settled(&offline.connection)?;
    }
    let dst = filesystem::prepare_root(dst_root.as_ref())?;
    if offline.as_ref().is_some_and(|source| source.root == dst) {
        return Err(StoreError::Invalid(
            "backup destination must differ from source Store root".into(),
        ));
    }
    let dst_dir = rsi_files_native_fs::open_absolute_directory_no_follow(&dst).map_err(io_error)?;
    if dst_dir
        .entries()
        .map_err(io_error)?
        .next()
        .transpose()
        .map_err(io_error)?
        .is_some()
    {
        return Err(StoreError::Invalid(
            "backup destination directory must be empty".into(),
        ));
    }

    let Some(offline) = offline else {
        let _lease = filesystem::acquire_writer_lock(&dst)?;
        dst_dir.sync_all().map_err(io_error)?;
        return Ok(StoreFootprint::default());
    };
    let src_dir =
        rsi_files_native_fs::open_absolute_directory_no_follow(&offline.root).map_err(io_error)?;
    let db_bytes = copy_private_file(&src_dir, &dst_dir, Path::new("sessions.sqlite3"))?;
    let mut log_bytes = 0_u64;
    let mut ckpt_bytes = 0_u64;

    match rsi_files_native_fs::open_relative_directory_no_follow(&src_dir, Path::new("sessions")) {
        Ok(src_sessions) => {
            let dst_sessions =
                session_log::ensure_child_directory(&dst_dir, "sessions", "Sessions directory")?;
            for shard_entry in src_sessions.entries().map_err(io_error)? {
                let shard_entry = shard_entry.map_err(io_error)?;
                let shard_name = shard_entry.file_name();
                if shard_name == "staging" || (cfg!(windows) && shard_name == ".rsi-namespace-pin")
                {
                    continue;
                }
                let kind = shard_entry.file_type().map_err(io_error)?;
                if !kind.is_dir() {
                    return Err(StoreError::Corrupt(
                        "unexpected non-directory entry in sessions root".into(),
                    ));
                }
                let shard_str = shard_name.to_str().ok_or_else(|| {
                    StoreError::Corrupt("session shard directory name is not UTF-8".into())
                })?;
                let src_shard = rsi_files_native_fs::open_relative_directory_no_follow(
                    &src_sessions,
                    Path::new(&shard_name),
                )
                .map_err(io_error)?;
                let dst_shard = session_log::ensure_child_directory(
                    &dst_sessions,
                    shard_str,
                    "Session shard directory",
                )?;
                let mut copied_in_shard = false;
                for file_entry in src_shard.entries().map_err(io_error)? {
                    let file_entry = file_entry.map_err(io_error)?;
                    let file_name = file_entry.file_name();
                    if cfg!(windows) && file_name == ".rsi-namespace-pin" {
                        continue;
                    }
                    if !file_entry.file_type().map_err(io_error)?.is_file() {
                        return Err(StoreError::Corrupt(
                            "session shard entry is not a regular file".into(),
                        ));
                    }
                    let name_str = file_name.to_str().ok_or_else(|| {
                        StoreError::Corrupt("session shard file name is not UTF-8".into())
                    })?;
                    let copied = copy_private_file(&src_shard, &dst_shard, Path::new(&file_name))?;
                    copied_in_shard = true;
                    if name_str.ends_with(".log.zst") {
                        log_bytes = log_bytes.saturating_add(copied);
                    } else if name_str.ends_with(".ckpt.zst") {
                        ckpt_bytes = ckpt_bytes.saturating_add(copied);
                    }
                }
                if copied_in_shard {
                    dst_shard.sync_all().map_err(io_error)?;
                }
            }
            dst_sessions.sync_all().map_err(io_error)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_error(error)),
    }

    let mut cas_bytes = 0_u64;
    match rsi_files_native_fs::open_relative_directory_no_follow(&src_dir, Path::new("cas")) {
        Ok(src_cas) => {
            let dst_cas = session_log::ensure_child_directory(&dst_dir, "cas", "CAS directory")?;
            let mut copied_in_cas = false;
            for entry in src_cas.entries().map_err(io_error)? {
                let entry = entry.map_err(io_error)?;
                let name = entry.file_name();
                if name == "staging" || (cfg!(windows) && name == ".rsi-namespace-pin") {
                    continue;
                }
                if !entry.file_type().map_err(io_error)?.is_file() {
                    return Err(StoreError::Corrupt(
                        "CAS entry in backup source is not a regular file".into(),
                    ));
                }
                let copied = copy_private_file(&src_cas, &dst_cas, Path::new(&name))?;
                cas_bytes = cas_bytes.saturating_add(copied);
                copied_in_cas = true;
            }
            if copied_in_cas {
                dst_cas.sync_all().map_err(io_error)?;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_error(error)),
    }

    dst_dir.sync_all().map_err(io_error)?;
    let total_bytes = db_bytes
        .saturating_add(log_bytes)
        .saturating_add(ckpt_bytes)
        .saturating_add(cas_bytes);
    Ok(StoreFootprint {
        db_bytes,
        wal_bytes: 0,
        log_bytes,
        ckpt_bytes,
        cas_bytes,
        total_bytes,
    })
}

fn optional_regular_file_len(dir: &rsi_files_native_fs::Directory, name: &str) -> Result<u64> {
    let rel = Path::new(name);
    match dir.child_kind(rel) {
        Ok(EntryKind::File) => regular_file_len(dir, rel),
        Ok(_) => Err(StoreError::Corrupt(format!(
            "Store entry `{name}` is not a regular file"
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(io_error(error)),
    }
}

fn regular_file_len(dir: &rsi_files_native_fs::Directory, name: &Path) -> Result<u64> {
    #[cfg(unix)]
    let file = rsi_files_native_fs::open_relative_file_no_follow(dir, name).map_err(io_error)?;
    #[cfg(windows)]
    let file =
        rsi_files_native_fs::open_relative_private_file_no_follow(dir, name).map_err(io_error)?;
    let metadata = file.metadata().map_err(io_error)?;
    if !metadata.is_file() {
        return Err(StoreError::Corrupt(
            "Store entry is not a regular file".into(),
        ));
    }
    Ok(metadata.len())
}

fn copy_private_file(
    src_dir: &rsi_files_native_fs::Directory,
    dst_dir: &rsi_files_native_fs::Directory,
    name: &Path,
) -> Result<u64> {
    #[cfg(unix)]
    let mut src =
        rsi_files_native_fs::open_relative_file_no_follow(src_dir, name).map_err(io_error)?;
    #[cfg(windows)]
    let mut src = rsi_files_native_fs::open_relative_private_file_no_follow(src_dir, name)
        .map_err(io_error)?;
    let expected = src.metadata().map_err(io_error)?.len();
    let mut dst = rsi_files_native_fs::create_relative_private_file_no_follow(dst_dir, name)
        .map_err(io_error)?;
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut copied = 0_u64;
    loop {
        let read = filesystem::read_retry(&mut src, &mut buffer).map_err(io_error)?;
        if read == 0 {
            break;
        }
        dst.write_all(&buffer[..read]).map_err(io_error)?;
        copied = copied.saturating_add(read as u64);
    }
    if copied != expected {
        return Err(StoreError::Corrupt(
            "source file length changed during closed Store backup".into(),
        ));
    }
    dst.sync_all().map_err(io_error)?;
    Ok(copied)
}
