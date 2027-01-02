# rsi-workspace-review

WorkspaceReview is an ordinary product plugin implementing the Executor's optional
execution observer. It records changes observed between two filesystem captures,
not causal attribution to a model or Tool. Native intervals identify Session,
Turn, claim, accepted/live Fact cut. A recovered claim beyond
initial acceptance cannot reconstruct the original Turn baseline and is marked
partial. Unconfirmed controlled-work settlement is never labeled complete;
unmanaged or external-peer background writers are outside that proof.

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
Each active capture retains at most 512 MiB of private scratch under the
shared 1 GiB ceiling. Completion releases scratch, including when no file
changed. A single Git comparison yields both line statistics and patches.
If that output exceeds the process channel, the same private trees are
compared once more with files at least as large as the bundle limit treated
as opaque. The summary counts these omissions and preserves smaller neighbors.
No scratch index, user file or new Git command is needed for a Diff read.

## Durable changed Turns

After durable Tool admission and before file mutation, the observer captures
the first original for each write, edit and [structured patch](../../rsi-apply-patch/README.md)
target outside the Git inventory. Moves include both ends. Reads stay relative
to the pinned workspace and reject links. Capture compares the net result at
Turn end, including changes after the first file Tool. Shell-only edits in
non-Git or ignored paths have no observable baseline and are outside coverage.
A Turn consisting only of direct writes, edits, structured patches and
read-only file Tools can establish its full baseline from those targets.
An unknown mutator, interrupted capture or rejected path precludes this.
The summary reports incomplete coverage and omissions explicitly.

A changed Turn publishes a single `rsi.workspace-review` v1 domain update.
The head stores only the summary and canonical CAS reference. The retained
UTF-8 diff bundle contains up to 64 files and 2 MiB of encoded bytes. Existing
Session control history owns older versions, so newer commits copy no earlier
patch or index. Missing changes produce no update. The producer hands its packed
vector to the Turn service for publication. The resulting Store lease survives
through the atomic domain append. Reference edges follow Session purge and
the Store's ordinary CAS maintenance. Forked Sessions reset review state.

[Review reads](../workspace-review-api/README.md) use the current Session
read lease and execution location. The source can remain offline. Pending
and unchanged intervals are runtime observations only. After restart,
completed changed Turns resolve through the domain history. A read never
reconstructs evidence from the current file.

Native lists read one page of changed Turn summaries from the Store, with
one extra version to decide whether another page exists. They skip runtime
history and never open patches. Cold Turn lookups try the latest summary
first and scan older versions in pages only when needed. File and patch
requests resolve the advertised review ID through its canonical request.

The service installs the review codec for native Session presets, excluding
the protected Deploy Check preset. Only its authorized Goal and preview
tools may run there. Source authority still belongs to the Session lease. Only the product
review owner decodes summaries and patches.

Within one interval, the private Git scratch directory reuses text object IDs,
binary exclusions and single-file oversize results for unchanged native file
stamps and modes under the same binding. Every capture renews read authority
and accounts for its own 128 MiB limit in path order, including binary bytes.
Budget omissions and failed imports are never cached.
