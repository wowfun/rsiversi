# rsi-meta

The public composition seam is `Runtime -> Context -> FiberHandle`. The crate
contains no unsafe code.

`RegistrationOrderRevision::capture` borrows the selected positions and returns
a revision for cache reuse and temporary ranks for sorting this capture.
Within one capture, ranks compare composition position and then owner-local
registration sequence. `RegistrationRank::compare_position` compares only the
composition position, allowing a product with stable contribution identities
to supply its own final tie-break. Neither comparison key grants authority or
serves as an identity.

`RegistrationSnapshot` serves registrars that select all admitting entries in
declaration order. The registrar owns entries and clears its cached snapshot
on membership changes. Capture checks admission, preserves the same shared
slice through unrelated reorders, and releases temporary ranks before dispatch.

## Runtime

`Runtime::new` validates one policy grouped into topology, payload, execution,
and deadline limits. Accepted values are safe for every downstream channel,
semaphore, counter, JSON traversal, and deadline. `resource_snapshot` reports
logical retained ownership, high-water marks, and rejected reservations.
It excludes allocator overhead and process RSS.

Each registered Fiber has at most one cleanup in progress. Cleanup usage
reports the current and peak runs against the Fiber limit, with zero
independent rejections. The scheduler joins these runs before shutdown
can complete.

`Runtime::with_execution` receives the execution dependency before any Fiber is
created. Every transition, deadline, rollback, cleanup and empty-Runtime shutdown
uses that dependency. Native `Runtime::new` and `Default` are conveniences that
capture the current Tokio handle and require an entered runtime. The embedding
executor must outlive `Runtime::shutdown`; an execution handle does not keep a
stopped platform alive. Once constructed, calls and ownership transfer do not
require an ambient Tokio context. Dropping a task waiter does not cancel its job.

Browser execution runs in a Worker. Synchronous preparation must be bounded and
cannot be preempted; its absolute deadline is checked before publication. A WASM
trap is a Worker failure, not successful Rust cleanup or clean Runtime shutdown.

`Runtime::snapshot` captures bounded registry membership under the Runtime
lock, releases it, and then observes individual Fibers. It is an operational
snapshot, not one global linearizable image. `Runtime::shutdown` is the
deterministic quiescence boundary.

## Context

A cloned `Context` retains its Runtime, owner generation, lane-specific
isolation maps, and Portable call trace. Builders consume the selected value
and share unchanged isolation maps. A lane allocates its map at the first
selection. Repeating a selection leaves it shared. Changing one lane copies
only that lane when another Context retains it. A closed Runtime refuses
selection before inspecting the key. A new entry consumes one slot and the
bytes for its key and isolation ID. Replacement keeps that charge. Product scope and settings use explicit wrappers or Local
contracts above core; Context has no generic extension store or JSON intercept
map.

`Context::apply` accepts only a resolver-produced `ResolvedFactory` and inserts
one child Fiber. Executable `PluginFactory` code does not report its own
identity or update policy. Application preparation is
Runtime-bound, fail-fast, and capacity-reserved. The factory's per-attempt
`prepare` step borrows the Fiber's bounded retained desired configuration
without a generation Context and returns one single-use `PreparedActivation`.
`Runtime::prepare` accepts an owned or shared configuration and keeps the
allocation for shared input. Runtime admission and the retained-byte charge
are the same for both. The attempt shares the desired configuration unless
the factory supplies a replacement. It owns exact requirements and at most one opaque safe-Rust
state value. The factory
declares the state's retained-byte charge; this is a trusted typed-Rust resource
contract, while configuration and requirement metadata are measured by core.
Configuration uses the [compact JSON contract](../contract/README.md).
Single-node values with fixed encodings require only the byte-limit check.
Other values yield their exact compact size during structural admission.
Byte overflow never hides a depth or node error.
Core conservatively holds that charge until the attempt retires, even after
activation takes the value, because the plugin may move it into
generation-owned state; there is no byte-exact early-release claim.
Every later attempt prepares again from the unchanged desired value, never from
the previous normalized result. Requirements are resolved into an
`ActivationPlan` containing exact injected capabilities and the single-use
state. Before plugin entry, core allocates a nonzero call-lineage seed, installs
it on the activation Context with the current Fiber as origin and no parent,
and exposes it as `ActivationPlan::lineage_call_id`. Exhaustion fails before
`activate` is called. A wrong-type state take fails without consuming the value.

## Fiber and effects

A Fiber is one independently converging plugin authority. Its observable states
are Pending, Loading, Active, Unloading, Failed, and Disposed. Missing actual
supplies keep it Pending. Stale desired revisions or changed supply identities
cancel and roll back Loading before a fresh attempt.

Reconfiguration stages and prepares its replacement before installing a new
desired revision or retiring the current Active generation. Old and replacement
desired/attempt ownership is charged while it coexists. A staging failure leaves
the installed revision, requirement watchers, and Active generation unchanged;
a successful install atomically replaces the desired value, pending attempt, and
watchers.

Every Loading attempt owns an `EffectTxn` whose wrapper is registered before
plugin code. This is the generation's sole transaction during setup. The
transaction and its first cleanup each fill the first slot of a nonzero
generation limit. Every transaction and cleanup still competes for Runtime
capacity. Later setup entries and all Active work also compete for the
remaining generation slots, including slots held by detached cleanups.

`defer` appends one labeled asynchronous undo, `commit` retains the resulting
LIFO effect group, and `abort` joins rollback. Dropping an open
transaction transfers abort to Runtime-owned work. Once unload begins, a new
transaction and commit fail. The setup owner of an already-open transaction
may still defer the exact undo it just acquired before abort, Drop, or the
failed commit closes that setup window. `InvocationContext::caller_effect`
exposes the same authority fenced to the exact caller generation.

`Context::provide` dynamically claims a service slot and returns a
`SupplyId`-fenced disposer. Loading occupies the slot but external lookup and
injection require Active. Listener and product registrations are immediately
visible because their undo is already owned. Supply withdrawal removes
visibility before dependent convergence and admitted-call drain.
`Context::provide_and_capture` atomically returns that disposer together with
the providing generation's own `Capability`: capability admission precedes
registry publication, so a failed capture never leaves a registered supply.
A dormant supply disposer keeps only a weak Runtime reference because its
generation effect record is already Runtime-owned. Starting disposal upgrades
that reference into task-lifetime ownership; dropping the final Runtime owner
instead drops the dormant cleanup and the registry state together, without an
ownership cycle.

## Message capabilities

`Message` contains opaque bytes and transferable `Capability` handles.
Minting accounts one unique capability entry. Cloning or transferring a Rust
handle shares that entry; it neither mints another authority nor registers
another generation-owned entry. Safe Rust exposes no raw token,
reconstruction, import operation, capability kind, or rights metadata; native
capability IDs belong to the independent ABI/Loader adapter. Retirement follows
the [holder and teardown ordering](../docs/subsystems/runtime-lifecycle.md#retirement-and-shutdown).
After revocation, the unique entry reservation remains charged until the final safe
handle or containing Message drops. This keeps retained stale handles inside
the same memory bound and means callers release their own capabilities before
expecting a clean Runtime shutdown.
`Capability::detach` is the adapter retention seam: it consumes the strong
holder Context, preserves the exact entry and charge, and keeps only a weak
snapshot of the original holder scope. `DetachedCapability::upgrade` can
reconstruct that same holder while Runtime exists; it cannot choose a new
Context or retain activation setup authority.
Sending admits the destination channel position, byte weight, and queued
references as one operation. A sender waiting for that transaction consumes a
separate bounded pending-send reservation and holds none of those three queue
resources. Waiters have keyed cancellation and a constant per-channel
candidate window; unchanged nonfitting work is not rescanned on registration
or cancellation. Handles retain their exact generation authority until the
final owner drops. Their `Debug` output contains only logical service/provider
facts.

`Capability::open` creates a bounded bidirectional call. The caller can send
Messages, finish requests, receive Messages, cancel, and observe one explicit
terminal. Providers receive a borrowed channel. `Capability::invoke` requires
one response followed by a clean terminal and rejects every other sequence.
A cloneable `CancellationObserver` can retain only the observation of that
exact call while an adapter temporarily transfers its caller half; it cannot
request cancellation or expose the underlying token.

One absolute call deadline covers admission, request and response backpressure,
provider execution, and terminal observation. Caller and provider generations
are revalidated after admission and before driver creation. Provider panic is
call-local; retiring a provider converges its dependents before closing existing
holder admission and waiting for calls already admitted.

Each Portable `InvocationContext` distinguishes its own `call_id`, the immediate
`parent_call_id`, and the activation seed `lineage_call_id` for the nested
service chain. A first call from the activation Context has a distinct
current ID and no parent. Provider Contexts propagate lineage and current-call
facts into subsequent calls; the lineage therefore survives re-entry without
ambient thread-local state.

## Typed Local events

Each `LocalEvent` marker fixes its safe-Rust value, error, and dispatch mode.
`Emit`, `Parallel`, `Serial`, `Bail`, and `Waterfall` therefore cannot be changed
at a call site. Registration is generation/effect-owned and returns an exact
`LocalEventHandle`; loading rollback, once claim, explicit disposal, and Fiber
retirement share its indexed removal transaction. Waterfall's nested
continuation semantics have a per-slot configured listener ceiling in addition
to the Runtime-wide listener ceiling; the configured value cannot exceed the
hard stack-safety bound of 256 listeners.

Dispatch snapshots the exact `(TypeId, LocalIsolationId)` slot and releases the
registry lock before direct callbacks. There are no string event keys, JSON
payloads, selectors, global bypass, Runtime callback tasks, common deadline, or
call identity. Parallel returns a caller-owned all-settled Future. It admits
callbacks in snapshot order with at most 64 unfinished callbacks, reuses a slot
as soon as any callback completes, and returns errors in snapshot order without
retaining successful results. The other modes preserve their declared ordering
and typed break behavior. Ordinary
snapshot bindings remain valid across concurrent disposal, while once is an
atomic global claim made as a callback enters Parallel's bounded polling
window. Listener membership is bounded, and listener destruction occurs
outside Runtime locks; a destructor panic is retained as cleanup evidence and
terminalizes the Runtime.

## Persistent operations

Apply, reconfiguration, reconciliation, disposal, and shutdown are
Runtime-owned after admission. Deadline or caller cancellation detaches a
waiter, not the operation. Disposal and shutdown callers join the same
persistent result. Cleanup reports retain a bounded prefix plus total and
truncation metadata and cannot be mutated into a contradictory state.

The complete ownership, visibility, scheduling, and shutdown laws are defined
in the product [architecture](../docs/architecture.md). Boundary validation is
defined in [security](../docs/security.md), and public behavioral evidence in
[testing](../docs/testing.md).
