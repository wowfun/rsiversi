# rsi-files-protocol

`Files::presence` checks existing names relative to the selected workspace
without opening file contents. A `PresenceQuery` carries one to 256 nonempty
`RelativePath` values totaling at most 16 KiB of native name bytes. Replies
preserve input order and have one entry per path. Only regular files and
directories reached without following links are positive matches. Missing
entries are absent and links, special files and other inaccessible names are
unavailable. A match grants no read or write authority.

`Files::read_path` performs one finite read under caller-established host read
authority. `PathRead` binds an absolute cwd, bounded native path bytes, object
kind, offset and page maximum. Native paths may be absolute, contain parents,
or name symlinks; the execution backend resolves them against cwd. Unix uses
exact filename bytes; Windows uses UTF-8 native paths. Resolution is independent
of the workspace write boundary. It returns one `PathPage` with the resolved
absolute path and a bounded file or directory page, without allocating a token.
Directory entries are immediate relative names; consumers combine them with
the returned directory path. The existing page limits and version checks apply.
External adapters validate reply shape, absolute resolved path, coordinates,
bytes and immediate children before exposing typed results in-process.
Directory-page validation compares each child's exact parent bytes and lossy
display name. Pages that fit the provider's conservative wire-size bound
need no trial encoding. Other pages are checked against their exact encoded
size. Appending a filename validates the new component and total length.
Native and relative path inputs accept upper- or lowercase hex and emit
lowercase hex. Each decoder checks the encoded length, fills the owned path
buffer and validates it under that path type's rules. A file token encodes
directly as its 32-character lowercase string.
The retained-root API below remains the contract for scoped, paginated readers.

This library owns read-only filesystem requests, exact byte pages, directory
snapshots and their resource limits. `Files` is a Local service; it does not
perform authentication or infer authority from a workspace path. Its trusted
caller supplies a `FilesBinding`: caller generation, subject (the product uses
Session identity), optional subject revision, and native
absolute workspace root. The binding is not serializable. Every operation must
receive the currently authorized binding, including continuation and release.
A token is only a correlation handle, never an authorization credential.
The in-process value is a 128-bit integer. The wire form is exactly 32
lowercase hexadecimal digits with leading zeroes. Numeric order is identical
to the canonical wire order. Issuers pass the binary value directly.
Trusted capability wrappers may replace the opaque caller with `with_caller`
while sharing the immutable subject, revision and workspace. The caller is
compared by identity. Independently constructed scopes with the same contents
remain equal for the same caller. When a multi-page Host read switches to
the resolved parent, only that read changes its root.
`describe` returns its admitted path/kind/length and executable flag after current binding and expiry
checks. Adapters compare a client-supplied descriptor before returning its body.
An `Unavailable` description means that token no longer exists in its issuing
namespace. Transport or provider retirement reports `Cancelled` or an I/O error,
not token loss. An `Unavailable` read or list alone does not establish token loss;
an adapter checks the description before releasing retained token ownership.
The protocol's `validate_for` methods own reply validation for both API and SSH
adapters: exact requested metadata, byte ranges, canonical hex, directory ordering,
child names and encoded page limits. Adapters map malformed replies to their own
transport error without inventing a different filesystem contract.
After stopping and draining its own admission, a caller uses `release_caller` to
release that generation's remaining tokens, including lost open responses.
Already running native jobs retain their resource permits until actual exit.

Relative paths preserve native Unix filename bytes through bounded hex wire
encoding. Empty paths select the root directory. Absolute paths, empty interior
components, dot/parent components and NUL are rejected. Backslashes are literal Unix
filename bytes; this protocol does not interpret Windows relative paths. Directory
entry names have both a display string and exact relative path; display text is
untrusted content and never instruction material. A directory snapshot may
retain an entry name as a single relative component after checking it fits
under that parent. Only the requested page needs the combined paths.

Joining two validated relative paths preserves both byte sequences with a slash
between them. An empty path selects the other operand. The combined path must
fit the same relative-path limit.

Open returns its exact relative path alongside the token, captured length and
executable flag from the same opened regular-file metadata. Directories always
report false. Permission changes invalidate the token just like content changes;
consumers must not reopen a path on another machine to derive executable mode.
It retains a root directory handle and a regular file or bounded directory
snapshot. File pages carry raw bytes in-process, with byte offsets and the
captured size. JSON encodes each page once as lowercase hexadecimal in
`bytes_hex`. Decoding admits at most 64 KiB and rejects malformed hex. Text
decoding belongs to clients. Refresh means opening a new snapshot
and releasing the previous token. A continuation rechecks the retained object
and its current relative name from the original root. Metadata version changes
(device/inode, type, size, mtime and ctime including nanoseconds) return `Changed`.
This detects normal replacement/write races; it is not an atomic filesystem
snapshot against a writer that can manipulate metadata. Root path replacement
cannot redirect an existing token.

The constants in this package are authoritative: 16 KiB preferred and 64 KiB
maximum byte pages; 128 preferred and 256 maximum directory entries
and 64 KiB conservative encoded JSON per page;
4,096 entries and 1 MiB exact name bytes per directory snapshot; 64 retained
tokens and four active blocking jobs across provider generations in a process;
16 KiB relative paths; five-minute token lifetime from open (reads do not renew
it). Native operations wait for a free job before dispatch. Caller cancellation
and provider retirement both end the wait. Token or data capacity exhaustion
remains explicit. Expired tokens are pruned on admission,
continuation and release, without a background timer. Tokens retained by running
jobs continue to count until their last actual owner releases them.

Cancellation and service retirement stop admission and cooperatively stop reads.
Dropping an async waiter cancels its job, but cannot interrupt an OS filesystem
call: the blocking job retains its lane and handles until it returns. Retiring
a provider waits for those actual jobs. An unavailable filesystem can therefore
hold retirement; replacing the provider cannot bypass process-wide accounting.

`OutcomeUnknown` reports an admitted operation whose acknowledgement cannot be
verified. An adapter preserves this distinction from pre-admission rejection;
it does not silently repeat the operation or convert it to ordinary Tool text.

`Missing` is proof that opening a relative name below a successfully opened root
returned native not-found. Missing roots, unavailable providers, expired tokens
and transport failures do not prove absence. Consumers may infer deletion only
from `Missing`; all other failures preserve incomplete evidence.

Whole-file reads take an inclusive byte ceiling up to 50 MiB. They return
one version and own all temporary resources through completion or cancellation.
`read_workspace_file` opens relative to the bound workspace under the same
confinement as a snapshot. It returns bytes and the executable flag from that
version. The local provider also returns that opened version's raw
[stamp](../native-fs/README.md) for comparison with file watches.
Paged providers without native watch support return no stamp. This
in-process field exists only on native hosts. The wasm32 client reads
portable pages without a filesystem dependency. Neither the stamp nor
an opened handle crosses the wire.
A zero ceiling admits only an empty file. `read_host_file` resolves on
the selected execution host under caller-authorized host scope and returns
bytes for a positive ceiling. Exceeding either ceiling yields `Capacity`.
Providers using the paged protocol assemble validated pages under one open
token and release it even on failure. A single host page needs no token.

Opened regular files carry an opaque version from their native identity,
length, modification and change timestamps. A directory carries no version.
The opened token remains the authority for continuation reads.

Native `stat_workspace_file` opens the same no-follow path as the whole-file
reader and returns the open file stamp and executable flag without reading
contents. Providers without stable native identities report Unsupported.
