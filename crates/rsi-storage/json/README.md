# rsi-storage-json

This Unix and Windows backend owns an explicit directory of non-session domain units. It
never imports the former shared-file layout. An existing file at the configured
root is rejected without modification. Malformed configuration is InvalidInput;
valid configuration on an unsupported platform is Unsupported before filesystem
access. The factory checks the configuration during preparation and maps
these errors to Meta InvalidInput and Activation respectively. Opening a
prepared backend checks the live filesystem before registration.

Each unit selects single or per-record layout. Names and keys are hashed for
native filenames; every document carries and verifies its original identity.
On per-record reads the declared table is resolved from its directory once.
Each envelope must match that table and its key's filename, or the global slot.
Keys retain the Storage UTF-8 contract, including slashes, empty strings and NUL.
Opening a unit reserves its name until its last handle and admitted worker finish.
There is no cross-process merge or external-edit watcher; composition supplies
one writer for the root. Existing caller parent permissions are preserved; new
owned directories and files are private, and final symlinks are rejected.
Unix classifies a symlink in place of a document as corrupt data, even if
its target does not exist.
Document publication creates a private temporary file in the retained parent,
flushes its contents, replaces the named child and flushes that same directory.
Single documents share their backend's retained root directory for reads,
recovery, lock acquisition and publication. One no-follow open supplies each
document's bytes and metadata. Unix checks the live root against the retained
directory before reading or changing files in either layout, including
per-record quarantine. The first single-document publication synchronizes the directory chain, including existing
ancestors left by an interrupted creation. Later replacements through the same
directory still sync each file and the directory after rename. A changed root
identity requires reopening the backend. Parent directory aliases retain the
native path policy. Windows creates and replaces private children through the
pinned writable namespace. Withdrawal drains outstanding work before releasing
the retained directory. Bulk deletion stages and restores children through
their retained parents on both platforms.
On Windows the backend pins the configured directory before reading existing
units or publishing its first document. The native namespace lease uses an
empty private guard for the lifetime of the backend. Existing unit documents
must have the private current-user descriptor. A retained no-reparse handle
supplies both the size check and the bytes. An absent root stays absent on a
read or a deletion of a missing record.
Unix admits existing regular documents owned by the effective user and
rejects group- or world-writable documents. The same open-file metadata
supplies the identity, permissions and length checks.

Both single-document modes admit records and apply batches by the same rules.
The raw snapshot shares the unit's record map. A change copies that map only
if a caller still retains the raw snapshot. The encoded values stay shared.
When a batch only deletes absent keys or puts identical encoded bytes at the
current version, it leaves the document untouched. A put against an older
compatible version still stamps the current version. Deleting the last record
preserves the unit and its version. Values are compared by exact retained bytes,
including interior JSON whitespace.

A changed batch measures touched entries, uses those mutations as its undo log
and streams one compact document through a bounded temporary file. The physical
byte ceiling applies at the file boundary to each buffer or direct write,
including the last partial buffer. Finish writing before syncing the file
and publishing it. A rejected
publication restores the affected keys, version and size accounting. Dedicated
units release their cache with the handle. The consolidated document keeps the
opened unit state in the backend until withdrawal.

Per-record layout retains only address/size accounting;
record bodies are read at open and owned by Domain. Each replacement writes one
identity/version envelope. Only single layout supports arbitrary atomic batches.

Per-record delete-many stages the selected files out of the readable set, syncs
all affected directories, then removes the staged residue. Deletion retains
no-follow directory handles for every selected parent before
mutation; staging, rollback, synchronization and residue cleanup use only those
handles. Replacing a pathname cannot redirect deletion into another directory.
Any staging or sync
failure restores all moved files and syncs the restoration before returning a
known rejection. Failed restoration is OutcomeUnknown. This is rollback on a
reported failure, not a crash-atomic transaction across multiple files: an
interrupted, unacknowledged deletion may be partially visible after reopen.
Acknowledged deletion remains absent. Consumers requiring crash-atomic batches
must select single layout or SQLite. Hidden staging residue is never a record.

Each value is admitted as bounded raw JSON without leading or trailing ASCII
whitespace before copying (preserving unquoted interior whitespace verbatim);
business codecs run once in Domain. Both layouts enforce the family record and
[`DomainRecordAccounting`](../core/README.md) aggregate byte bounds
(`JSON_STORAGE_FORMAT = 2`, recomputing `DomainRecordAccounting` at open without
persisting a separate byte counter). Configuration `maximum_document_bytes` bounds each complete physical
document, including envelopes. The default is 64 MiB. A backend serving the
full 256 MiB logical-domain allowance can select a physical limit up to
384 MiB to accommodate escaped keys and record envelopes. Reads accept explicitly
compatible versions without rewriting; writes stamp only their publication unit.
Single layout stamps the document; per-record stamps each touched envelope.

Only per-record layout supports explicitly disposable table backup-and-skip.
Malformed syntax, invalid bounded values, or rejected business codecs preserve
the exact source in a unique quarantine file and sync both directories before
omission. Globals, identity mismatches, undeclared tables and unknown format or
business versions reject open. No corrupt file silently becomes absent. Reports
contain the table, optional key, backup path and cause, never private values.

A shared operation slot is acquired before spawning blocking I/O. Accepted work
retains the unit lease through publication despite caller cancellation. Failures
before replacement keep the generation usable; uncertain replacement, directory
sync or rollback fences every unit in that backend generation until reopen.
Directory creation syncs ancestor entries, including interrupted earlier creates.
Each atomic file writer owns parent creation and its ancestor sync; callers check
layout identities without repeating directory publication. Quarantine still syncs
both the source and destination directories after a move.
The first validated single-file document in a backend generation syncs the
shared root before recovery. That flush covers every existing entry in the
root. Per-record recovery syncs each affected directory.

When `JsonStorageConfig::consolidate_single_units` is `true` (default `false`),
all `Layout::Single` units under that backend share one `<root>/store.json`
document (`JSON_STORAGE_FORMAT = 2`, `{"format":2,"units":{"<unit>":{"version":u32,"records":[...]}}}`)
serialized under the backend's single `BackendOperations` slot and a lazy 0-byte
`<root>/.writer.lock` exclusive cross-process file lock (acquired when `<root>`
exists at open or when `<root>` is created on first write, leaving absent roots
untouched until publication). Both layouts use that same lease, including
a first publication of per-record data. A generation that already supplied
empty snapshots while the root was absent must reopen if another writer
published data before it acquired the lease. Backend withdrawal releases
the lease after
`BackendRegistration::close` drains in-flight I/O. Unopened units retain their raw JSON records until
`open()` validates that unit's version, schema addresses and bounds, preserving
per-unit open-time error attribution and untouched-unit bytes. `Layout::PerRecord`
directories and `backup_record` quarantine remain independent. Pre-replacement
write failures roll back the in-memory unit state without fencing the generation;
post-replacement directory `fsync` failures return `OutcomeUnknown` and fence
every unit in the backend generation until reopen. `rsi-storage-json` never
depends on `DomainFacility`.
