# rsi-files

A workspace presence batch uses one blocking job and one retained root.
Each lookup inspects just the supplied path through no-follow parent handles.
It neither enumerates directories nor allocates file tokens.

Finite `read_path` operations resolve native paths on this host, following
symlinks once before acquiring the resolved parent/directory with retained
handles. They share the bounded blocking-job owner and page/version mechanics
with retained reads, but consume no token slot and use one blocking job for the
whole operation. Cancellation or retirement retains that job's permit until its
actual work finishes. Special files are rejected before content reads.

A finite whole-file read also uses one blocking job without a token. The
initial open establishes the version and the byte limit is checked before
allocation. Before publishing bytes the provider verifies the handle and
its name relative to the retained root. A whole workspace file carries the
stamp from that same handle. It needs no later metadata lookup or text
encoding in the provider. A retained page additionally checks
its version before reading because the handle can outlive its original call.

`FilesFactory` supplies the read-only Local service defined by the
[protocol](../protocol/README.md). Each activation has an independent token
namespace and owns its handles; process-wide job/token permits survive waiter
cancellation and generation retirement. Cleanup closes admission, cancels jobs,
withdraws retained tokens and waits for actual blocking work to finish.
Only the final job exiting during shutdown wakes drain waiters.
All local reads share [the same cancellable admission](../protocol/README.md).
A waiting operation retains its caller's arguments and any already selected
token. It occupies no blocking thread.
Token publication assigns a sequence and a fixed expiry together, so expired
entries form a prefix of each owner's ordered tokens. Local continuation and
release remove that prefix. A free token slot needs no cross-generation scan.
When capacity is exhausted the process reclaims expired tokens before refusing
admission. Publication checks other generations once expiry is due or the weak
registry fills. The registry holds at most one weak reference per process token
slot, including owners that have released their last token since the last scan.
It never holds a resource alive. A running read keeps its token permit until
the actual work releases the resource.

On Unix and Windows, every root and relative component uses the shared
[native filesystem library](../native-fs/README.md). Content reads check the
opened file type first and accept only regular files. Directory enumeration
never follows entry symlinks. A snapshot retains checked child names in byte
order. Opening or verifying an entry borrows the validated native path. The
page owns the displayed child paths. Enumeration captures the initial directory
version. A token or page compares that version with the retained directory
and any relative name immediately before returning. Page construction reads
only immutable memory. An empty path uses the pinned root itself, with no
other name to check. Windows uses its fixed local drive path rules,
encodes selectable relative names as strict UTF-8 bytes,
and rejects names that cannot round-trip through that wire representation.
Version checks include volume/FileID, attributes, size and native last-write/change
times; paging revalidates both the retained object and its name below the retained
root. Other platforms return `Unsupported`.

Run `cargo test -p rsi-files-protocol -p rsi-files` for path/wire, filesystem
replacement, exact paging, cancellation, expiry and capacity invariants. Tests
use canonical temporary roots and no user workspace or credentials.

An opened regular file exports the same native stamp version as a workspace
watch. Publication does not read or hash the body.
