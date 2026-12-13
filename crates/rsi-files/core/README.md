# rsi-files

Finite `read_path` operations resolve native paths on this host, following
symlinks once before acquiring the resolved parent/directory with retained
handles. They share the bounded blocking-job owner and page/version mechanics
with retained reads, but consume no token slot and use one blocking job for the
whole operation. Cancellation or retirement retains that job's permit until its
actual work finishes. Special files are rejected before content reads.

A finite whole-file read also uses one blocking job without a token. The
initial open establishes the version and the byte limit is checked before
allocation. Before publishing bytes the provider verifies the handle and
its name relative to the retained root. A retained page additionally checks
its version before reading because the handle can outlive its original call.

`FilesFactory` supplies the read-only Local service defined by the
[protocol](../protocol/README.md). Each activation has an independent token
namespace and owns its handles; process-wide job/token permits survive waiter
cancellation and generation retirement. Cleanup closes admission, cancels jobs,
withdraws retained tokens and waits for actual blocking work to finish.
Token admission reclaims expired retained tokens across all provider generations.
The process-wide reclamation registry weakly references only owners with retained
tokens and is pruned on admission and publication. A read that already retained
an expired resource keeps its permit until its actual work releases that resource.

On Unix and Windows, every root and relative component uses the shared
[native filesystem library](../native-fs/README.md). Content reads check the
opened file type first and accept only regular files. Directory enumeration
never follows entry symlinks. Windows admits the native library's exact local
NTFS path contract, encodes selectable relative names as strict UTF-8 bytes,
and rejects names that cannot round-trip through that wire representation.
Version checks include volume/FileID, attributes, size and native last-write/change
times; paging revalidates both the retained object and its name below the retained
root. Other platforms return `Unsupported`.

Run `cargo test -p rsi-files-protocol -p rsi-files` for path/wire, filesystem
replacement, exact paging, cancellation, expiry and capacity invariants. Tests
use canonical temporary roots and no user workspace or credentials.
