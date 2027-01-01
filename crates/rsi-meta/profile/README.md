# rsi-meta-profile

Diagnostic compilation attributes each node's declaration, complete configuration
and enabled flag to a source layer. A disabled ancestor is identified by its
instance ID. Layer records are local inspection data and have no role in the
compiled source digest or live activation.

Frozen source fingerprinting encodes the environment, fragments and launch
patches without evaluating expressions or resolving patch targets. Compilation
of the complete selected program owns those semantic checks. Copies of a
linked fragment share its immutable identifier, literal configuration, and
ordered steps. A program clone also shares its in-memory root and frozen
linked and launch sequences. A compiler creates its own evaluated tree for the selected
program. Patches never modify the linked source or affect another compilation.

Reading live status returns the snapshot produced by that observation. During
convergence it returns the last published status. Reading unchanged observations
retains their revision and leaves subscribers asleep.

The controller wakes for coalesced changes to its own member Fibers.
Unrelated Runtime changes leave both the worker and subscribers asleep.
A changed member triggers one aggregate observation of the current membership. Updates during that observation remain visible to the next reader.
Each observation reads each active child's published lifecycle and acknowledges
that exact publication together. Deciding which children to keep or restore
only reads that lifecycle and never acknowledges a status update. A watcher
policy update changes the watcher field alone. Once binding completes, installation, convergence and publication share
one immutable target including its occupied positions. A component's
settlement is read from its subscribed lifecycle before insertion. Ordered
entries share their immutable identities and configuration with enabled leaves
and resolved targets. Both controlled and static activation give the Runtime
the selected configuration by shared ownership. The Runtime checks its own
limits and accounts for the full desired value. A patch replaces only the
compiled configuration and leaves the frozen source intact.
For an in-memory or linked list of entries, compilation checks each literal
configuration's depth, then uses one bounded encoding for both its byte
charge and source identity. Fixed encodings require no serialization.
Enabled siblings share their ordered ancestor IDs and declarations. Resolution
captures an enabled group's isolation keys and nominal markers once, together
with the contiguous range of leaves inheriting them. Groups without isolation
need no entry. The binding pass selects existing sibling positions and reserves
any new positions in one [parent admission](../docs/subsystems/events-and-contributions.md).
It selects each group's isolation once and [shares the resulting maps](../docs/subsystems/runtime-lifecycle.md#context-and-ownership)
across the subtree. Leaving the subtree restores the parent selection.
One index maps each instance to its position and
effective bindings in the ordered target. Comparison, restart checks and
convergence use that same index. Positions still occupied after failed
compensation remain reusable without adding those members to the accepted
target. A leaf and its resolved factory are shared with active membership
and compensation without separate copies of provenance or update policy.
Compensation reconstructs surviving leaves from their retained effective bindings,
including leaves from a failed replacement whose markers the accepted resolver
does not know. Consecutive siblings with the same retained binding share a
single reconstructed selection. Shutdown releases controller locks before destroying retained
inputs, factories or leaf state; their destructors may inspect the stopped control.

An application may attach an opaque source lease to a `ProfileProgram`.
The program retains it across clones and reloads until its owner is disposed.
This keeps externally published source files available without giving the
generic Profile compiler package-management policy.

`rsi-meta-profile` is the only owner of executable Profile composition. It is
an ordinary `rsi-meta` plugin constructed directly by `rsi-host`; it is not a
Runtime registry, catalog service, or second lifecycle engine. Custom
embedders may use Meta without it.

## Program and sources

`ProfileCandidate::evaluated_digest` hashes the validated evaluated tree directly.
Its identity includes order, disabled nodes, literal configuration, tree depth and
exact isolation declarations, excluding source paths, includes, expression text
and watchers. It uses fixed JSON bytes for simple literals and streams
other configuration directly into the digest. The traversal borrows
unvisited siblings only where an ancestor has more work. It neither reevaluates
expressions nor retains encoded private configuration. There is no
executable-recipe serialization or restoration API.
Append patches count group depth from the final tree root, including the target's
ancestors. Identity hashing traverses that already-validated tree iteratively.
Source-cache probes treat unreadable retained paths as changed; compilation then
reads the current root and validates only its current include set.

A Profile starts from an empty tree and executes one ordered program:
immutable linked fragments, the selected root file and its includes, then
immutable launch patches. Every document has `format = 1` and an ordered
`[[steps]]` stream whose kinds are `include`, `group`, `plugin`, or `patch`.
Includes are required, resolve relative to their declaring file or from an
absolute path, and execute inline. The selected object is opened without
following its final symlink, must be the same regular file before and after
open, and is read through a byte bound; special files are rejected without a
blocking read. Canonical identities are checked against fixed cycle, include
depth, group depth, file-count, and aggregate-byte bounds.

A native edit preview opens the existing root to establish its identity and
check its size. It parses the proposed bytes at that location and reads any
includes they select. Previewing does not read the superseded root body.

An immutable `ProfileBundle` supplies bounded UTF-8 TOML documents under relative
slash-separated identities. Programs can select different roots from the same
immutable documents. Includes resolve within that bundle; absolute
paths, traversal above its root, ambiguous separators and missing documents fail
before composition. Bundle loading uses the same ordered compiler, Rhai engine,
patch rules and rebuild budgets as native files. The complete retained bundle
also obeys document, source-count and aggregate-byte limits, including unused
documents. Admission validates UTF-8 and document identities once. A compiler
with tighter limits checks the retained sizes before executing the selected
root. Reading a bundle document borrows the admitted text. Native file opening
and watching are excluded from browser builds.

Environment admission reads the original defines in place, including the outer
map in JSON depth and encoded size. Rhai accepts only signed 64-bit integers as
JSON numbers. The compiler checks limits and the frozen environment together
before evaluating any source.

Filesystem environments freeze absolute config, data, state, cache and tmp roots.
Rhai exposes all five under `paths`; each participates in the source digest.
Frozen environments may omit filesystem paths. In that case Rhai receives an
empty `paths` map, and the absence participates in the source digest. Browser
callers do not supply invented native directories. Immutable bundles install no
file watcher; manual reload rechecks the same immutable program.

The source-file limit counts distinct canonical inputs. A repeated include
still executes in order and contributes its bytes on each read. Native
observation uses those same input identities once each, in sorted order.
An edit can consume its compiled candidate to retain each distinct requested
file path, its canonical destination and the digest of the evaluated bytes.
Rechecking a file follows the same bounded reader and verifies both the
destination and its bytes. Two requests resolving to the same file still
need independent path checks. This evidence is local to the frozen program.

Native embedders can select `ProfileProgram::with_source_watch(false)` to compile
a file and its includes without starting either source-observation worker. Explicit reload
still reads the same source program and preserves all parser/admission limits.
Observation policy is an embedder input, not a directive accepted from a Profile.
An embedder may instead share a `SourceWatchPolicy::leased()` with the program.
Automatic observation runs only while at least one bounded `SourceWatchLease`
exists. Releasing the last lease disables new automatic probes and reloads;
explicit control operations remain available. The policy owns no threads or
timers: the existing Profile Fiber owns observation and drain. Source membership
and fingerprints remain available across lease gaps, so reacquisition detects
changes made while observation was disabled. A live input replacement preserves
the same policy authority. Replacing a memory or bundle input with a file
starts observation of the accepted sources without requiring a policy toggle.
An empty source set has no polling timer.

Nodes are declarative groups or plugin leaves. Before compiling a list of
children, the compiler admits its full width against the remaining node
limit. An oversized list fails before its configurations or expressions
are evaluated. Each parent is admitted before its children. The compiler
borrows programmatic IDs and owns IDs from transient documents.
`InstanceId` is unique across
the complete tree; one `PluginId` may appear at several leaves. Groups own
enabled state and exact Local, event, and Portable isolation declarations for
their descendants. Each lane accepts a fresh contract key string or
`{ key = "contract.key", label = "shared-label" }`. Fresh and named entries
share one uniqueness check per group. The same key may appear in different
lanes and at most once within each lane. Contract keys and labels obey the
identifier bound. Each group's declaration must fit
`maximum_isolation_bindings` (16,384 by default) before registering its
keys. The same bound applies to the final tree including disabled groups.
Patches may shrink an intermediate excess. The final check skips the
tree walk when no group declared any keys. After patches, only enabled
branches contribute executable leaves. The full tree remains available for
inspection and identity. Compiled leaves and target
snapshots share immutable lane storage; fanout does not duplicate every key and
label string per descendant.

Named labels share only inside one Profile activation. Its opaque namespace is
the Runtime identity plus the owning wrapper FiberId and generation. Reload
preserves that namespace; another controlled or static wrapper has another
namespace. Configuration never supplies or persists this identity.

A patch either appends nodes to a group, replaces a leaf's entire config,
changes enabled state with group cascading, or replaces a group's complete
isolation declaration. A target must already exist when the patch begins.
Resolve it before evaluating expressions, retaining replacement configuration
or compiling appended children. The compiler uses its ID table to locate the
target by sibling position through its parents. Positions survive appends
and the table is discarded after compilation. Target absence and kind
mismatch reject the candidate.
There is no remove, move, ID/plugin/source replacement, generic node replace,
deep merge, or missing-target skip.

TOML configuration accepts only the JSON-compatible subset and rejects datetime
values. `config_json` supplies one literal JSON string when nulls or exact
JSON numbers cannot be represented by TOML. It is parsed without expression
evaluation, bounded before parsing and then checked against the same JSON depth
and aggregate limits. `config`, `config_json` and `config_rhai` are mutually
exclusive, as are literal `enabled` and `enabled_rhai`. Rhai computes only one complete config or
enabled value. Evaluation is bounded and pure: scripts can read the frozen
`paths`, `platform`, and `defines` values, but receive no Context, service,
environment, filesystem, network, or process access. Operation, expression,
and function-call depths plus string, array, and map sizes are pinned to
Profile limits. The operation ceiling is shared by every expression in one
rebuild rather than resetting for each program step. Compiler diagnostics never
include scripts or configuration values.

The final tree admits `maximum_config_bytes` of encoded configuration. During
ordered compilation, retained leaf and staged patch configurations together
admit at most twice that budget. Replacing a configuration returns its previous
charge from its measured size. The final limit uses the accumulated size of the current leaf
configurations, including disabled leaves. A single expression result may be materialized before admission, bounded
by the per-value and Rhai limits. The compiler admits a value against the
smaller of its own limit and the remaining working allowance. It uses the
[common compact JSON bytes](../contract/README.md) for fixed encodings,
including an empty defines map. For dynamic values the compiler measures any
required byte charge during structural validation. When computing a source
identity for a flat entry, it charges the bytes produced for the digest.
The outer defines object counts its braces, commas, key strings and colons
alongside the lengths of its validated values.
Patches may shrink an intermediate tree above the final budget within this working
allowance. Programs exceeding that allowance reject before later patches, even if
those patches would eventually shrink the tree. This bounds retained expansion
independently of the number of nodes. Source and expression-engine limits remain
separate from configuration-byte accounting.

## Preflight and convergence

Every startup or reload rereads immutable sources and rebuilds the candidate
from an empty tree. One synchronous preparation resolves a complete input and
moves its captured source observations into the watch plan. The Host schedules
it before activation and the controller schedules it once per reload. The
controller holds the current input by shared reference during an attempt and
replaces it only after accepting the successor. Parse, source bounds, expression evaluation, identity and
patch checks, factory resolution, context/isolation derivation, and watcher
capture complete before retiring or applying child Fibers. Position preflight
checks every fresh and named Local/event marker through the nominal resolver before
any factory preparation; this lookup allocates no isolation and executes no plugin.
For each new leaf the parent reserves and selects its direct-child position
together. Surviving leaves reuse their exact positions. Preflight retains only
bounded composition metadata, without execution admission. Equality and restart checks
therefore reserve no duplicate Fibers. Replayable convergence prepares and
joins each leaf through the Runtime's Execution preparation facility, including
rollback. Synchronous factories do not occupy async executor workers. It
applies only the next changed or new leaf after prior capacity has been released;
rollback does the same for the retired members. This keeps reload possible at the exact
Runtime Fiber ceiling instead of requiring a shadow copy of either graph. A
prepared leaf may commit as Pending when its declared dependencies are absent.
Controlled startup uses the same ordered per-leaf preparation path as reload;
it does not reserve preparation proofs for a second complete graph. Static
generation plans retain their separately documented all-required admission.

Equal healthy trees return `Unchanged` without advancing graph revision. Degraded
state never suppresses a same-content retry. A changed `RestartRequired` leaf in the committed source program
publishes the candidate source digest and `RestartRequired` status without
changing the observed graph. Replayable changes converge in the existing Meta
graph. Ordinary source/configuration reload retains successful leaves and
continues in source order after a leaf preparation or activation failure. It
accepts the candidate target and returns `Partial` with degraded observation;
reloading the same content retries failed or absent leaves, including
`RestartRequired` leaves. Restart decisions compare the accepted source target;
the usable observed subset is only the compensation target. Product bootstraps
decide which explicit security, control and persistence owners must be Active
before admitting Agent work. Profile itself does not turn an optional leaf
failure into whole-tree rollback.

Composition-owner input replacement retains exact compensation: failure retires
candidate generations and reconstructs the prior usable membership using the old
resolver, bindings and configuration. The rollback snapshot captures its
watch plan alongside the desired target and the still-usable members. After a partial reload, absent or failed
leaves are not compensation targets; successful compensation preserves the prior
desired target and diagnostic, deriving degraded health from current membership
even if lifecycle observation has not yet caught up. A same-content reload
checks current member health before taking the unchanged shortcut.
Reconstruction creates new Fibers for retired members; their private in-memory
state is not restored. Plugins own any required durable state. Retiring first
keeps replacement possible at the existing Fiber and supply capacity.
Failed compensation publishes `Degraded` with the
observed graph and remains retryable. During convergence the command owns
the changing membership until publication or compensation. Readers and
source-watch policy updates retain the last complete observation. Neither
the removal of an old child nor the insertion of a new one publishes an
intermediate graph.

Each group's effective binding map is computed once per rebuild by overlaying
its delta on its parent's map. Descendant leaves and target snapshots share that
immutable map; empty deltas reuse the parent map. Fresh allocation keys contain the namespace, group
InstanceId, lane and contract key; named keys contain the namespace, lane,
contract key and label. The resolver maps nominal Local/event keys through its
frozen catalog, while Profile owns allocation and inheritance. Current,
candidate and compensation targets keep their exact allocations alive; weak
lookup entries are pruned during binding, with no historical allocation owner.
A static generation uses a temporary allocation table while binding and
retains no namespace for reload.

Leaf retention compares InstanceId, FactoryIdentity, UpdateMode, evaluated
configuration and effective bindings. Group moves alone do not require a new
generation. A leaf's actual stable ChildPosition survives rebuild, including
members left by failed compensation; pure reorder only
publishes the new position ranks. Convergence retires changed/removed leaves in
reverse old order, publishes the candidate order, then prepares and applies new
members in new order. An interrupted replacement leaves the surviving children
in the last published order, including children beyond a failed activation.
Compensation removes failed candidate members, restores old bindings and
order, and reconstructs only members this attempt retired. A retained
member may still participate in ordinary Meta dependency convergence. There is
no prefix/suffix fallback or cross-registry atomicity claim.

## Input replacement

`ProfileInput` retains one immutable resolver, source program and compiler
environment. `ProfileBootstrap::updater` grants its composition owner a separate
`ProfileUpdateHandle`; the published `ProfileControl` does not grant that
authority. A frozen Host can prepare another input without mutating its catalog.
Replacement preserves the existing Runtime, Context, namespace and limits. The
old resolver must validate that every registered Local/event name retains its
nominal marker; resolvers that cannot establish this reject replacement.

`ProfileInput::preflight_linked` lets product bootstraps reject linked argument
and configuration errors before opening their native staging owner. It checks
the complete program and its final limits before visiting enabled leaves in
order. It resolves every non-deferred identity and prepares only linked leaves
selected by the caller's instance/plugin predicate. This check borrows entries
and frozen factory registrations without constructing an activation candidate
or computing its source digest. A resolver can also supply an owned registration.
Activation retains its own resolved factories for the generation.
The native root counts toward the file limit and stays on the include stack
throughout preflight. Only included files can recur outside an active cycle,
so only those need fingerprints for source agreement. Compiled candidates
retain fingerprints for all native sources, including the root.
Ordinary optional leaf preparation belongs to Profile convergence, where its failure remains local.
Preflight contains preparation
and prepared-state destruction panics on unwind targets. With `panic=abort`
(including the browser WASM build), a panic terminates the process or Worker.
It leaves unresolved/native factories to
the complete preflight after staging and provides no Runtime activation proof.

Manual reload, source notifications and input submissions share one owned
command worker, with one executing command and at most one queued command.
Submission returns a ticket; dropping a ticket never cancels admitted work.
Retirement closes admission, lets the executing command finish convergence or
compensation and rejects pending commands. Profile effect cleanup joins all
background tasks and reports a failed task; a panicked command worker closes
its queue, settling outstanding tickets as Stopped. Input revision is
independent of completed graph revision and advances on accepted `Applied` or
`Unchanged` input replacement. A stale expected revision returns `InputConflict`;
an incompatible input returns `IncompatibleInput`. A full queue returns `Busy`
without mutation, including manual reload; source
notification retries use the normal capped backoff. Restart-required and failed attempts retain
the previous complete input, including its resolver for compensation.
An owner replacement requiring restart publishes `RestartRequired` while keeping
the committed target and watch plan. Reloading that unchanged input preserves the
indication; an accepted replacement or a changed committed tree supersedes it.
Successful compensation preserves an outstanding owner restart indication. Failed
compensation publishes `Degraded` while retaining that indication for recovery;
repairing the old committed tree does not silently acknowledge the refused input.
Restart refusals and no-op reloads do not advance graph revision. Reverting a
file-based restart candidate to the converged tree clears its indication without
reapplying Fibers.
Scoped owners call `ProfileUpdateHandle::close` before disposing their child tree.
This closes input and reload admission and joins initial activation and worker
installation as well as any executing command. Startup cannot reopen closed admission.
Whole-Runtime owners call synchronous `close_admission` before Runtime shutdown;
Meta's waiter deadline then includes any executing command, and the Profile effect
owns its final joins. The command worker releases executable inputs after its
admitted command settles, without waiting for child cleanup to reach the parent's
deferred effect. The product's `ScopedProfile` uses the first path and
`RunningHost` uses the second.
Stopped control handles retain bounded local status and redacted tree snapshots, releasing
their resolver and executable targets. A long-lived observation handle therefore
does not postpone native factory finalization after its owning tree retires.

## Static generations

`ProfileGenerationPlan` is the opaque, one-shot path for mounting one compiled
Profile candidate below a caller-owned Context without installing Profile
control or source watching. The plan shares the immutable compiled candidate
and borrows the caller's `ProfileResolver` to resolve every enabled plugin
and nominal marker before Runtime mutation. No resolver is retained for activation. One preparation job visits the leaves in source
order and prepares their wrapper last. Each proof belongs to the supplied
Context's Runtime. Only a complete set can create the ordinary wrapper Fiber.
The plan derives the same group isolation as a controlled Profile and mounts
the prepared leaves in order below the fresh wrapper Context. Its new positions
already have source order. Only a controlled Profile builds a reload index or
retains target status. Preparation failure releases every admitted proof
without wrapper mutation. The method returns the wrapper handle only when every
leaf is Active; activation failure, a Pending leaf, or cooperative cancellation
disposes the wrapper and joins child rollback before returning failure.
The job checks cancellation between leaves. Cancellation that intersects an
in-flight blocking preparation waits for its exit and release of every proof
before the method returns.

A plan exposes only its source digest and required source paths. It does not
expose resolved factories, bound Contexts, or the resolver and does not turn the
resolver into a Runtime catalog service. Source changes never mutate a mounted
static generation: a product compiles and activates a new plan, then decides
when its own consumers may observe that generation. The wrapper factory rejects
Meta reconfiguration so it cannot activate again as an empty generation.

## Watching and control

`ProfileStatus::revision` versions the complete observation, including watcher,
diagnostic, lifecycle and last completed attempt changes. Equal observations do
not advance it. `ProfileSnapshot::revision` remains the independent graph
revision; neither revision implies an atomic desired/observed graph.
The command worker alone publishes `last_attempt`, with a sequential identity,
manual/watcher/input-replacement origin, closed outcome and typed primary and
compensation failure kinds. Meta capacity/payload/busy errors retain the Capacity category; closed Runtime or disposed Context errors retain Stopped rather than Bind. It records dequeued input conflicts and preflight
failures as well as convergence outcomes. Admission-only Busy/Stopped errors,
polling and an in-progress command do not replace the last completed attempt.
An input replacement that rolls back restores the previous input's watch plan.
Local diagnostics retain bounded plugin preparation and activation errors with
their instance identity. Plugin authors own redaction of secrets in their error
messages. Remote presentation maps only closed categories and never forwards
these strings or dependency identities.

The Profile Fiber watches the root and every transitive include. Change signals
use a serialized single-flight worker with a dirty bit, so a signal arriving
during reload causes one subsequent rebuild. A candidate watch plan is fully
established before mutation and replaces the old plan only after commit.
If the command queue is full, the automatic worker retains the dirty signal and
retries with capped backoff; it does not require another source event. Manual
reload continues to report `Busy` to its caller without admitting a command.
The native polling watcher establishes a coherent `(metadata, content_sha256)`
baseline from the exact opened source handles read during compilation, performs
one bounded metadata pass over the shared watch plan at its short interval,
and rereads and hashes source bytes when metadata differs or after a watcher
fault. On Unix the metadata includes file identity so an atomic replacement
preserving length and modification time still triggers the content check. Watcher read failures publish bounded redacted status
and retry only while the probed watch plan is still current. Any reload failure
before Runtime mutation publishes its bounded diagnostic and automatically
retries the unchanged failing source with capped backoff; manual reload remains
immediate. After candidate activation fails but rollback succeeds, the watcher
tracks the candidate source snapshot and does not reapply it until a watched
source changes or manual reload is requested.

The Fiber supplies typed Local `ProfileControl` with `reload`, `status`,
redacted tree `snapshot`, and last-value `subscribe`. Status bounds diagnostics
and source paths; Profile never serializes configuration or Rhai source into
diagnostics. Plugin-supplied error text is intended for the local operator.
Observed child state is a Profile-owned lifecycle category: `Failed` deliberately
does not carry the Runtime/plugin failure string, while `Pending` retains only
Meta's already-bounded dependency report.
Repeated status reads share the last published instance list while the Profile
has no changed members. A synchronous read after invalidation refreshes the
observed children. The child watches remain authoritative for subscribers.
The controller installs child watch receivers synchronously and refreshes the
current snapshots before awaiting them, so a transition between graph capture
and task polling cannot be lost. Subscriptions stay installed across child
state changes and are rebuilt only when graph membership changes. Every diagnostic source, including settled
child failure and watcher failure, passes through the configured retained-byte
bound.
Frozen `defines` visible to Rhai use the exact JSON subset of null, booleans,
strings, arrays, objects, and signed 64-bit integers. Floating-point numbers,
negative zero, exponent-form numbers, and integers outside `i64` are rejected
before expression evaluation; conversion never substitutes Rhai `()`.
Cross-process sockets, signals, CLI control, and native artifact watching are
outside this contract.

`source_digest` is a tagged digest of the complete frozen program, selected
source identities and bytes, and every environment path/platform/define input;
it never depends on Rust `Debug` formatting. Because native path bytes and the
explicit platform value are inputs, the digest is a host-platform-scoped
identity and must not be used as a cross-platform cache key.

A linked declaration uses one tagged encoding, including its ID, body
and end marker. `ProfileFragment::hash_source` appends it to the caller's
SHA-256 state so catalogs can include multiple fragments in one pass.
`ProfileFragment::source_digest` computes a standalone identity over that
encoding in the fixed `rsi-meta-profile-source-v1` domain, with absent paths,
`fragment-identity` platform and empty defines. Both operations accept
references to earlier declarations without evaluating expressions, resolving
patch targets or preparing plugins. The complete program still owns preflight.

For native authoring, `ProfileCompiler::preview_file_edit` compiles replacement
bytes for the selected root file without writing it. The existing regular-file
reader still verifies that root's identity; includes retain their own source
bytes and ordinary path, depth and aggregate bounds. Linked fragments and launch
patches keep their original order. The prospective source digest is identical to
a normal compile after those exact bytes are written at that source, provided
all other sources and the environment are unchanged. Memory and bundle programs
have no writable root and are rejected by this entry point. Preview does not
prepare factories or confer write authority. Product authoring owns source
selection, optimistic conflict checks, cooperative locks and atomic publication.

Compiled candidates expose the same redacted tree shape as Profile control, with
revision zero to distinguish pure compilation from observed Runtime revisions.
Candidate comparison reports added/removed nodes and changed kind, plugin,
parent, sibling order, enabled state, configuration or isolation. It compares
typed values in-process and emits only aspect names, never configurations or
expression text. Changes are ordered by stable node ID and bounded by the union
of the two already-bounded trees. Per-source fingerprints remain available for
an authoring owner to recheck the complete prospective include set before write;
reading those identities grants no write or activation authority.
