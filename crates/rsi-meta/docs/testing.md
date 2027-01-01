# rsi-meta testing

Tests exercise public `Runtime`, `Context`, `FiberHandle`, resolved factory,
effect, Local/Portable contract, typed event, scope, ABI, and native-loader seams. They assert
observable state and resource ownership, not private container shape. Failure,
cancellation, timeout, panic, saturation, and teardown are first-class paths.

The implementation proceeds in vertical red-green slices. A slice is complete
only when its closest public behavior test fails for the intended reason before
the code change, passes afterward, and its resource snapshot returns to the
expected baseline.

The [Host observation test](../../rsi-host/core/tests/observations.rs)
runs an in-memory Profile through public bootstrap and clean shutdown under
`cargo test -p rsi-host --features parity-counters --test observations`.
The probe covers acquisition attempts and Profile input work without changing
the Host composition identity. In-memory linked preflight resolves and prepares
a selected plugin without building a source identity. Empty defines and
fixed JSON literals need no serialization or length traversal. With mixed
literal entries, preflight and Runtime admission check shape and size
together with no serialization or separate length pass. Preview uses one
encoding for both admission and the source digest. Each Rhai define
that the compiler inspects contributes one structural verification.
The test publishes a Local supply without changing
its owner's lifecycle and checks that reading status takes no child locks
and leaves the subscriber asleep. The [paired contract](../../../fixtures/rsi/parity-bench/ceremony-spec.md)
defines what counts as one operation.

## Preparation and lifecycle

Execution tests also construct a Runtime with an explicit backend and poll its
operations outside an ambient Tokio context. Cover empty shutdown, transfer of
cleanup after dropping a waiter, owned preparation, and absolute deadlines. Run
the shared lifecycle cases in a real browser Worker before claiming browser
support; a successful target build alone does not establish lifecycle behavior.
The [browser probe](../../../fixtures/rsi-meta/browser-probe/README.md) owns the
locked Chromium/Firefox Worker, Profile bundle, and fatal-trap harness. Its CI
job is required independently of native conformance.

Evidence covers:

- bounded, Runtime-bound, single-use preparation with no Context or dependency
  access;
- every attempt preparing from the retained desired configuration rather than
  the preceding attempt's normalized output, with a single allocation and
  byte charge when the attempt accepts the desired value unchanged;
- package-only configuration parsing preserving exact decimal JSON text, so
  workspace feature unification cannot change convergence semantics;
- per-attempt injection derived together with that attempt's normalized
  configuration;
- immutable resolver-owned identity and independent Fiber-lifetime identity
  accounting, with no executable identity callback;
- a single byte reservation for the bounded input and its maximum attempt,
  independent release of its shares after replacement and disposal, and no
  retained byte or edge reservation on input rejection;
- opaque prepared state transferred once into activation, wrong-type take
  preserving it, trusted state-byte admission, redacted diagnostics, and
  contained destruction on rejection, replacement, cancellation, and disposal;
- activation future construction, polling, normal and cancellation-time future
  destruction, and recursive panic-payload destruction all remaining inside one
  private driver while setup authority stays live;
- Pending for the resolved attempt on missing actual supply, without
  reopening the Fiber state or calling activation;
- Active supply appearance causing one activation;
- stale desired revision or changed `SupplyId` fencing a blocked Loading
  attempt, resolution and Loading installation sharing one registry and
  Fiber acquisition, prior reconfiguration or disposal fencing installation,
  joining rollback, rerunning preparation, and activating only the new plan;
- preparation error or panic retaining no Context, effects, listeners, supply,
  attempt, or topology resource;
- mutual missing requirements reporting missing values without a fabricated
  dependency cycle;
- binding a sibling set with one live parent lookup and one order guard,
  preserving previously selected positions across reloads and returning
  all unused capacity on a failed batch. The counter build distinguishes
  live owner and position checks, rejected selections, input limits and
  actual reservations;
- preselected child admission taking the parent guard without reacquiring
  the order registry. A rejected second claim cannot release the occupant.
  Disposal permits reuse, while a stale parent cannot install a child or
  retain preparation resources;
- coalesced intents, exact completion and rerun ordering, nested transition-slot
  yield, bounded independent concurrency, one scheduler worker, and disjoint
  FIFO ready/active/rerun frontiers under mass active re-requests, including a
  rerun that cannot overtake an already-ready Fiber and an internal refresh that
  waits for the sole preparation slot without turning transient pressure into a
  terminal Fiber failure;
- fail-fast concurrent reconfiguration, generation-fenced stale Contexts, and
  atomic replacement of desired value, prepared attempt, and requirement
  watchers;
- reconfiguration preparation failure preserving the old desired revision and
  Active generation, plus exact accounting for old/new desired and attempt
  allocations through coexistence;
- caller timeout and dropped waiters leaving admitted apply, reconfiguration,
  rollback, disposal, and shutdown joinable;
- generation capability drain yielding bounded reconciliation capacity while
  an admitted call remains in flight.

Dense-graph and lifecycle probes use deterministic gates rather than sleeps.
Deadline probes use the explicit manual Execution clock in test support. They
advance Runtime time only after the relevant activation, preparation or cleanup
gate is reached; real Tokio time bounds watchdogs. A paused Tokio clock can
auto-advance while native blocking preparation is still queued and must not turn
a short deadline into a scheduler-speed test.
Revision-watch tests cover lifecycle changes without a registry mutation,
coalescing for slow readers, terminal/shutdown invalidation, and receiver
closure without retaining Runtime ownership. Failed activation is retried when
an exact dependency binding changes, not on unrelated supply activity.
Their elapsed times, scaling ratios, and snapshot latency are report-only;
conformance does not turn host scheduling noise into a correctness failure.
Every terminal disposal path settles already registered reconciliation tickets,
including a caught late panic. Exercise the public apply future through a
completed transition and verify that collecting its acknowledgement needs
no lock or further snapshot. Check that an initially unresolved child
publishes its bounded reasons and notifies its composing owner without
claiming a worker slot. Its first ready transition joins the FIFO when the
provider publishes. Exercise a registration during provider setup as well
as one before the provider exists.

## Effects and Local/Portable supply

An isolated counter test checks that a setup append takes the record lock
once and that a dynamic begin checks generation ownership in one visit.
Both undo actions must run in reverse order with no effects left charged.

Wrapper-first tests reproduce reentrant unload during setup: unload observes the
SettingUp record, waits for setup or failure, and runs every registered undo
exactly once in reverse order. Setup error, panic, dropped open transaction,
explicit abort, explicit effect disposal, and owner unload converge on the same
cleanup record. Cleanup panic-payload destructor tests prove that hostile
payloads remain bounded and do not skip later sibling undos. Begin and commit
after Unloading are rejected; the original
owner of an already-open setup may still defer its exact undo before closing,
but a closed or stale transaction cannot mutate a later generation.

The isolated disposal test compares publication with and without a Local
supply after the last setup operation. Publishing a supply with no waiting
consumer needs no extra registry acquisition. Each additional committed
cleanup transferred into retirement needs just its own record guard, with
no return to the registry or generation.

Dynamic supply tests cover:

- Loading slot occupation and duplicate rejection;
- immediate reuse of effect capacity after an Active duplicate, with no
  cleanup driver for an unpublished supply;
- Local supply handles borrowing the static contract key through cloning
  and withdrawal, nominal requirements distinguishing markers with the same
  key and unsized service type, preserving their inspection order and
  keeping an escaped activation plan pinned to its selected objects;
- Local provider self-lookup during Loading while external lookup and hard
  dependency resolution remain unavailable;
- activation failure withdrawing the internal supply without ever binding a
  consumer;
- Active add waking a Pending consumer;
- Local withdrawal removing lookup visibility, converging exact hard
  dependents, and dropping Runtime ownership without waiting for an escaped
  `Arc`;
- Portable withdrawal keeping existing holders callable through dependent
  cleanup, then closing admission and draining calls before endpoint drop;
- same-generation withdraw/re-provide minting a new lane-specific supply ID,
  rejecting the old handle, and replaying hard consumers;
- optional Local lookup creating no watcher or replay edge and Portable
  optional discovery being absent;
- optional Local subscribers waking on publication, replacement and
  withdrawal, ignoring Loading rollbacks and unrelated slots, coalescing
  changes and releasing the Runtime independently of their lifetime;
- isolation changes notifying only the complete matching slot;
- owner failure, resource saturation, notification races, and final zero
  service/call/effect resources.

`caller_effect` tests register a product contribution from a provider callback
and prove it follows caller disposal, caller reconfiguration, cancellation,
provider retirement, and stale-generation rejection.

## Messages and capabilities

Call tests use both streaming `open` and exact-unary `invoke`. They cover nested
transferred capabilities, clone/drop sharing of one accounted entry, foreign
Runtime possession, stale owned handles, generation retirement, unique-entry
limits, and queued-reference limits. Safe Rust has no raw-token or import
interface. Native ABI tests exercise their independent hostile `CapId`
boundary separately.

The isolated [service observation](../core/tests/service_observations.rs)
checks admission for distinct participants, then reconfigures the caller
while a completed response still occupies the inbox. Revoking old handles
precedes releasing the generation. Consuming the terminal releases the last
call charge and lets the replacement activate.

Nested Portable service tests distinguish the current, immediate-parent, and root
lineage call identities. The activation plan exposes the nonzero root seed; the
first service callback has a distinct current ID and no parent. Re-entering an
earlier provider must retain the activation seed while each nested hop reports
its exact immediate `parent_call_id`. Counter exhaustion must fail before
plugin activation entry.

Unary evidence requires one request, one response, and clean EOF. Zero
responses, extra responses, error or panic after one response, absent terminal,
cancellation, and timeout are all failures. Streaming evidence covers
bidirectional backpressure, finish semantics, caller and provider cancellation,
late losing sends, endpoint-future panic and blocking Drop, and opening without
an ambient Tokio context.

Channel position, byte, and capability admission are tested as one transaction
at exact per-message, channel, Runtime, and pending-sender saturation. A
budget-blocked sender must not occupy its destination channel or block a later
fitting message. Mixed-size tests prove bounded bypass remains work-conserving
and starvation-free. Deterministic structural tests populate the default
65,536 pending-sender scale, prove that one channel exposes only the constant
65-entry scheduler window, prove a fitting registration remains visible when
that window is full of nonfitting candidates, and prove mass cancellation of
unchanged nonfitting candidates performs no scheduler scan. Receiving,
dropping, terminal observation, cancellation, and shutdown each release
retained Messages, waiters, and handles exactly once.

## Typed Local events

Loading-listener rollback is exercised through cancelled activation and exact
capacity reuse. Registration, once claiming, explicit disposal, rollback, and
unload use the same owner token.

Visibility tests cover exact event TypeId and Local isolation, append/prepend
ordering, exact disposal, capacity rejection/reuse, and a dormant-listener
last-owner regression. Sixty-four concurrent dispatches prove once is claimed
globally exactly once. A panicking listener destructor proves registry
membership and capacity are released, bounded cleanup evidence is retained,
and the Runtime terminalizes.

Marker-level behavior proves Emit ordering, Parallel all-settled aggregate
errors with a 64-callback polling ceiling, slot reuse while an earlier callback
is still pending, and error ordering independent of completion order; Serial asynchronous first-break,
Bail synchronous first-break, and Waterfall typed continuation
replacement/veto. Synchronous and asynchronous listener panics prove the same
documented ordinary safe-Rust propagation rather than an implicit Runtime
containment boundary. Cancelling a saturated Parallel dispatch proves once
listeners outside its polling window remain eligible for a later dispatch.
A captured but unpolled dispatch skips a once listener disposed or retired
before polling. Compare with an ordinary listener in the same snapshot.
Setup registration needs no separate Fiber lookup to obtain an executor.
For Active owners, a rejected single cleanup leaves its wrapper capacity
immediately available to the next operation. Observe one label limit and
one reservation per generation and Runtime for both the wrapper and entry.
Dropping an explicitly disposed registration does not reacquire its lock.
Clone counters prove that asynchronous broadcasts and queries do not copy their
input. Non-Clone inputs and suspended callbacks prove borrowing across `await`,
snapshot retention after listener disposal, and input release on cancellation.
Compile-time use proves callers cannot select a different mode or pass an
untyped JSON payload. The public API exposes no Runtime-owned callback deadline,
cancellation token, call identity, or dispatch handle.

## Scoped contributions

`rsi-meta-scope` tests its public API independently and through a real
Context/Fiber:

- one eager global layer, lazy exact-scope layers, non-creating reads, and
  aggregate reclamation only when every table is empty, including exact-cell
  reclamation after a lazy layer factory panic and exact-scope capacity
  rejection/reuse when reclamation itself fails, plus fail-closed version
  exhaustion without ABA wrap;
- root-local opaque keys, explicit ancestry-depth validation at construction
  and topology mutation, explicit `ScopedContext`,
  nearest-first parent chains, duplicate bind, self-cycle and ancestor-cycle
  rejection, iterative deepest-key destruction on a 64 KiB stack, and proof
  that the root retains no dropped key or unreachable parent-chain nodes;
- unique binding authority and atomic old-or-new parent snapshots during
  rebind, with no implicit registry notification;
- deterministic structural and operation-count probes proving that append-only
  leaf attachment performs constant ancestor work, a closing cycle is still
  traversed and rejected, exact layer lookup performs no ancestor walk, and
  explicit effective-layer resolution visits the bounded chain once;
- global then farthest-to-nearest named shadowing, stable unrelated insertion
  order, cloning only final visible effective values, caller-owned duplicate
  diagnostics, and independent equal anonymous values;
- owned snapshots that do not hold store locks across caller code;
- mutation visible before notification, first-notify failure causing exact undo
  then compensating notification, both-failure evidence, and removal-notify
  failure without resurrection, plus action error or panic after insertion
  retaining and running the exact undo;
- panicking scope callbacks and panic-payload destructors contained as bounded
  evidence, including recursively panicking payloads and change-future
  poll/destruction failures and cancellation while Pending, while exact undo,
  reclamation, compensation, and resource release still complete;
- effect ownership derived from the same scoped Context, idempotent disposal,
  activation rollback, and concurrent add/remove/read without callbacks under
  locks.

Product-specific validation, filtering, sorting, schema, and observer behavior
remain in product tests; the scope crate does not invent generic policy tests.

## Profile composition

`rsi-meta-profile` tests the ordered linked/file/include/launch program, strict
JSON-compatible TOML, pure frozen Rhai environment, global identities, patch
operation whitelist, missing targets before evaluating patch values, follow-up
edits to appended subtrees, early rejection of oversized groups and appends,
source depth/count/byte bounds, one rebuild-wide Rhai
operation budget, and redacted diagnostics. A frozen resolver counts nominal
lookups across sibling plugins, nested subgroups and a return to the parent,
through activation and controlled reload. Sibling tests check distinct positions,
inherited capacity, copy-on-write isolation and rejection across parents and
Runtimes.
Control tests cross real Runtime Fibers for preflight before mutation and
[ordered per-leaf preparation](../profile/README.md),
Pending acceptance, healthy equality, restart-required publication,
apply/rollback/degraded recovery, same-source degraded retry, exact required
source watching, watcher fault/recovery, subscriptions, and bounded shutdown.
One disposal gate holds a replayable attempt between membership mutations and
proves status reads, subscriptions, and a concurrent watched-source fault retain
the last complete observed graph until that attempt reaches a publication
boundary.
Host tests additionally prove frozen catalog/marker ownership, launch-patch
order, group isolation mapping, direct single Profile bootstrap, and startup
rollback.

## Native ABI and loader

ABI unit tests compile the C11 header and C++17 inclusion seam, validate fixed
layout and version direction, and cover null/zero combinations, arithmetic
overflow, mandatory pointers, malformed Messages, capability token issuer,
slot, epoch, kind and rights, operation state, output token ownership, and panic
containment. Every success and rejection path asserts one-shot release exactly
once.

Native-loader evidence crosses a real dynamic-library boundary on the executing host.
The happy fixture performs preparation, Portable dynamic provide, one complete
bidirectional callback, nested capability use, effect defer/commit, activation
rollback, unload, and destruction. A v2-only artifact is rejected because no
fallback symbol exists.
Normal ABI functionality uses the catalog's default callback deadline, including
module initialization. Short deadlines belong to explicit timeout scenarios;
library mapping and host scheduling are not ABI performance assertions.

Complete Loader evidence requires hostile fixtures for partial entry and create
ownership, malformed bytes/capability arrays, stale and foreign tokens, double
output release, callback-exit open-transaction autoabort, call-channel use after
return, provider/caller channel orientation, same-lineage same-instance reentry
across a different port returning `REENTRANT` before serialization, unrelated
contention returning `BUSY`, unregister/call races, and timeout retention until
foreign return. Completion also requires public callback, instance, module,
staging, cache, capability, effect, destruction, and Runtime resource snapshots
to reach zero only after actual teardown.
Emergency native gate watchdogs start their deadline only after the foreign
callback or destructor writes its entry marker. Fixture compilation and setup
must not consume that deadline or make an emergency release look like normal
callback completion. Dropping the test owner still releases the gate on failure.
Linux catalog identity tests hold the callback only while its entry marker
exists. Source replacement tests stage both versions before loading. Once both
loads are admitted, they rename the replacement atomically and release the callback.
Callback-count assertions begin only after setup callbacks have quiesced. A
published capability or completed application waiter does not prove that the
foreign worker has released its callback reservation.
Likewise, zero staging bytes does not prove that the finalizer has released its
catalog lease. Cache reopening tests wait for actual ownership release within
the existing bound, retrying only `CacheLocked` and retaining all other failures.

Table unit evidence distinguishes a duplicate release in the still-current
consumed epoch (`PROTOCOL_ERROR`) from an old token after slot reuse (`STALE`),
and uses deterministic allocator probes to prevent quadratic monotonic growth.
Gate barriers cover both admission paused between poison observation and claim,
and callback return paused before completion/timeout publication.

Catalog tests retain existing real filesystem coverage: stable-copy hashing,
same-digest contention, one source mutation with correct rekeying, exact
source-rekey budget exhaustion, symlinks and special files, cache and
staging quotas, durability failure, path replacement, pinned Unix directory
authority, Windows sharing behavior on Windows, bounded callback admission, and
reserved destruction/finalization lanes.

Native results apply only to the host that executed them. Linux evidence does
not establish native Windows or macOS behavior.

## Model and stress evidence

Small ownership state machines model effect setup/abort/unload, supply
admission/withdrawal, and slot-plus-epoch capability reuse. Model tests assert
one cleanup claimant, no admission after closure, no ABA acceptance, and no
resource release before foreign callback exit.

High-contention tests repeat concurrent provide/withdraw/open, effect
commit/abort/unload, event once/remove/dispatch, scope add/remove/rebind, and
shutdown admission. They use barriers, channels, and paused time rather than
fixed timing assumptions. Sanitizer or Miri evidence is additive and never
substitutes for the real dynamic-library suite.

## Standard validation

For the complete foundation cutover, run from the repository root:

```sh
cargo xtask rsi-meta conformance
cargo xtask verify-docs
RUSTDOCFLAGS="-D warnings" cargo doc --locked --workspace --lib --no-deps
cargo test --locked --workspace --doc
```

`cargo xtask rsi-meta conformance` owns the contract, Execution, core, scope, Profile,
native ABI, native-loader, and
standalone-fixture sequence so local and CI evidence cannot silently diverge.
After its root package checks have materialized the shared locked dependencies,
it loads each standalone manifest with locked offline metadata. It then runs
offline lint, test, release build, and release probe operations as applicable.
The echo fixture's unit test exercises its v3 table header; its Linux release
artifact must export only `rsi_meta_plugin_entry_v3`. The ABI package tests own
C11/C++17 compilation of the maintained public header. Repository CI
additionally runs independent rsi-ai, rsi-agent, repository-tool,
documentation, dependency-audit, and Windows rsi-meta failure domains; the
native conformance command remains the CI authority that enumerates native
Meta packages and fixtures. CI runs the full native suite on Linux and macOS, while
the Windows job exercises rsi-meta conformance only.

The final implementation report lists every command actually exercised,
including iteration/stress counts and target triple, and records native Windows
and macOS as unexecuted when those hosts were unavailable.
