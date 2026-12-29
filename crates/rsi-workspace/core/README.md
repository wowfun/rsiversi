# rsi-workspace

This package provides the native Workspace registry plugin over the shared protocol. One
configured storage-domain backend persists a versioned record per Workspace,
including its immutable insertion order. Registration atomically commits its
record, allocation high-water mark and display order in one Domain batch. Deletion
atomically removes the record and its display position without lowering the
high-water mark. Failed creation may leave a local gap; committed orders cannot be
reused after restart. Mutations serialize and update the live snapshot after
durable registration publication. Readers keep
observing the previous committed snapshot while durable I/O is in flight. Once
a mutation acquires the commit slot, a service-owned task completes durability
and live publication even if the requesting future is dropped.
The identity and insertion-order indexes share the Domain's immutable
registration, including its insertion position. The coordinate index
points to that position.
A folder or name edit replaces both views together. Previously returned
values keep their original contents.
Retirement fences new access and drains the commit slot before withdrawing either
registry registration. Accepted commits run on the owning Execution runtime. Losing the task result
leaves the commit outcome unknown for native and remote callers alike.
Complete order membership streams visible records into its count and byte bound;
it does not materialize the entire registry before detecting overflow.

A page reserves record storage up to the smaller of the page limit and
the registry size. The empty registry needs no record buffer. Enumeration
reuses the first permission decision for each distinct execution location
within that read, including denials. The next read checks current grants.
Status admits the caller once to read the primary coordinates and drops
the registry lock before I/O. Local metadata work retains that admission
through completion even if the waiter leaves. Remote status uses the
caller-bound lease and the provider's independent operation admission.

The allocation record also retains the Host display order as creation positions.
The live registry shares that order with its Domain. On opening, the registry
rebuilds it only when membership differs, dropping positions whose registration
was deleted and prepending unlisted registrations newest first. Every registration or
deletion commits the resulting display order. This list stays within the registration bound
and cannot resurrect a deleted position when its path is registered again.
Moving a registration before itself checks its visibility and returns
the visible order without rebuilding the stored positions.
One allocation-record commit publishes a changed order. A failed commit keeps the
previous live order; unknown outcomes use the Storage generation's existing fence.
Insertion-order pages and their durable cursors remain independent of this order.

First-use registration includes the Local registration's insertion position
in the same allocation value. A position must lie in the allocated range.
A surviving match must be Local. A missing match means the default was
removed. No later registration can occupy the position. The registry
serializes first use with ordinary registrations. The product policy checks
Session history before creating a directory. The registry requests a fresh
check after canonicalization. Readers can still use the committed snapshot.

Domain version 8 stores typed Workspace records in the `records` table and the
independent allocation high-water mark in the global value. Durable decoding
validates each record once; activation checks cross-record identity and order.
A new registration receives an opaque random identity
in its existing record; coordinate keys form a separate in-memory lookup index. Local get-or-create canonicalizes only the Service filesystem;
it never interprets a remote registration's path as Local. Non-UTF-8 paths are
rejected rather than silently collapsed. Older domain records are rejected.
Registration checks the coordinate index before and after acquiring the commit
slot. Both identity and coordinate indexes are reconstructed from the same durable
records; neither creates a second stored mapping.

The domain envelope admits only version 8. In a v8 record
`environment_revision` starts at 1 and is mandatory. An empty `extra_paths`
list occupies no field on disk and decodes to an empty vector. A change of
main directory moves the coordinate index entry when the record is published.
No auxiliary index or folder check result is persisted.

Cache availability follows [Storage generation health and recovery](../../rsi-storage/core/README.md).

Storage failures retain the shared [Domain API projection](../../rsi-storage/domain/README.md)
in `WorkspaceError::Api`, including known pre-commit rejection, unknown commit
outcome and an unavailable generation. They are not reduced to diagnostic text.
