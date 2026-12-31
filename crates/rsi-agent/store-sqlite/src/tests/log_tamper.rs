//! White-box `SessionIndex` and `.log.zst` tampering helpers for unit tests.

use super::*;
use crate::session_log::{
    ControlEntryMeta, FactEntryMeta, LogSegmentMeta, SessionIndex, TailMeta, append_log_index,
    compress_frame, decode_session_index, decompress_frame, load_any_session_log_state,
    read_header_frame, session_log_path, session_shard_dir,
};
use std::io::{Seek as _, SeekFrom};

#[path = "../../tests/common/compact_record.rs"]
mod compact_record;
pub(super) use compact_record::{RawControlRow, RawFactRow};
use compact_record::{raw_line, read_rows};

pub(super) fn catalog_blob(tail: &[u8], index: &SessionIndex) -> Vec<u8> {
    if tail.is_empty() && *index == SessionIndex::default() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if !tail.is_empty() {
        out.extend_from_slice(&u32::try_from(tail.len()).unwrap().to_le_bytes());
        out.extend_from_slice(tail);
    }
    append_log_index(&mut out, &serde_json::to_vec(index).unwrap()).unwrap();
    out
}

/// Page a single-Session fixture at an explicit boundary without changing writer settings.
pub(super) async fn spill_history_page(store: &SqliteStore, id: &SessionId) {
    let root = Arc::clone(&store.inner.root);
    let id = id.clone();
    store
        .with_writer(move |db| {
            session_log::seal_all_open_tails(db, &root)?;
            let tx = db.transaction().unwrap();
            mutate_index(&tx, &id, |index| {
                assert!(!index.segments.is_empty());
                crate::session_index_pages::spill_one_page(&tx, &id, index).unwrap();
            });
            tx.commit().unwrap();
            Ok(())
        })
        .await
        .unwrap();
}

pub(super) fn mutate_index(
    connection: &Connection,
    session_id: &SessionId,
    f: impl FnOnce(&mut SessionIndex),
) {
    mutate_index_blob(connection, session_id, |tail, mut index| {
        f(&mut index);
        catalog_blob(tail, &index)
    });
}

pub(super) fn mutate_index_blob(
    connection: &Connection,
    session_id: &SessionId,
    edit: impl FnOnce(&[u8], SessionIndex) -> Vec<u8>,
) {
    let blob: Vec<u8> = connection
        .query_row(
            "SELECT log_blob FROM sessions WHERE session_id = ?1",
            [session_id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    let (tail, index_bytes) = crate::catalog_records::decode_log_blob(&blob).unwrap();
    let index = Arc::unwrap_or_clone(decode_session_index(index_bytes).unwrap());
    let new_blob = edit(tail.unwrap_or_default(), index);
    connection
        .execute(
            "UPDATE sessions SET log_blob = ?1 WHERE session_id = ?2",
            params![new_blob, session_id.as_str()],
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
    let log_data = if state.meta.lb > 0 {
        std::fs::read(&log_path).unwrap()
    } else {
        Vec::new()
    };
    for seg in &state.index.segments {
        let start = usize::try_from(seg.byte_offset).unwrap();
        let end = start + seg.byte_len as usize;
        let raw = decompress_frame(&log_data[start..end], seg.raw_len as usize).unwrap();
        read_rows(
            &raw,
            seg.facts.iter().map(|f| (f.0.get(), f.1, f.2)),
            &mut facts,
            &mut controls,
        );
    }
    if let Some(session_log::TailFrame::Stored(tail)) = &state.tail_frame {
        let raw = decompress_frame(tail, state.index.tail.raw_len as usize).unwrap();
        read_rows(
            &raw,
            state.index.tail.facts.iter().map(|f| (f.0.get(), f.1, f.2)),
            &mut facts,
            &mut controls,
        );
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
    let mut out_bytes =
        compress_frame(&read_header_frame(connection, session_id).unwrap()).unwrap();

    let first_ctrl_seq = controls.first().map_or(1, |c| c.seq);
    let after_last_fact_seq = facts.last().map_or(1, |f| f.seq.saturating_add(1));
    let mut segments = Vec::with_capacity(facts.len() + controls.len());
    for fact in facts {
        let meta = FactEntryMeta(
            fact.logical_bytes.try_into().unwrap(),
            fact.turn_ord,
            fact.acceptance,
        );
        let raw = raw_line(fact.seq, None, &fact.json);
        let compressed = compress_frame(&raw).unwrap();
        let byte_offset = out_bytes.len() as u64;
        let byte_len = u32::try_from(compressed.len()).unwrap();
        out_bytes.extend_from_slice(&compressed);
        segments.push(LogSegmentMeta {
            byte_offset,
            byte_len,
            raw_len: u32::try_from(raw.len()).unwrap(),
            first_fact_seq: fact.seq,
            facts: vec![meta],
            first_control_seq: first_ctrl_seq,
            controls: Vec::new(),
        });
    }
    for ctrl in controls {
        let meta = ControlEntryMeta(ctrl.fact_seq, ctrl.encoded_bytes);
        let raw = raw_line(ctrl.seq, Some(ctrl.fact_seq), &ctrl.json);
        let compressed = compress_frame(&raw).unwrap();
        let byte_offset = out_bytes.len() as u64;
        let byte_len = u32::try_from(compressed.len()).unwrap();
        out_bytes.extend_from_slice(&compressed);
        segments.push(LogSegmentMeta {
            byte_offset,
            byte_len,
            raw_len: u32::try_from(raw.len()).unwrap(),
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

    let mut index = Arc::unwrap_or_clone(state.index);
    index.tail = TailMeta::default();
    if sync_index {
        index.segments = segments;
    }
    let log_blob = catalog_blob(&[], &index);
    let mut meta = state.meta;
    meta.lb = log_bytes;
    let encoded_meta = meta.encode().unwrap();
    connection
        .execute(
            "UPDATE sessions SET meta_json = ?1, log_blob = ?2 WHERE session_id = ?3",
            params![encoded_meta, log_blob, session_id.as_str()],
        )
        .unwrap();
}

#[cfg(unix)]
pub(super) fn append_raw_control(
    root: &Path,
    connection: &Connection,
    session_id: &SessionId,
    seq: u64,
    fact_seq: u64,
    json: &str,
) {
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut state = load_any_session_log_state(connection, session_id).unwrap();
    let sessions_root = root.join("sessions");
    crate::filesystem::prepare_owned_directory(&sessions_root, "Sessions directory").unwrap();
    let (shard_dir, digest) = session_shard_dir(root, session_id);
    crate::filesystem::prepare_owned_directory(&shard_dir, "Session shard directory").unwrap();
    let log_path = shard_dir.join(format!("{digest}.log.zst"));
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .mode(0o600)
        .read(true)
        .write(true)
        .open(&log_path)
        .unwrap();
    if state.meta.lb == 0 {
        let frame0 = compress_frame(&read_header_frame(connection, session_id).unwrap()).unwrap();
        file.set_len(0).unwrap();
        file.seek(SeekFrom::Start(0)).unwrap();
        file.write_all(&frame0).unwrap();
        state.meta.lb = frame0.len() as u64;
    }
    let index = Arc::make_mut(&mut state.index);
    if let Some(session_log::TailFrame::Stored(tail)) = state.tail_frame.take() {
        file.seek(SeekFrom::Start(state.meta.lb)).unwrap();
        file.write_all(&tail).unwrap();
        let byte_len = u32::try_from(tail.len()).unwrap();
        let tail_meta = std::mem::take(&mut index.tail);
        index.segments.push(LogSegmentMeta {
            byte_offset: state.meta.lb,
            byte_len,
            raw_len: tail_meta.raw_len,
            first_fact_seq: tail_meta.first_fact_seq,
            facts: tail_meta.facts,
            first_control_seq: tail_meta.first_control_seq,
            controls: tail_meta.controls,
        });
        state.meta.lb += u64::from(byte_len);
    }
    let meta = ControlEntryMeta(fact_seq, u32::try_from(json.len()).unwrap());
    let raw = raw_line(seq, Some(fact_seq), json);
    let compressed = compress_frame(&raw).unwrap();
    file.seek(SeekFrom::Start(state.meta.lb)).unwrap();
    file.write_all(&compressed).unwrap();
    file.sync_data().unwrap();
    let byte_offset = state.meta.lb;
    let byte_len = u32::try_from(compressed.len()).unwrap();
    state.meta.lb += u64::from(byte_len);
    let next_fact_seq = index
        .segments
        .last()
        .map_or(index.base_fact_seq + 1, |seg| {
            seg.first_fact_seq.saturating_add(seg.facts.len() as u64)
        });
    index.segments.push(LogSegmentMeta {
        byte_offset,
        byte_len,
        raw_len: u32::try_from(raw.len()).unwrap(),
        first_fact_seq: next_fact_seq,
        facts: Vec::new(),
        first_control_seq: seq,
        controls: vec![meta],
    });
    let log_blob = catalog_blob(&[], index);
    let mut meta = state.meta;
    meta.cs = seq;
    let encoded_meta = meta.encode().unwrap();
    connection
        .execute(
            "UPDATE sessions SET meta_json = ?1, log_blob = ?2 WHERE session_id = ?3",
            params![encoded_meta, log_blob, session_id.as_str()],
        )
        .unwrap();
}
