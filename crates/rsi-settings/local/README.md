# rsi-settings-local

Activation opens the configured document and rejects malformed, oversized
and non-regular inputs before publishing the provider. The first registry
can take that value once. The [provider contract](../protocol/README.md)
governs its lifetime. External changes after activation remain subject to
the file comparison on every write.

The [local file capability](../protocol/README.md) prepares the configured
document only on explicit request. An existing regular file, even one that
now needs repair, is left untouched. A missing document is created as an
empty JSON object through the same locked and synced publication path,
without replacing a concurrent creator. Link and special-file targets are
not handed to a desktop opener. External edits do not update the live registry.

Loads and writes share a gate owned by the blocking filesystem worker, so a
dropped waiter cannot let a read overtake its write. Failures before publication
are definite I/O failures; failures after rename or a dispatched write worker
failure return `OutcomeUnknown`. Readback establishes visible state only and
does not certify that a failed directory sync became durable.

Factory preparation preserves malformed configuration as `MetaError::InvalidInput`
and reports unavailable native capability as `MetaError::Activation`, the Meta
category for plugin preparation and activation failure.

This ordinary provider plugin owns one explicit JSON Settings document. A write
acquires a same-directory cross-process lock, re-reads the complete bounded
document, compares the target raw section by value, and publishes through a synced
temporary file and atomic rename. Supporting platforms also sync the parent
directory. The persistent lock must be a real regular file. Unix opens it
through the retained publication directory and rejects symbolic and hard
links before changing permissions. Unloaded namespaces are
preserved. The writer retains the publication directory through staging, rename
and synchronization. On Windows the same pinned directory also serves the
comparison read. A staging collision skips the occupied name, for up to 64
attempts. Cleanup removes only the writer's own unpublished staging file.

Pretty encoding reuses the comparison read buffer. It admits bytes incrementally
before buffer growth and stops at the configured document ceiling. Rejection leaves the existing document unchanged;
compact input size does not imply that its indented output fits.
Unix document acquisition is nonblocking and admits only an opened regular file
before reading. FIFOs and other special files are rejected without waiting for
a writer or stream EOF; existing directory and alias policy is unchanged.
Newly created path components and files are private on Unix; the provider never
changes permissions on a caller-supplied directory that already exists.
On Unix the first publication in a directory synchronizes the complete
parent-directory chain before acquiring the writer lock, including pre-existing
ancestors from an interrupted creation. The provider retains that directory
and checks its identity on each write. A missing or replaced parent requires
fresh acquisition and synchronization. Every publication still synchronizes
the new document and the directory entry that names it. Failure to synchronize
an ancestor prevents publication. Ancestors must be readable at acquisition.
Windows reads use retained no-reparse parent and regular-file handles. Writes
require a TokenUser-owned protected private parent, retain its namespace pin and
exclusive no-follow writer lock, and publish a synced atomically private staging
file before flushing the directory. Existing parent permissions are never
repaired. Other unsupported
platforms refuse before reading or creating locks.
Configuration absolute-path syntax and document bounds are checked without I/O
before platform admission: malformed configuration returns `InvalidInput`,
while valid configuration on an unsupported platform returns `Unsupported`.

The provider does not read environment variables, discover a default path, or
store secrets. External file watching is outside this first local provider;
each write still detects unseen concurrent changes instead of overwriting them.
