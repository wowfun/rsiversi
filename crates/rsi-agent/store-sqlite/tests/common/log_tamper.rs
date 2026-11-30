//! Shared Schema 63 `SessionIndex` and `.log.zst` tampering helpers for integration tests.

#![allow(dead_code)]

use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct RawFactRow {
    pub seq: u64,
    pub turn_ord: u32,
    pub acceptance: u64,
    pub logical_bytes: u32,
    pub json: String,
}

#[derive(Clone, Debug)]
pub struct RawControlRow {
    pub seq: u64,
    pub fact_seq: u64,
    pub encoded_bytes: u32,
    pub json: String,
}

pub fn session_shard_dir(root: &Path, session_id: &str) -> (PathBuf, String) {
    let digest = hex::encode(Sha256::digest(session_id.as_bytes()));
    let shard = &digest[..2];
    (root.join("sessions").join(shard), digest)
}

pub fn session_log_path(root: &Path, session_id: &str) -> PathBuf {
    let (dir, digest) = session_shard_dir(root, session_id);
    dir.join(format!("{digest}.log.zst"))
}

pub fn compress_frame(raw: &[u8]) -> Vec<u8> {
    let mut enc = zstd::bulk::Compressor::new(3).unwrap();
    enc.include_checksum(true).unwrap();
    enc.compress(raw).unwrap()
}

pub fn decompress_frame(frame: &[u8], expected_len: usize) -> Vec<u8> {
    let out = zstd::bulk::decompress(frame, expected_len).unwrap();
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
    let raw_len = raw.len() as u32;
    let compressed = compress_frame(&raw);
    let mut blob = Vec::with_capacity(4 + compressed.len());
    blob.extend_from_slice(&raw_len.to_le_bytes());
    blob.extend_from_slice(&compressed);
    blob
}

pub fn read_index_json(db: &Connection, session_id: &str) -> serde_json::Value {
    let blob: Vec<u8> = db
        .query_row(
            "SELECT session_index FROM sessions WHERE session_id = ?1",
            [session_id],
            |row| row.get(0),
        )
        .unwrap();
    decode_index_json(&blob)
}

pub fn mutate_index_json(
    db: &Connection,
    session_id: &str,
    f: impl FnOnce(&mut serde_json::Value),
) {
    let mut val = read_index_json(db, session_id);
    f(&mut val);
    let blob = encode_index_json(&val);
    db.execute(
        "UPDATE sessions SET session_index = ?1 WHERE session_id = ?2",
        params![blob, session_id],
    )
    .unwrap();
    if db.is_autocommit() {
        let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
    }
}

fn parse_raw_chunk(
    raw: &[u8],
    fact_turn_ords: &[u32],
    facts: &mut Vec<RawFactRow>,
    controls: &mut Vec<RawControlRow>,
) {
    let mut pos = 0_usize;
    let mut f_idx = 0_usize;
    while pos < raw.len() {
        let tag = raw[pos];
        pos += 1;
        match tag {
            b'F' => {
                let seq = u64::from_le_bytes(raw[pos..pos + 8].try_into().unwrap());
                let acceptance = u64::from_le_bytes(raw[pos + 8..pos + 16].try_into().unwrap());
                let logical_bytes =
                    u32::from_le_bytes(raw[pos + 16..pos + 20].try_into().unwrap());
                let body_len =
                    u32::from_le_bytes(raw[pos + 20..pos + 24].try_into().unwrap()) as usize;
                pos += 24;
                let json = String::from_utf8(raw[pos..pos + body_len].to_vec()).unwrap();
                pos += body_len;
                let turn_ord = fact_turn_ords.get(f_idx).copied().unwrap_or(u32::MAX);
                f_idx += 1;
                facts.push(RawFactRow {
                    seq,
                    turn_ord,
                    acceptance,
                    logical_bytes,
                    json,
                });
            }
            b'C' => {
                let seq = u64::from_le_bytes(raw[pos..pos + 8].try_into().unwrap());
                let fact_seq = u64::from_le_bytes(raw[pos + 8..pos + 16].try_into().unwrap());
                let encoded_bytes =
                    u32::from_le_bytes(raw[pos + 16..pos + 20].try_into().unwrap());
                pos += 20;
                let len = encoded_bytes as usize;
                let json = String::from_utf8(raw[pos..pos + len].to_vec()).unwrap();
                pos += len;
                controls.push(RawControlRow {
                    seq,
                    fact_seq,
                    encoded_bytes,
                    json,
                });
            }
            other => panic!("unexpected frame record tag: {other}"),
        }
    }
}

pub fn load_raw_records(
    root: &Path,
    db: &Connection,
    session_id: &str,
) -> (Vec<RawFactRow>, Vec<RawControlRow>) {
    let (log_bytes, index_blob, tail_frame): (i64, Vec<u8>, Option<Vec<u8>>) = db
        .query_row(
            "SELECT log_bytes, session_index, tail_frame FROM sessions WHERE session_id = ?1",
            [session_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    let idx = decode_index_json(&index_blob);
    let log_data = if log_bytes > 0 {
        std::fs::read(session_log_path(root, session_id)).unwrap()
    } else {
        Vec::new()
    };
    let mut facts = Vec::new();
    let mut controls = Vec::new();
    if let Some(segs) = idx.get("segments").and_then(serde_json::Value::as_array) {
        for seg in segs {
            let offset = seg["byte_offset"].as_u64().unwrap() as usize;
            let len = seg["byte_len"].as_u64().unwrap() as usize;
            let raw_len = seg["raw_len"].as_u64().unwrap() as usize;
            let raw = decompress_frame(&log_data[offset..offset + len], raw_len);
            let turn_ords: Vec<u32> = seg
                .get("facts")
                .and_then(serde_json::Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|f| f[1].as_u64().unwrap() as u32)
                        .collect()
                })
                .unwrap_or_default();
            parse_raw_chunk(&raw, &turn_ords, &mut facts, &mut controls);
        }
    }
    if let Some(tail_bytes) = tail_frame {
        let tail = &idx["tail"];
        let raw_len = tail["raw_len"].as_u64().unwrap() as usize;
        let raw = decompress_frame(&tail_bytes, raw_len);
        let turn_ords: Vec<u32> = tail
            .get("facts")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|f| f[1].as_u64().unwrap() as u32)
                    .collect()
            })
            .unwrap_or_default();
        parse_raw_chunk(&raw, &turn_ords, &mut facts, &mut controls);
    }
    (facts, controls)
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
                let _ = std::fs::set_permissions(&shard_dir, std::fs::Permissions::from_mode(0o700));
            }
        }
    }
    let log_path = shard_dir.join(format!("{digest}.log.zst"));
    let mut header_raw = Vec::with_capacity(3 + header_json.len());
    header_raw.extend_from_slice(b"H\t");
    header_raw.extend_from_slice(header_json.as_bytes());
    header_raw.push(b'\n');
    let mut out_bytes = compress_frame(&header_raw);

    let first_ctrl_seq = controls.first().map_or(1, |c| c.seq);
    let after_last_fact_seq = facts.last().map_or(1, |f| f.seq.saturating_add(1));
    let mut segments = Vec::new();
    for fact in &facts {
        let mut raw = Vec::new();
        let body_len = fact.json.len() as u32;
        raw.push(b'F');
        raw.extend_from_slice(&fact.seq.to_le_bytes());
        raw.extend_from_slice(&fact.acceptance.to_le_bytes());
        raw.extend_from_slice(&fact.logical_bytes.to_le_bytes());
        raw.extend_from_slice(&body_len.to_le_bytes());
        raw.extend_from_slice(fact.json.as_bytes());
        let compressed = compress_frame(&raw);
        let byte_offset = out_bytes.len() as u64;
        let byte_len = compressed.len() as u32;
        out_bytes.extend_from_slice(&compressed);
        segments.push(serde_json::json!({
            "byte_offset": byte_offset,
            "byte_len": byte_len,
            "raw_len": raw.len() as u32,
            "first_fact_seq": fact.seq,
            "facts": [[fact.logical_bytes, fact.turn_ord, fact.acceptance]],
            "first_control_seq": first_ctrl_seq,
        }));
    }
    for ctrl in &controls {
        let mut raw = Vec::new();
        raw.push(b'C');
        raw.extend_from_slice(&ctrl.seq.to_le_bytes());
        raw.extend_from_slice(&ctrl.fact_seq.to_le_bytes());
        raw.extend_from_slice(&ctrl.encoded_bytes.to_le_bytes());
        raw.extend_from_slice(ctrl.json.as_bytes());
        let compressed = compress_frame(&raw);
        let byte_offset = out_bytes.len() as u64;
        let byte_len = compressed.len() as u32;
        out_bytes.extend_from_slice(&compressed);
        segments.push(serde_json::json!({
            "byte_offset": byte_offset,
            "byte_len": byte_len,
            "raw_len": raw.len() as u32,
            "first_fact_seq": after_last_fact_seq,
            "first_control_seq": ctrl.seq,
            "controls": [[ctrl.fact_seq, ctrl.encoded_bytes]],
        }));
    }

    let log_bytes = if segments.is_empty() {
        let _ = std::fs::remove_file(&log_path);
        0_u64
    } else {
        #[cfg(windows)]
        {
            use std::io::Write as _;
            let dir = rsi_files_native_fs::open_absolute_directory_no_follow(&shard_dir).unwrap();
            let rel = Path::new(log_path.file_name().unwrap());
            let _ = dir.remove_child(rel);
            let mut file =
                rsi_files_native_fs::create_relative_private_file_no_follow(&dir, rel).unwrap();
            file.write_all(&out_bytes).unwrap();
            file.sync_data().unwrap();
        }
        #[cfg(not(windows))]
        {
            std::fs::write(&log_path, &out_bytes).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ =
                    std::fs::set_permissions(&log_path, std::fs::Permissions::from_mode(0o600));
            }
        }
        out_bytes.len() as u64
    };

    let mut idx = read_index_json(db, session_id);
    if sync_index {
        let obj = idx.as_object_mut().unwrap();
        if segments.is_empty() {
            obj.remove("segments");
        } else {
            obj.insert("segments".into(), serde_json::Value::Array(segments));
        }
        obj.remove("tail");
    }
    let blob = encode_index_json(&idx);
    db.execute(
        "UPDATE sessions SET log_bytes = ?1, session_index = ?2, tail_frame = NULL WHERE session_id = ?3",
        params![log_bytes as i64, blob, session_id],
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
