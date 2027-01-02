# rsi-session-files

This standard-product adapter exposes authenticated, finite workspace browsing
through ordinary endpoint and client plugins. The API consumes the execution
resolver and the actual Session read-lease service. `files/open`, `read`,
`list` and `release` are authenticated Data/Read operations. A lost
waiter cancels work. They accept a Session ID and relative paths or
retained file descriptors, never an absolute root override.

The separate transcript image read accepts a native image path and the same
authenticated Session ID. A device with read access to that Session
and its execution location may display an image outside its workspace. Relative
paths use the frozen Header cwd. The execution provider resolves absolute paths,
parents and links on the selected host. The reply contains a bounded image
body, with no durable Media import, file token or directory access.
The maximum is 50 MiB, with 16,777,216 pixels for raster previews and 256 KiB
for SVG. Network-share and device prefixes are outside this local-path operation.

`files/presence/1` checks mentions under the selected authenticated workspace
through one finite read. Its input is a [presence query](../../rsi-files/protocol/README.md)
of hex-encoded paths. The body is the ordered array of `file`, `directory`,
`absent` or `unavailable` results. Opening a result always uses normal Files
admission and a fresh read.

The Files inspector reads a selected image through `files/workspace-image/2`
using the Session's immutable working directory and no-follow workspace Files
binding. This path shares the transcript image MIME, pixel and byte checks.
The binary body travels with JSON `{mime, version}`. The version uses the
opened file's watch stamp when available
and is null otherwise. No second lookup by path is needed. A workspace image
remains a workspace-relative selection on each fresh read.

The typed client uses the same [single-file reads](#reading-one-file) as
the browser. `DisplayFile::Document` and `DisplayFile::WorkspaceBody`
carry a path and execution location. Both request a complete bounded
preview. Image reads retain their separate content and pixel checks.

The endpoint plugin also publishes the same typed client for trusted embedded
applications. Its private adapter admits these Files read operations
with Local origin through the same registry, byte pools, decoders and Session
leases. It inherits the endpoint generation's retirement. Remote applications
obtain this capability from the ordinary authenticated domain client plugin.

Each file read decodes its closed bounded request and holds materialization
capacity during I/O. The Header's canonical cwd
selects the root for an authenticated caller. Each call forwards its actual
ingress origin to Session admission and selects a fresh execution lease for the
Header location; remote paths never enter the Service's native Files reader.
Session identity and file token are correlation values,
not secrets or authentication. Draft expiry is an unavailable domain object;
missing/revoked authentication remains an API authorization failure.
The [API registry](../../rsi-api/README.md) cancels finite reads and watches
on endpoint retirement, device revocation or disconnect. The Files owner
handles Session retirement. Dropping a read requests cancellation of provider
work, which retains its leases until it settles.

Each endpoint generation supplies a distinct Files caller identity and retains at
most 64 token resources, including opens in progress. The endpoint mints its own
opaque tokens and keeps provider tokens private; equal tokens from independent
providers cannot collide in its owner map. Continuations translate the endpoint
token back to its retained provider token, and descriptions return the endpoint
token. Each token pins its original
provider. Exhausted admission returns `Capacity`; retired admission returns
`Cancelled` before backend dispatch. Each token is bound to the opening principal
and exact Session. A fresh
view authorizes continuation without borrowing the opening caller's old grant.
Reconnection cannot transfer a token to another provider. The outer resource lease
starts before backend dispatch and expires within the Files protocol's fixed
token lifetime. A timer reclaims each idle token. Continuation and release
check just the addressed token, even before that timer runs. Only an open
without a free slot scans for expired entries. A late timeout or unavailable
backend description removes only the original owner. Unavailable
read/list replies require a description check before eviction; transport failure
alone does not release token ownership.

One execution task retains the Session read lease and resource slot for each
accepted open or continuation through provider settlement, including after
waiter cancellation. Only accepted opens with a consumed reply enter the map.
Idle tokens retain only a Session retirement
fence; Session retirement removes them and waits for in-flight readers to drain.
An open racing retirement cannot publish a usable token: subsequent admission is
refused and the retained token is removed when cancellation is observed. Release and endpoint
retirement dispose retained scopes outside the owner-map lock.
Release authenticates the owning principal and exact token target but needs no
new execution lease or live Session; it remains cleanup after Use withdrawal,
target disconnection or draft expiry.
Retirement drains endpoint admission, then releases all retained resources. Every token
continuation receives a freshly authorized binding and retains the finite Session
lease through I/O. Tokens never retain draft activity. Files owns retained native
handles and all page/snapshot/token/job limits; this adapter owns bounded wire
and Header materialization scratch. Device revocation and endpoint retirement
cancel pending scratch admission. The finite JSON read handlers borrow the
admitted request during dispatch and move it into the reply for exact echo.
The client keeps one admitted input through the call for both the echo check
and the operation-specific reply checks.
For binary display reads, the execution task also keeps the read lease and
materialization permit until the provider settles, even if the caller has
gone away. A successful call retains capacity until the response pool takes
the bytes. An image reply carries its detected MIME type and one finite binary part. Clients
check that echo, file kind/length, exact byte offsets, byte counts, directory
ordering, descendant names and limits before publishing decoded values. The same
malformed-peer scenarios run through public client interfaces natively and in
real Dedicated Workers.

Native and Worker applications share the client, request checks and wire types.
Only native builds include the API factory, local dispatch, execution providers
and filesystem operations. The Worker client owns no filesystem or Session
state machine. Dropping its future cancels the API read. It never retries
a read/open/release automatically; unavailable/changed objects require explicit
refresh. HTTP authentication probes use an isolated loopback server and test-only
credentials; actual draft lifetime is tested at the Session owner and through
standard-product integration.

Version-2 Files operations include the opened object's executable flag. Metadata
and bytes retain one source version; clients cannot supply a different mode while
continuing an existing token.

Workspace query operations (`files/tree/1`, `files/search/1` and
`files/complete-reference/2`) execute as authenticated Data/Read calls under the
same Session read lease and fresh `ExecutionLease` check. Each accepted I/O
operation retains the read lease through backend settlement. Only a global
reference lookup needs an index key.

- `files/tree` returns bounded, deterministic directory pages (`<= 256` entries)
  confined to the Session workspace, applying workspace `.gitignore`, `.ignore`,
  `.git/info/exclude` and default build-directory exclusions without reading host
  paths outside the workspace. Every page continuation re-verifies the caller's
  Session and execution target grants.
- `files/search` streams workspace text files up to `64 MiB` and `20,000` files,
  propagating root enumeration errors, marking skipped descendants as `incomplete`,
  withholding a file's candidate matches until its full non-NUL UTF-8 classification
  succeeds, and returning at most `200` exact line/column match snippets.
  The first match on each line uses a one-based Unicode scalar column in the
  original text. Case-insensitive matching applies the same per-character
  Unicode lowercase mapping to query and text, including expansions.
  Page boundaries and long lines do not limit the searchable columns. The
  scanner retains only enough preceding text to complete a match and preview.
  A partial file never publishes matches, including when the byte limit lands
  inside a multibyte character.
- `files/complete-reference/2` with only `query` returns at most `20` fuzzy `@file` and `@dir`
  completions with hidden paths down-ranked, propagating root enumeration errors and
  reporting `incomplete` when descendant directories exceed enumeration limits.
  An empty query lists the root. A slash or backslash walks visible directory
  components by exact filename bytes and ranks only immediate children
  against the last fragment. A lossy label cannot select another directory.
  Missing, non-directory or excluded components yield no candidates. These
  listings neither consult nor populate the global index. A bare keyword uses
  an index keyed by `(ExecutionLocation, provider_generation, canonical_cwd)`.
  Every caller first checks live Session and SSH `Use` permissions. Concurrent
  lookups of the same root share one traversal and rank their own queries.
  Failed or cancelled scans publish no results. A waiting caller can retry
  with its own lease. The cache holds at most `16` roots and reuses a snapshot
  for `2s` after completion. A snapshot retains one exact relative path and
  the entry kind per candidate. Matching and display use the lossy UTF-8
  spelling. Distinct byte paths remain distinct even when their labels match.
  Rank case-insensitive basename equality, prefix, substring, full-path
  substring and ordered character subsequence matches in that order. Shorter
  gaps improve subsequence scores. Prefer directories on ties, then shorter
  paths for a nonempty query and finally exact path bytes.

  The Files inspector adds a `search` object containing `include_hidden`,
  `respect_gitignore` and `excluded_paths`. This searches the whole workspace
  even for queries containing slashes. Its choices are part of the cache key.
  Up to 128 literal exclusions replace the built-in build-directory list.
  A single name applies at any depth and a slash anchors an exact path at
  the root. Apply these and hidden-file choices during traversal, even
  when ignore files are disabled. VCS metadata stays excluded in every mode.
  Tree browsing and composer completion retain their own visibility.

Tree, search and reference indexing use the same visibility engine. Search and
indexing visit pending directories breadth first. Starting in a subdirectory
inherits ancestor rules even when those ancestors are not listed. In a listed
directory, only present ignore files and the root Git directory can trigger
rule reads. Apply each rule source once in precedence order, with the last
applicable rule winning. Tree counts all visible entries but retains only
the requested page.
Glob matching compares literal endings directly. Wildcards match the remaining
prefix under the same slash, Unicode and anchoring rules.

Workspace mutation and watch operations (`files/create/2`,
`files/write/2`, `files/rename/2`, `files/delete/2`, and `files/watch/2`) are
registered on the authenticated endpoint only; the private embedded `LocalReads`
adapter remains strictly read-only. Every operation verifies live `SessionReadLease`
and `ExecutionLease` grants before filesystem I/O, returns `UnsupportedTarget`
for non-local (`SSH`) sessions so same-named SSH paths never touch the Host's
local disk, and terminates immediately if the Session retires or the device is
revoked.

Every create, write, rename and delete obtains
[workspace write admission](../session-protocol/README.md) before filesystem
work. A change to Read Only takes effect at the next admission, including
on an unpublished draft. Listing, preview and watch remain read operations.

Workspace mutations return `{target, body}`. The receipt contains the affected
path (both endpoints for rename), the entry kind and regular-file version
where applicable, and the byte count for create and write. The payload travels
once, in the request. Clients check the Session and receipt against their
operation. A missing or mismatched success receipt leaves the outcome unknown.
No mutation is automatically replayed after dispatch. Retirement cancels
pending admission and requests cancellation of queued or active work. Once
dispatched, the registration drains the worker and keeps the Session and
execution leases, job slot and scratch through settlement. Only the worker
can report a pre-publication cancellation. A completed change wakes local
watchers even when its caller has disconnected or lost access.
Mutations serialize by canonical workspace and normalized destination, taking
both rename endpoints in stable lock order. Replacement on Unix stages privately,
applies the existing permissions before sync and checks the requested version
again immediately before rename. New files use 0644 filtered by umask.
An external writer can still race the final check and rename.
For regular files, create and write close the staged handle before
publishing or unlinking its temporary name, including on cancellation and
write failure. Once the final entry has been created, renamed or removed, a failed parent sync or receipt stamp returns `OutcomeUnknown`.
The regular-file receipt comes from the retained moved file. A rename
syncs each affected parent, including the shared parent exactly once for
a same-directory move. Recursive removal also syncs the containing directory.
A traversal failure once recursive removal has started can leave partial
changes, so the caller must inspect the tree before retrying.

- `files/create/2` (`Data` / `Mutation`): creates a new workspace-relative
  regular file (`<= 16 MiB`) or directory via handle-relative `rsi-files-native-fs`
  primitives without symlink traversal. New folders, including explicitly
  requested missing parents, use the [ordinary workspace policy](../../rsi-files/native-fs/README.md).
  A failed verification or parent sync after directory creation returns
  `OutcomeUnknown`. Only an actual pre-creation collision can cause the
  parent walk to open an existing directory.
  Refuses `SandboxMode::ReadOnly` sessions
  with `ReadOnly`, rejects symlink ancestors/targets with `SymlinkRejected`, and
  fails closed with `AlreadyExists` if the destination already exists.
- `files/write/2` (`Data` / `Mutation`): atomically stages and publishes a
  workspace-relative regular file (`<= 16 MiB`) inside its retained parent
  directory handle, optionally enforcing `expected_version` against the opened
  `FileStamp`-derived opaque version token (`VersionMismatch` if changed).
  It includes the complete native modification and status-change timestamps,
  opened file identity and length.
  Refuses `SandboxMode::ReadOnly` sessions, symlinks, and non-regular targets.
- `files/rename/2` (`Data` / `Mutation`): atomically moves/renames a
  workspace-relative regular file or directory across retained parent directory
  handles (`move_workspace_child`, default `replace = false`). The native
  operation owns the destination check. The endpoint rejects
  `SandboxMode::ReadOnly`, symlinks at any source, destination, or ancestor
  component, and directory self/descendant cycles.
- `files/delete/2` (`Data` / `Mutation`): removes a workspace-relative regular
  file or directory (`remove_child` / `remove_empty_directory` /
  `remove_child_tree_no_follow` when `recursive = true`), rejecting
  `SandboxMode::ReadOnly`, workspace root deletion, and symlink targets.
- `files/watch/2` (`Subscription` / `Stream`) takes a workspace-relative text
  `path` and a `scope`. `Ready` establishes the observation for the initial
  listing or preview. A concurrent preview may be reused when its
  version matches the opening entry stamp. Once the initial scan succeeds,
  the subscription can deliver `Ready` without waiting for a timer.
  Coalesced `Changes` invalidate the observed data.

  The `entry` scope observes one file's version or one directory's namespace
  through the opened identity and native modification and change times.
  Replacing a directory with another of equal modification time invalidates
  its listing. This scope never enumerates children. An invalidation
  concerns the requested path, including disappearance and recreation.
  A caller interested in the contents of a child opens its own observation.
  On Linux an existing entry arms a one-shot native signal before taking
  the baseline stamp. Readiness prompts a fresh confined scan. On an idle
  one-second wake, resolve the path without following links and check the
  named stamp for ancestor replacement or silent changes. A match keeps
  the existing signal armed. Failure or mismatch triggers normal confined
  resolution. Neither check enumerates an entry's children.
  A Linux subtree arms one shared signal on the directories it visits and
  checks the named root on the same idle wake. An unavailable signal falls
  back to the 150 ms timer for that scan. Missing entries and other platforms
  use this interval too. Timers start after the initial scan.
  Disarm and drain an entry signal before reuse. One blocking job per burst
  owns pending descriptor closes after replacement or cancellation. It
  exits when empty. Pending descriptors close even if runtime shutdown
  cancels the job.
  Local notifications remain independent of both timers.
  A local publication wakes the entry for the target, its immediate
  parent and any watched path beneath a replaced ancestor. Entry
  subscribers have one pending wake with no payload. Further wakes coalesce
  while it is pending. An invalidation waits for a scan slot even when the
  shared workers are busy. Only subtree subscribers allocate an event queue
  for paths and versions.
  The `subtree` scope reports individual changes throughout a file or
  directory tree. Both scopes observe Host publications and external
  changes under the same Session authority and no-follow rules.
  Event delivery is bounded (`128` queued events, `2,048` scanned entries);
  overflow sets `rescan_required = true` so consumers refresh explicitly.
  A subtree scan bounds enumeration as it reads entries. It holds directory cursors
  only for the current descent. A partial scan cannot establish removals.
  Descendants that disappear or are inaccessible during enumeration are
  skipped. Removing a watched file's parent invalidates the file, which
  remains observable if recreated. A scan that cannot safely observe the
  workspace, for example after loss of its root or substitution of a link,
  ends the subscription with an error. The last snapshot is no longer
  live. A new subscription can start once access is restored. Local
  publications respect the same snapshot limit as external changes.
  A regular-file watch observes just the target. The baseline and successive
  scans compare opened-file stamps and encode versions only for publication
  or comparison with a local mutation receipt. A subscriber owns its queue.
  Session retirement stops the watch with `ShuttingDown` and releases the read
  lease and registration even if the client never consumes `Ready`. The
  [API driver](../../rsi-api/README.md) owns cancellation during delivery.
  Queue overflow signals
  a refresh through the same channel as changes. A change batch that would
  exceed the response bound also reports a required refresh.

## Reading one file

`files/read-lines/1` and `files/read-bytes/1` are authenticated Data reads.
Both take `{target,input:{path,location,range?}}` where path is the same
hexadecimal relative path as open, and location is the exact local or SSH
location of the Session. They require a [Session](../session/README.md)
read grant for that one file. No client file handle or host pathname can
redirect a grant. A line range uses a one-based offset and a line limit.
A byte range uses a zero-based offset and byte length. Omission requests the
bounded complete document or preview, including its final newline. A complete
document is at most 1 MiB of UTF-8 text without NUL. A complete binary
preview is at most 16 MiB. Empty documents are valid. An offset beyond
EOF yields an empty page.

The raw binary frame travels with JSON `{mime, offset, total, eof, version}`.
MIME is `text/plain` for lines and `application/octet-stream` for bytes.
`total` is the complete byte length. An opaque version from the opened file
matches the encoding of watch readiness and mutation receipts. Providers
without native observation return null. A version grants no write access.
Preview reads retain no token or durable copy.

The [HTTP download route](../../rsi-api/http/README.md) receives the same
target and input, without a range object. The server retains one opened file
and the Session and Execution leases, rechecks its version on every page and
releases its token on completion, disconnect, revocation or shutdown. No
download ticket, copy or path is persisted by the service.
