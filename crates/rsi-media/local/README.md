# rsi-media-local

`LocalAttachmentReaderFactory` is an ordinary optional plugin configured with an
absolute `root`. It creates the namespace directory when absent, opens one
read-only `LocalAttachmentReader`, and provides `FileReadContract` and
`PublishedImagesContract`. Uploaders publish
into that same namespace; the reader never republishes objects or repairs their
permissions. Consumers resolve it when admitting a file or preparing a model call.
Writer opens and reader activation create missing directories through the
same no-follow root walk as the object backend. Invalid path components
must fail before any prefix is created. Direct writers and factory-prepared
writers require the same absolute root and positive, protocol-bounded quotas.

Normalized images occupy `objects/<first two digest characters>/<digest>` as
exact raster bytes. The publisher owns image admission and normalization. The
reader uses its retained directory and worker slot to open a regular file,
charge its bounded allocation, verify SHA-256, and inspect encoded type and
dimensions. Borrowed slices retain the read charge through their last owner.

`LocalAttachmentReader` also reads a verbatim file namespace. An
object is `files/<first two digest characters>/<digest>/<portable filename>`
below its explicit root. Publishers commit immutable exact bytes before handing
out a `FileRef`; the reader neither publishes nor repairs objects. This layout
also permits a publisher to hard-link filename aliases to a shared digest object.
Verification opens relative to a retained directory without following links,
requires a regular file of the exact length and streams SHA-256 using a
buffer of at most 64 KiB on one blocking worker. Concurrent reads wait for
a bounded worker slot. Dropping a verification signals the worker to stop
between chunks. Path resolution
performs no I/O. It does not promise access from another execution environment.
This read-only namespace does not require the private-writer DACL or exclusive
namespace pin used by the image publisher below, and never changes permissions.

`LocalAttachmentWriterFactory` (`LocalAttachmentWriter`) publishes verbatim files
into that same `files/<first two digest characters>/<digest>/<portable filename>`
namespace via private `.staging/` temporary files, coalescing incoming slices into a
reusable 512 KiB write buffer and computing SHA-256 on the blocking worker, enforcing
a 32 MiB per-file limit, a 64-alias limit per digest, and an atomic cross-instance
2 GiB / 4,096-digest physical store limit (hard-linking additional filename aliases to
the existing published digest inode). Completion syncs the bytes and atomically
links the file before returning `FileRef`.

An admitted declared length covers the file and store limits. Subsequent
chunks check that length. An unknown-length stream checks the effective
limit as it grows. Admission reserves one of 64 live uploads. Buffering needs no I/O slot. Each
flush and final publication waits for one of 16 workers. The upload retains
the staging lease through writer deactivation and any outstanding disk work.
The last writer or upload releases that shared lock explicitly. A duplicate
descriptor held during process launch cannot delay the next orphan sweep.
Cancellation while waiting unlinks the temporary file. Once dispatched, a
worker finishes its own operation and cleans up even if the caller has gone.
Only the final worker can publish. An exclusive startup sweep removes orphans
left by an interrupted process. An empty sweep does not flush the staging directory. The first publication opens or creates the shared
quota marker. Failed initialization can be retried. Opening a writer and staging or cancelling an upload do not touch
it. The writer acquires both lock files and publishes new digests and aliases
through the retained directories. Publication loads usage on demand and
invalidates the other writers' cached usage before making a new digest visible.
Filename aliases share the existing digest's charge. An exact retry opens
and verifies the immutable file without locking the quota or writing the
final buffer. Creating an alias checks the target and alias count under
the publication lock and verifies its source before linking. A buffered
upload compares its own already hashed bytes directly. A stream whose
earlier chunks have been staged uses its final digest.
A miss stages before installation. Neither a miss nor successful staging reserves
quota, so a racing publisher can still win or fill the store.
Link installation and quota updates share that lock. Directory flushes
use the retained handles after releasing it. A link still counts toward
quota when its receipt fails.
A corrupt target is never replaced. On Unix the first publication flushes the
ancestors of the retained `files` directory. All successful publications,
including retries, synchronize the digest directory, its shard and `files`.
Losing the receipt after linking reports `OutcomeUnknown` and leaves the link
available for a verified retry.

Factory preparation preserves malformed configuration as `MetaError::InvalidInput`
and reports unavailable native capability as `MetaError::Activation`, the Meta
category for plugin preparation and activation failure.

This ordinary backend plugin owns one explicit local immutable CAS root. Each
object is one bounded envelope below a digest-sharded directory. Its JSON header
records MIME type and pixel dimensions. The filename supplies the digest and
the payload supplies the byte count. Reads verify SHA-256 and check any digest
or length declared in a header against those same sources. Publication
writes and syncs a private temporary file, closes its writable handle, atomically links that exact inode
into place without replacement and removes the temporary name. Unix also syncs
the shard and its `objects` parent before acknowledging publication, including
retries of an existing identity. On Unix the first put also flushes the
ancestry of the retained `objects` directory through the filesystem root
before writing. This covers directories left by another writer or an interrupted
activation. A successful flush covers the rest of that Store generation.
Activation and reads require no publication flush. Unix keeps the objects
and shard directories at mode `0700`. Reopening an already private directory
preserves its change time. Unix acquires that
ancestry component by component without following links (only a trusted first
root component may be a platform alias). It retains the `objects` handle; shard
acquisition, private modes, staging, publication, cleanup and synchronization
use retained directory authority. Replacing an absolute path cannot redirect
an active backend. Existing `objects` and shard links are rejected before their
targets can be read or chmodded. Windows follows the
[private volume and path requirements](../../rsi-files/native-fs/README.md),
creates private objects atomically and flushes each
changed directory through retained handles. Its private CAS root retains a
NamespaceLease through every admitted blocking operation. The `objects` directory
and each writing shard retain their own namespace pins; child creation, immutable
link publication, staging cleanup and synchronization use these retained parents.
Existing shards must already be private; their permissions are not repaired. Higher existing
ancestors remain unchanged. Other platforms reject before filesystem effects. Failure
after linking, or loss of the put worker's result, returns the common API
`OutcomeUnknown`; an already published object is retained. A retry of the same
identity validates it and establishes a new publication receipt.
The backend revalidates caller-supplied bytes before writing;
existing or concurrently published identities are accepted only when their
metadata and bytes match exactly.
Configuration absolute-root syntax is checked without I/O before platform
admission: malformed configuration returns `InvalidInput`, while valid
configuration on an unsupported platform returns `Unsupported`.

Every read opens a regular file without following any internal directory or file
symlink, then validates its envelope, reference, length, and SHA-256 digest on
first read in a Store generation (or whenever opened file metadata identity
changes on disk). One Store generation can reuse up to 128 verified objects
and 8 MiB of complete envelopes. Hits preserve insertion order. The file
stamp from the opened regular file
supplies its length. A hit requires matching length, modification and change
times and OS file identity. These metadata checks assume an immutable
namespace. A cold open verifies the bytes independently.
The first reader and cache share one immutable allocation, including the
header. Every independent read owns its own charge. An envelope larger
than the cache bypasses lookup and retention.
Reads, publication and activation classify rejected links or non-directory
components as `Corrupt`. Native backends share the immutable object publication
algorithm; platform code owns root acquisition, private permissions and the
namespace handle used for publication and synchronization.
The backend admits at most 64 I/O tasks before scheduling blocking work. A
put receives a [validated reference](../protocol/README.md) and compares its
declared length with the body before admission. It verifies the digest on the
admitted worker before touching durable objects. With no available slot, a
length-matched put returns `AdmissionFull` without hashing the body.
A read reserves its bounded declared file length before allocation and rejects
length changes. Its 64 MiB read pool remains charged with the returned allocation's
last clone or slice, including the header retained by a canonical-body view.
Cancellation of an async waiter cannot release a running blocking read's charge.
Garbage collection and reference counting are intentionally absent.
An abrupt process exit before immutable publication can leave a private staging
file. Reopening does not identify or delete another writer's staging files; a
retry publishes independently. The opt-in `interrupted_staging_survives_restart`
probe exits a child at this boundary and checks both residue and retry behavior.
