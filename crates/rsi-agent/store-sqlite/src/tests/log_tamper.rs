//! White-box Schema 63 `SessionIndex` and `.log.zst` tampering helpers for unit tests.

use super::*;
use crate::session_log::{
    BorrowedFrameRecord, ControlEntryMeta, FactEntryMeta, LogSegmentMeta, RawLogRecord,
    SessionIndex, TailMeta, compress_frame, decode_session_index, decompress_frame,
    encode_session_index, header_frame_raw, iter_frame_records, load_any_session_log_state,
    session_log_path, session_shard_dir,
};
use std::io::{Seek as _, SeekFrom};

#[derive(Clone, Debug)]
pub(super) struct RawFactRow {
    pub seq: u64,
    pub turn_ord: u32,
    pub acceptance: u64,
    pub logical_bytes: u32,
    pub json: String,
}

#[derive(Clone, Debug)]
pub(super) struct RawControlRow {
    pub seq: u64,
    pub fact_seq: u64,
    pub encoded_bytes: u32,
    pub json: String,
}

pub(super) fn mutate_index(
    connection: &Connection,
    session_id: &SessionId,
    f: impl FnOnce(&mut SessionIndex),
) {
    let blob: Vec<u8> = connection
        .query_row(
            "SELECT session_index FROM sessions WHERE session_id = ?1",
            [session_id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    let mut index = decode_session_index(&blob).unwrap();
    f(&mut index);
    let encoded = encode_session_index(&index).unwrap();
    connection
        .execute(
            "UPDATE sessions SET session_index = ?1 WHERE session_id = ?2",
            params![encoded, session_id.as_str()],
        )
        .unwrap();
}

pub(super) fn load_raw_records(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
) -> (Vec<RawFactRow>, Vec<RawControlRow>) {
    let state = load_any_session_log_state(connection, session_id).unwrap();
    let mut facts = Vec::new();
    let mut controls = Vec::new();
    let log_path = session_log_path(root, session_id);
    let log_data = if state.log_bytes > 0 {
        std::fs::read(&log_path).unwrap()
    } else {
        Vec::new()
    };
    for seg in &state.index.segments {
        let start = seg.byte_offset as usize;
        let end = start + seg.byte_len as usize;
        let raw = decompress_frame(&log_data[start..end], seg.raw_len as usize).unwrap();
        let mut fact_idx = 0_usize;
        iter_frame_records(&raw, |_, _, rec| {
            match rec {
                BorrowedFrameRecord::Fact {
                    seq,
                    acceptance,
                    logical_bytes,
                    json,
                } => {
                    let turn_ord = seg.facts.get(fact_idx).map_or(u32::MAX, |m| m.1);
                    fact_idx += 1;
                    facts.push(RawFactRow {
                        seq,
                        turn_ord,
                        acceptance,
                        logical_bytes,
                        json: String::from_utf8(json.to_vec()).unwrap(),
                    });
                }
                BorrowedFrameRecord::Control {
                    seq,
                    fact_seq,
                    encoded_bytes,
                    json,
                } => {
                    controls.push(RawControlRow {
                        seq,
                        fact_seq,
                        encoded_bytes,
                        json: String::from_utf8(json.to_vec()).unwrap(),
                    });
                }
            }
            Ok(())
        })
        .unwrap();
    }
    if let Some(tail) = &state.tail_frame {
        let raw = decompress_frame(tail, state.index.tail.raw_len as usize).unwrap();
        let mut fact_idx = 0_usize;
        iter_frame_records(&raw, |_, _, rec| {
            match rec {
                BorrowedFrameRecord::Fact {
                    seq,
                    acceptance,
                    logical_bytes,
                    json,
                } => {
                    let turn_ord = state
                        .index
                        .tail
                        .facts
                        .get(fact_idx)
                        .map_or(u32::MAX, |m| m.1);
                    fact_idx += 1;
                    facts.push(RawFactRow {
                        seq,
                        turn_ord,
                        acceptance,
                        logical_bytes,
                        json: String::from_utf8(json.to_vec()).unwrap(),
                    });
                }
                BorrowedFrameRecord::Control {
                    seq,
                    fact_seq,
                    encoded_bytes,
                    json,
                } => {
                    controls.push(RawControlRow {
                        seq,
                        fact_seq,
                        encoded_bytes,
                        json: String::from_utf8(json.to_vec()).unwrap(),
                    });
                }
            }
            Ok(())
        })
        .unwrap();
    }
    (facts, controls)
}

/// Rewrites `<sha256>.log.zst` with one dedicated frame per fact/control record so individual
/// record mutations never cause cross-record frame interference during selective page reads.
/// When `sync_index` is true, `index.segments` and `index.tail` are rebuilt from `facts` and
/// `controls` (preserving noncontiguous sequence gaps by emitting empty/gapped `first_*_seq`).
pub(super) fn rewrite_raw_records(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    sync_index: bool,
    facts: Vec<RawFactRow>,
    controls: Vec<RawControlRow>,
) {
    let state = load_any_session_log_state(connection, session_id).unwrap();
    let sessions_root = root.join("sessions");
    crate::filesystem::prepare_owned_directory(&sessions_root, "Sessions directory").unwrap();
    let (shard_dir, digest) = session_shard_dir(root, session_id);
    crate::filesystem::prepare_owned_directory(&shard_dir, "Session shard directory").unwrap();
    let log_path = shard_dir.join(format!("{digest}.log.zst"));
    let mut out_bytes = Vec::new();
    let frame0 = compress_frame(&header_frame_raw(&state.header_json)).unwrap();
    out_bytes.extend_from_slice(&frame0);

    let first_ctrl_seq = controls.first().map_or(1, |c| c.seq);
    let after_last_fact_seq = facts.last().map_or(1, |f| f.seq.saturating_add(1));
    let mut segments = Vec::new();
    for fact in &facts {
        let meta = FactEntryMeta(fact.logical_bytes, fact.turn_ord, fact.acceptance);
        let mut raw = Vec::new();
        RawLogRecord::Fact {
            seq: fact.seq,
            meta,
            physical_json: fact.json.clone(),
        }
        .write_into(&mut raw)
        .unwrap();
        let compressed = compress_frame(&raw).unwrap();
        let byte_offset = out_bytes.len() as u64;
        let byte_len = compressed.len() as u32;
        out_bytes.extend_from_slice(&compressed);
        segments.push(LogSegmentMeta {
            byte_offset,
            byte_len,
            raw_len: raw.len() as u32,
            first_fact_seq: fact.seq,
            facts: vec![meta],
            first_control_seq: first_ctrl_seq,
            controls: Vec::new(),
        });
    }
    for ctrl in &controls {
        let meta = ControlEntryMeta(ctrl.fact_seq, ctrl.encoded_bytes);
        let mut raw = Vec::new();
        RawLogRecord::Control {
            seq: ctrl.seq,
            meta,
            json: ctrl.json.clone(),
        }
        .write_into(&mut raw)
        .unwrap();
        let compressed = compress_frame(&raw).unwrap();
        let byte_offset = out_bytes.len() as u64;
        let byte_len = compressed.len() as u32;
        out_bytes.extend_from_slice(&compressed);
        segments.push(LogSegmentMeta {
            byte_offset,
            byte_len,
            raw_len: raw.len() as u32,
            first_fact_seq: after_last_fact_seq,
            facts: Vec::new(),
            first_control_seq: ctrl.seq,
            controls: vec![meta],
        });
    }

    let log_bytes = if segments.is_empty() {
        let _ = std::fs::remove_file(&log_path);
        0_u64
    } else {
        #[cfg(windows)]
        {
            let mut f = crate::filesystem::private_file(&log_path, true).unwrap();
            f.set_len(0).unwrap();
            f.seek(SeekFrom::Start(0)).unwrap();
            f.write_all(&out_bytes).unwrap();
            f.sync_data().unwrap();
        }
        #[cfg(not(windows))]
        {
            std::fs::write(&log_path, &out_bytes).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(&log_path, std::fs::Permissions::from_mode(0o600));
            }
        }
        out_bytes.len() as u64
    };

    let mut index = state.index;
    if sync_index {
        index.segments = segments;
        index.tail = TailMeta::default();
    }
    let encoded_index = encode_session_index(&index).unwrap();
    connection
        .execute(
            "UPDATE sessions SET log_bytes = ?1, session_index = ?2, tail_frame = NULL WHERE session_id = ?3",
            params![log_bytes as i64, encoded_index, session_id.as_str()],
        )
        .unwrap();
}

pub(super) fn append_raw_control(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    seq: u64,
    fact_seq: u64,
    json: &str,
) {
    let mut state = load_any_session_log_state(connection, session_id).unwrap();
    let sessions_root = root.join("sessions");
    crate::filesystem::prepare_owned_directory(&sessions_root, "Sessions directory").unwrap();
    let (shard_dir, digest) = session_shard_dir(root, session_id);
    crate::filesystem::prepare_owned_directory(&shard_dir, "Session shard directory").unwrap();
    let log_path = shard_dir.join(format!("{digest}.log.zst"));
    #[cfg(windows)]
    let mut file = crate::filesystem::private_file(&log_path, true).unwrap();
    #[cfg(not(windows))]
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&log_path)
        .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    if state.log_bytes == 0 {
        let frame0 = compress_frame(&header_frame_raw(&state.header_json)).unwrap();
        file.set_len(0).unwrap();
        file.seek(SeekFrom::Start(0)).unwrap();
        file.write_all(&frame0).unwrap();
        state.log_bytes = frame0.len() as u64;
    }
    if let Some(tail) = state.tail_frame.take() {
        file.seek(SeekFrom::Start(state.log_bytes)).unwrap();
        file.write_all(&tail).unwrap();
        let byte_len = tail.len() as u32;
        let tail_meta = std::mem::take(&mut state.index.tail);
        state.index.segments.push(LogSegmentMeta {
            byte_offset: state.log_bytes,
            byte_len,
            raw_len: tail_meta.raw_len,
            first_fact_seq: tail_meta.first_fact_seq,
            facts: tail_meta.facts,
            first_control_seq: tail_meta.first_control_seq,
            controls: tail_meta.controls,
        });
        state.log_bytes += u64::from(byte_len);
    }
    let meta = ControlEntryMeta(fact_seq, json.len() as u32);
    let mut raw = Vec::new();
    RawLogRecord::Control {
        seq,
        meta,
        json: json.to_string(),
    }
    .write_into(&mut raw)
    .unwrap();
    let compressed = compress_frame(&raw).unwrap();
    file.seek(SeekFrom::Start(state.log_bytes)).unwrap();
    file.write_all(&compressed).unwrap();
    file.sync_data().unwrap();
    let byte_offset = state.log_bytes;
    let byte_len = compressed.len() as u32;
    state.log_bytes += u64::from(byte_len);
    let next_fact_seq = state
        .index
        .segments
        .last()
        .map_or(state.index.base_fact_seq + 1, |seg| {
            seg.first_fact_seq.saturating_add(seg.facts.len() as u64)
        });
    state.index.segments.push(LogSegmentMeta {
        byte_offset,
        byte_len,
        raw_len: raw.len() as u32,
        first_fact_seq: next_fact_seq,
        facts: Vec::new(),
        first_control_seq: seq,
        controls: vec![meta],
    });
    let encoded_index = encode_session_index(&state.index).unwrap();
    connection
        .execute(
            "UPDATE sessions SET control_seq = ?1, log_bytes = ?2, session_index = ?3, tail_frame = NULL WHERE session_id = ?4",
            params![seq as i64, state.log_bytes as i64, encoded_index, session_id.as_str()],
        )
        .unwrap();
}
