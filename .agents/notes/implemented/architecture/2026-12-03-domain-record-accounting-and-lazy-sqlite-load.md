---
name: Domain record accounting and lazy SQLite domain load
comment: Replaces JSON brace-geometry storage accounting with zero-empty DomainRecordAccounting while retaining RecordObjectSize for Navigation and deferring SQLite row verification to first domain open
---

## Problem

1. [`rsi-storage`](../../../../crates/rsi-storage/core/README.md),
   [`rsi-storage-domain`](../../../../crates/rsi-storage/domain/README.md),
   [`rsi-storage-sqlite`](../../../../crates/rsi-storage/sqlite/README.md), and
   [`rsi-storage-json`](../../../../crates/rsi-storage/json/README.md) previously
   used `RecordObjectSize` (`empty == 2` JSON braces) and `encoded_entry_bytes`
   (`format!("{table}/{key}")` + `serde_json::to_writer` escaping) on every row
   read and mutation, even though neither SQLite nor per-record JSON stores a flat
   `{ "table/key": value }` JSON object.
2. `SqliteBackend::open` previously scanned every `rsi_storage_records` row across
   all domains during cold database activation, coupling Host startup latency to
   total row volume in unopened domains and allowing row corruption in one unused
   domain to prevent opening healthy sibling domains.

## Decision

- **Zero-empty `DomainRecordAccounting` across storage, `RecordObjectSize` retained for Navigation**:
  Introduce `DomainRecordAccounting` (`empty == 0`, charging `table.len() + key.len() + value.encoded_len()`
  via `Address::raw_entry_bytes`) across `rsi-storage`, `rsi-storage-domain`,
  `rsi-storage-sqlite`, and `rsi-storage-json`, while retaining `RecordObjectSize`
  and `encoded_entry_bytes` for [`rsi-navigation`](../../../../crates/rsi/navigation/README.md)'s
  `8 MiB` logical JSON document budget.
- **`SQLITE_STORAGE_FORMAT` `2 -> 3` with explicit old-format refusal**:
  Update `rsi_storage_domains` to `record_bytes INTEGER NOT NULL DEFAULT 0 CHECK(record_bytes >= 0 AND record_bytes <= 268435456)`,
  retaining the format-`2` corpus untouched as a schema-refusal fixture and capturing
  the format-`3` corpus. Keep `JSON_STORAGE_FORMAT` at `2` because JSON units
  recompute `DomainRecordAccounting` on open without persisting a byte header.
- **Exact `EncodedValue` byte preservation**:
  Refuse leading and trailing ASCII whitespace upfront while allowing unquoted
  interior ASCII whitespace verbatim within the 64-level depth limit, never
  rewriting or trimming stored bytes.
- **Bounded header activation and lazy per-domain row verification**:
  Keep `SqliteBackend::open` bounded to schema/PRAGMA checks, the `1,024`-domain
  ceiling (`LIMIT 1025`), the indexed child-domain orphan walk, and `rsi_storage_domains`
  header validation; verify per-domain `rsi_storage_records` row accounting and
  JSON framing transactionally inside `unit::load` on first `KvBackend::open`.

## Alternatives considered

Deleting `RecordObjectSize` outright was rejected because `rsi-navigation` genuinely
bounds a logical JSON document whose quotes, colons, commas, and braces are part of
its `8 MiB` contract. Migrating format-`2` SQLite tables in place (`DEFAULT 2` ->
`DEFAULT 0`) was rejected under pre-release persistence governance in favor of clean
schema-admission refusal without mutating historical files.

## Consequences

Storage mutations and domain loads compute exact raw byte accounting with zero
per-entry string allocation or JSON key escaping. Cold `SqliteBackend::open` scales
independently of row volume inside unopened domains while still refusing corrupt
domains before any `KvBackend::open` handle is returned to callers.
