# rsi-credentials-local

The ordinary local plugin resolves exact credential references from a private
file first and an explicitly captured startup environment snapshot second.
Only an absent file or entry permits fallback. Corruption, permission failures,
unsafe paths and I/O errors never select another secret. Admin may replace an
environment credential; deleting a stored entry reveals the captured fallback.
Status reports the effective source, editability, store location and a closed
safe failure category. It contains neither secrets nor backend error text.

Composition injects the store and captured environment. The standard product
selects the path; this module never discovers a home directory. Tests inject
memory stores or private temporary files, never real user credentials.

## File contract

The JSON document is `{"version":1,"entries":[{"reference":{"owner":"provider",
"slot":"default"},"secret":"value"}]}`. The whole file is at most 4 MiB with at
most 4,096 distinct references. Reference and secret limits belong to the
[protocol](../protocol/README.md). Unknown fields, versions, duplicate object
fields or references, invalid content and oversized files fail closed.
Both platforms read the length observed while checking the opened file's
link count. The file codec bounds this length before allocating, reads exactly
that many bytes and checks for growth before decoding the document.
The codec accepts any entry order and rejects duplicate full addresses.
It uses the same ordered entries for lookup, modification and compact JSON
output to the private temporary file. A missing deletion does not republish.
Publication orders entries by owner then slot. The local store takes
ownership of an administrative replacement so storage can consume it
directly. The private file codec explicitly encodes the secret text.
It enforces the document size while writing and wipes its output buffer on
success and error. The authenticated credential API separately encodes secret text.
Secret wrappers and the file codec's owned input/output buffers are zeroized on
drop. Serde's escape scratch space and API/transport buffers do not promise
zeroization; this is not a guarantee that every transient plaintext copy is erased.

Unix directory authority is acquired component by component without following
links. The private credential directory must belong to the effective user with
mode 0700; credential, lock and temporary files must be single-link regular
files owned by that user with mode 0600. Existing permissions are never silently
repaired. Missing directories and files are created only by mutation. A retained
directory handle owns each operation; subsequent file operations do not reopen
its absolute path.

Windows uses the native Files owner to validate a normalized local drive path,
acquire directories and single-link regular files without following reparse
points, and require the exact protected TokenUser private DACL. Reads create
nothing. Mutations create only missing private directories, retain the writable
namespace guard and a stable private writer lock, and publish a synced private
temporary file through that namespace handle. Existing DACLs are never repaired.
The same bounded zeroizing codec is used on Unix and Windows.
Other targets fail explicitly as unsupported; they never write an unprotected file.

Writers try a stable private lock immediately. Only contention starts the
one-second wait. Retries back off within the remaining time. An admitted
writer rereads the document under the lock and preserves unrelated entries.
`LockTimeout` refuses admission before mutation, so a caller may start a new
attempt. Concurrent writer tests on both platforms exercise this option only
for a refused admission. Lock files are created exclusively. An existing name
is opened separately without creation
flags and receives the same no-follow and metadata checks. Writers never remove
or replace that lock file. A unique
same-directory temporary file is written and synced before atomic replacement;
the retained directory is then synced. Pre-publication failure preserves
the old document and cleans up the temporary name through that directory.
Successful replacement consumes the temporary name.
A failure after replacement reports an unknown mutation outcome, never a false
failure or automatic retry. No in-place rewrite or corruption recovery occurs.

## Work ownership

Resolve, set and unset share `maximum_concurrent_store_operations`, default 8,
range 1..=64. Resolve and Status for one full reference share the same
in-flight store read. A single blocking job owns that read and its permit.
The provider drops the entry before waking waiters, including on backend
failure. It retains no settled lookup. Status takes only the effective source.
A multi-address status read owns one admitted job. The private file store
opens and validates one document, checks membership in that document and
drops it inside the job. No secret or file snapshot leaves that job. A
file failure applies to all its lookups. The job retains its permit until
completion even if the requesting page has gone away.
Only Resolve needs an owned secret, and only a missing entry consults the
captured environment. `resolution_timeout_ms` defaults to 30 seconds, range 1 ms through
5 minutes. A timeout detaches only that waiter; admitted blocking work retains
its permit until completion. Queued callers acquire admission before allocating
a blocking job or lookup entry. Admin awaits its exact result; dropping
a caller cannot cancel accepted writes or release their permits early.
Mutation completion invalidates older lookups for that reference, including when
the waiter was dropped. A resolution started after completion cannot join a pre-write lookup; an
old lookup's cleanup cannot remove a newer flight. A resolve overlapping a write
may still finish with the earlier value, as may a provider call that already
froze that value. Rotation does not revoke already issued secret values.
Windows readers retain a validated read-only handle with delete sharing, so
atomic credential replacement can complete while a reader decodes the earlier file.

`FileSecretStore::new` uses strict no-follow acquisition. Explicit owners may use
`with_trusted_root_alias` to resolve only the first component beneath `/` before
that same acquisition, using the native Files root-alias contract. Construction
performs no I/O; each operation validates the logical and resolved path. Nested
symlinks and all existing file/permission checks remain enforced. Other platforms
do not gain root-alias acceptance; Windows paths retain native no-follow checks.
