# rsi-workspace-review

WorkspaceReview is an ordinary product plugin implementing the Executor's optional
execution observer. It records changes observed between two filesystem captures,
not causal attribution to a model or Tool. Native intervals identify Session,
Turn, claim, accepted/live Fact cut. A recovered claim beyond
initial acceptance cannot reconstruct the original Turn baseline and is marked
partial. Unconfirmed controlled-work settlement is never labeled complete;
unmanaged or external-peer background writers are outside that proof.

Comparison paths are sorted once at capture. Exact Diff lookup uses that ordering
before the one-entry patch cache, without rescanning the whole comparison.

Captures enumerate tracked and nonignored untracked paths below the selected Git
workspace through the original claim execution lease. Local captures probe the
workspace and its ancestors for a `.git` entry before spawning `git`, so non-Git
directories incur no `git` subprocess while a subsequent `git init` takes effect
immediately; remote providers invoke `git` through the execution lease. Turn-start baseline capture runs
asynchronously in the background without blocking model request dispatch; the
executor awaits baseline settlement only before the first tool execution (`first_tool`),
and drops unfinished baselines without publishing a review when a turn finishes
with no tool invocations. Missing remote authority or
a mismatched location is rejected before capture admission. The interval retains
its admitted operation through completion, including independently retained
capture tasks. Each new capture
rechecks that lease; reconnect cannot replace its provider. Both captures list the
source before reserving space for a private Git repository. An empty inventory
is a valid baseline for files added later and needs no file reader. Failed listings retain
their omission reason. The source is a bounded
repo bundle of validated relative names, versioned bytes and executable flags.
No target Git objects, refs, config or index are imported into Local scratch. Existing dirty bytes are part of the baseline. Git executes only through
Process and Sandbox with a fixed environment, disabled hooks/config helpers and no
external filters. Listing reads the user's index. Snapshot objects exist
only in a private bare repository. No user index, refs, objects or worktree
writes are performed. On Unix and remote targets, Git inventory uses the ReadOnly source-reader
view so repository ancestors remain visible; on native Windows, local inventory uses
ReadOnly pipe confinement (`WindowsAclReadOnly`), which keeps repository ancestors
readable without mounting a private `/tmp` view. Files reads use the same lease's generation-bound,
no-follow workspace authority. Each finite read returns the executable flag
and bytes together, bounded by the smaller of the file and remaining capture
limits. A changed version yields no evidence for comparison. Nested repositories, symlinks, binary or
invalid UTF-8 text, unreadable paths, ignored paths and non-Git workspaces have
explicit coverage limitations. Captures are not atomic filesystem snapshots.
Git also lists tracked paths absent from the worktree. Only Files `Missing`
records absence, so ordinary deletions remain comparable. Capacity failures
are limit omissions. Other read failures are unreadable omissions.
Interval completion fences late baseline tasks: a finished interval cannot become
active again or acquire new scratch.

One capture admits at most 10,000 paths, 1 MiB of path names, 4 MiB per file and
128 MiB of original bytes. Concurrent sessions keep independent baselines and
share two capture workers. They wait for a worker within their capture deadline.
Summary and file listings read the live comparison directly. Concurrent diff requests for
one comparison share its patch cache. Each interval can reserve up to 512 MiB
of private scratch within a shared 1 GiB budget. When a reservation needs space,
the oldest completed comparison with no readers releases its scratch first.
Current baselines and in-flight reads retain their files. If the available
scratch cannot cover a capture, its review reports the omission and execution
continues. Starting a chat consumes no completed comparison by itself.
Capture stages expire after 30 seconds and preserve omission reasons. One
missing baseline counts once, including when the start never completed.
Line totals accumulate while decoding the Git changes, before publication. Drops and
retirement cancel subsequent steps and drain admitted Process and Files operations.

An interval keeps its turn-start baseline private until the first Tool start,
rejection, or recovery of an outstanding Tool. That transition makes the
pending review visible in the running Host. A comparison with changed files
publishes a marker to history. When a tool ran and no changed files were
captured, the Host releases scratch immediately and keeps the summary of the
outcome in memory. The most recent 32 such outcomes share one Host-wide
retention window. An interval without a tool releases its baseline and list
entry. Only a complete, settled comparison with an empty file list confirms
zero changes in the declared text-file scope.

A failed baseline listing with no captured files has no comparable paths and
requires no ending capture. A complete empty listing still detects additions.

A completed native comparison records its Turn ID in the Session's control
history. The running Host owns its counts, coverage, file list and patches.
Evicting the comparison releases its listing and scratch together. After a
restart the review panel starts empty. The marker follows the Session through
retirement and purge. The [API](../workspace-review-api/README.md) owns bounded
reads and source authorization.

Comparison uses the captured object ID and file mode for each path known at
both ends. Partial comparisons include their known omissions even when no file
could be compared.

Each private import holds at most 64 validated files and fits the
[Process stdin limit](../../rsi-process/core/README.md) including Git commands.
A single file goes to `git hash-object -w --stdin` directly, so even a file
at the 4 MiB limit fits. Multiple files share one `fast-import` command,
keeping the resulting pack and index in private scratch. Capture closes
the batch before the next file would exceed either limit.
While Git runs, the capture keeps the path and mode
needed to associate each returned object ID with its file. A failed batch counts
every excluded file under its omission reason. Private blob marks never name
worktree paths or refs; no user filters or index writes are involved. Repository
ignore files apply to listing; ambient global Git configuration is intentionally
excluded from the fixed execution environment.

The comparison selects a path from one capture when the other side has a
different blob or mode, or confirms absence. An excluded or unlisted path in
a partial inventory does not establish absence. With no changes there is no
tree work. Otherwise each side writes a single fast-import stream of quoted
names, modes and object IDs. It reads the root tree ID and resets its private
branch in that stream. No working index, checkout or branch survives. The
short-lived store contains Git's tree and commit objects until scratch removal.
On Windows only this bare tree import accepts names outside NTFS checkout
rules so that e.g. a Linux SSH filename containing quotes is preserved. No
source command, checkout policy or filesystem open uses this setting. A
failed tree import is a Git omission, never proof of a clean workspace.

Each retained comparison keeps the last patch returned by Git (at most
4 MiB), keyed by the file's position in the immutable comparison. Authorized
reads of an available patch copy just the requested page, up to 64 KiB,
without scheduling new work. Concurrent misses still share one generation
under the comparison lock. Switching files replaces the patch. Eviction or
retirement releases it with the private scratch.

The scratch writer lease explicitly unlocks on release, including failed recovery
after lock acquisition. Its persistent lock file is never unlinked; duplicate
descriptors cannot extend the owner lifetime. Only lock contention is capacity.
