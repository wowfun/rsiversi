//! Shared `SessionIndex` and `.log.zst` tampering helpers for integration tests.

#![allow(dead_code)]

use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[path = "compact_record.rs"]
mod compact_record;
pub use compact_record::{RawControlRow, RawFactRow};
use compact_record::{raw_line, read_rows};

pub fn session_shard_dir(root: &Path, session_id: &str) -> (PathBuf, String) {
    let digest = hex::encode(Sha256::digest(session_id.as_bytes()));
    let shard = &digest[..2];
    (root.join("sessions").join(shard), digest)
}

pub fn session_log_path(root: &Path, session_id: &str) -> PathBuf {
    let (dir, digest) = session_shard_dir(root, session_id);
    dir.join(format!("{digest}.log.zst"))
}

const SESSION_LOG_ZSTD_DICT: &[u8] = include_bytes!("../../src/session_log_dict.txt");
const SESSION_LOG_DICT_MIN_RAW_BYTES: usize = 4 * 1024;

pub fn compress_frame(raw: &[u8]) -> Vec<u8> {
    let mut enc = if raw.len() < SESSION_LOG_DICT_MIN_RAW_BYTES {
        zstd::bulk::Compressor::new(1).unwrap()
    } else {
        zstd::bulk::Compressor::with_dictionary(3, SESSION_LOG_ZSTD_DICT).unwrap()
    };
    enc.include_checksum(true).unwrap();
    enc.compress(raw).unwrap()
}

pub fn decompress_frame(frame: &[u8], expected_len: usize) -> Vec<u8> {
    let mut dec = if expected_len < SESSION_LOG_DICT_MIN_RAW_BYTES {
        zstd::bulk::Decompressor::new().unwrap()
    } else {
        zstd::bulk::Decompressor::with_dictionary(SESSION_LOG_ZSTD_DICT).unwrap()
    };
    let out = dec.decompress(frame, expected_len).unwrap();
    assert_eq!(out.len(), expected_len);
    out
}

pub fn decode_index_json(blob: &[u8]) -> serde_json::Value {
    if blob.is_empty() {
        return serde_json::json!({});
    }
    let raw_len = u32::from_le_bytes([blob[0], blob[1], blob[2], blob[3]]) as usize;
    let raw = decompress_frame(&blob[4..], raw_len);
    serde_json::from_slice(&raw).unwrap()
}

pub fn encode_index_json(val: &serde_json::Value) -> Vec<u8> {
    if val.as_object().is_some_and(serde_json::Map::is_empty) {
        return Vec::new();
    }
    let raw = serde_json::to_vec(val).unwrap();
    let raw_len = u32::try_from(raw.len()).unwrap();
    let compressed = compress_frame(&raw);
    let mut blob = Vec::with_capacity(4 + compressed.len());
    blob.extend_from_slice(&raw_len.to_le_bytes());
    blob.extend_from_slice(&compressed);
    blob
}

fn split_log_blob(blob: &[u8]) -> (Option<&[u8]>, &[u8]) {
    if blob.is_empty() {
        return (None, &[]);
    }
    let tail_len = u32::from_le_bytes([blob[0], blob[1], blob[2], blob[3]]) as usize;
    let tail = (tail_len > 0).then(|| &blob[4..4 + tail_len]);
    (tail, &blob[4 + tail_len..])
}

fn pack_log_blob(tail: Option<&[u8]>, index_blob: &[u8]) -> Vec<u8> {
    let tail = tail.unwrap_or(&[]);
    if tail.is_empty() && index_blob.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(4 + tail.len() + index_blob.len());
    out.extend_from_slice(&u32::try_from(tail.len()).unwrap().to_le_bytes());
    out.extend_from_slice(tail);
    out.extend_from_slice(index_blob);
    out
}

pub fn read_index_json(db: &Connection, session_id: &str) -> serde_json::Value {
    let blob: Vec<u8> = db
        .query_row(
            "SELECT log_blob FROM sessions WHERE session_id = ?1",
            [session_id],
            |row| row.get(0),
        )
        .unwrap();
    let (_, index_blob) = split_log_blob(&blob);
    decode_index_json(index_blob)
}

pub fn mutate_index_json(
    db: &Connection,
    session_id: &str,
    f: impl FnOnce(&mut serde_json::Value),
) {
    let blob: Vec<u8> = db
        .query_row(
            "SELECT log_blob FROM sessions WHERE session_id = ?1",
            [session_id],
            |row| row.get(0),
        )
        .unwrap();
    let (tail, index_blob) = split_log_blob(&blob);
    let tail_owned = tail.map(<[u8]>::to_vec);
    let mut val = decode_index_json(index_blob);
    f(&mut val);
    let new_index = encode_index_json(&val);
    let packed = pack_log_blob(tail_owned.as_deref(), &new_index);
    db.execute(
        "UPDATE sessions SET log_blob = ?1 WHERE session_id = ?2",
        params![packed, session_id],
    )
    .unwrap();
    if db.is_autocommit() {
        let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
    }
}

fn parse_raw_chunk(
    raw: &[u8],
    index: &serde_json::Value,
    facts: &mut Vec<RawFactRow>,
    controls: &mut Vec<RawControlRow>,
) {
    let metadata = index
        .get("facts")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .map(|meta| {
            (
                u32::try_from(meta[0].as_u64().unwrap()).unwrap(),
                u32::try_from(meta[1].as_u64().unwrap()).unwrap(),
                meta[2].as_u64().unwrap(),
            )
        });
    read_rows(raw, metadata, facts, controls);
}

pub fn load_raw_records(
    root: &Path,
    db: &Connection,
    session_id: &str,
) -> (Vec<RawFactRow>, Vec<RawControlRow>) {
    let (log_bytes, log_blob): (i64, Vec<u8>) = db
        .query_row(
            "SELECT COALESCE(json_extract(meta_json, '$.lb'), 0), log_blob FROM sessions WHERE session_id = ?1",
            [session_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let (tail_frame, index_blob) = split_log_blob(&log_blob);
    let idx = decode_index_json(index_blob);
    let log_data = if log_bytes > 0 {
        std::fs::read(session_log_path(root, session_id)).unwrap()
    } else {
        Vec::new()
    };
    let mut facts = Vec::new();
    let mut controls = Vec::new();
    if let Some(segs) = idx.get("segments").and_then(serde_json::Value::as_array) {
        for seg in segs {
            let offset = usize::try_from(seg["byte_offset"].as_u64().unwrap()).unwrap();
            let len = usize::try_from(seg["byte_len"].as_u64().unwrap()).unwrap();
            let raw_len = usize::try_from(seg["raw_len"].as_u64().unwrap()).unwrap();
            let raw = decompress_frame(&log_data[offset..offset + len], raw_len);
            parse_raw_chunk(&raw, seg, &mut facts, &mut controls);
        }
    }
    if let Some(tail_bytes) = tail_frame {
        let tail = &idx["tail"];
        let raw_len = usize::try_from(tail["raw_len"].as_u64().unwrap()).unwrap();
        let raw = decompress_frame(tail_bytes, raw_len);
        parse_raw_chunk(&raw, tail, &mut facts, &mut controls);
    }
    (facts, controls)
}

fn write_log(root: &Path, session_id: &str, empty: bool, out_bytes: &[u8]) -> i64 {
    let (shard_dir, digest) = session_shard_dir(root, session_id);
    if !shard_dir.exists() {
        #[cfg(windows)]
        {
            let sessions_dir = root.join("sessions");
            if !sessions_dir.exists() {
                rsi_files_native_fs::create_absolute_directory_no_follow(&sessions_dir).unwrap();
            }
            rsi_files_native_fs::create_absolute_directory_no_follow(&shard_dir).unwrap();
        }
        #[cfg(not(windows))]
        {
            std::fs::create_dir_all(&shard_dir).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(
                    root.join("sessions"),
                    std::fs::Permissions::from_mode(0o700),
                );
                let _ =
                    std::fs::set_permissions(&shard_dir, std::fs::Permissions::from_mode(0o700));
            }
        }
    }
    let log_path = shard_dir.join(format!("{digest}.log.zst"));
    if empty {
        let _ = std::fs::remove_file(&log_path);
        0
    } else {
        #[cfg(windows)]
        {
            use std::io::Write as _;
            let dir = rsi_files_native_fs::open_absolute_directory_no_follow(&shard_dir).unwrap();
            let rel = Path::new(log_path.file_name().unwrap());
            let _ = dir.remove_child(rel);
            let mut file =
                rsi_files_native_fs::create_relative_private_file_no_follow(&dir, rel).unwrap();
            file.write_all(out_bytes).unwrap();
            file.sync_data().unwrap();
        }
        #[cfg(not(windows))]
        {
            std::fs::write(&log_path, out_bytes).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(&log_path, std::fs::Permissions::from_mode(0o600));
            }
        }
        i64::try_from(out_bytes.len()).unwrap()
    }
}

pub fn rewrite_raw_records(
    root: &Path,
    db: &Connection,
    session_id: &str,
    sync_index: bool,
    facts: Vec<RawFactRow>,
    controls: Vec<RawControlRow>,
) {
    let header_json: String = db
        .query_row(
            "SELECT header_json FROM sessions WHERE session_id = ?1",
            [session_id],
            |row| row.get(0),
        )
        .unwrap();
    let mut header_raw = Vec::with_capacity(1 + header_json.len());
    header_raw.extend_from_slice(header_json.as_bytes());
    header_raw.push(b'\n');
    let mut out_bytes = compress_frame(&header_raw);

    let first_ctrl_seq = controls.first().map_or(1, |c| c.seq);
    let after_last_fact_seq = facts.last().map_or(1, |f| f.seq.saturating_add(1));
    let mut segments = Vec::with_capacity(facts.len() + controls.len());
    for fact in facts {
        let raw = raw_line(fact.seq, None, &fact.json);
        let compressed = compress_frame(&raw);
        let byte_offset = out_bytes.len() as u64;
        out_bytes.extend_from_slice(&compressed);
        segments.push(serde_json::json!({
            "byte_offset": byte_offset,
            "byte_len": compressed.len(),
            "raw_len": raw.len(),
            "first_fact_seq": fact.seq,
            "facts": [[fact.logical_bytes, fact.turn_ord, fact.acceptance]],
            "first_control_seq": first_ctrl_seq,
        }));
    }
    for ctrl in controls {
        let raw = raw_line(ctrl.seq, Some(ctrl.fact_seq), &ctrl.json);
        let compressed = compress_frame(&raw);
        let byte_offset = out_bytes.len() as u64;
        out_bytes.extend_from_slice(&compressed);
        segments.push(serde_json::json!({
            "byte_offset": byte_offset,
            "byte_len": compressed.len(),
            "raw_len": raw.len(),
            "first_fact_seq": after_last_fact_seq,
            "first_control_seq": ctrl.seq,
            "controls": [[ctrl.fact_seq, ctrl.encoded_bytes]],
        }));
    }

    let log_bytes = write_log(root, session_id, segments.is_empty(), &out_bytes);
    let mut idx = read_index_json(db, session_id);
    let obj = idx.as_object_mut().unwrap();
    obj.remove("tail");
    if sync_index {
        if segments.is_empty() {
            obj.remove("segments");
        } else {
            obj.insert("segments".into(), serde_json::Value::Array(segments));
        }
    }
    let blob = pack_log_blob(None, &encode_index_json(&idx));
    db.execute(
        "UPDATE sessions SET meta_json = CASE WHEN ?1 = 0 THEN json_remove(meta_json, '$.lb') ELSE json_set(meta_json, '$.lb', ?1) END, log_blob = ?2 WHERE session_id = ?3",
        params![log_bytes, blob, session_id],
    )
    .unwrap();
    if db.is_autocommit() {
        let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
    }
}

pub fn copy_dir_recursive(src: &Path, dst: &Path) {
    if !src.exists() {
        return;
    }
    std::fs::create_dir_all(dst).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(dst, std::fs::Permissions::from_mode(0o700));
    }
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let ty = entry.file_type().unwrap();
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600));
            }
        }
    }
}
