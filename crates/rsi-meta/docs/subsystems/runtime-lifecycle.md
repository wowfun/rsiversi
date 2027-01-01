# Runtime lifecycle

## Context and ownership

Execution is an explicit bootstrap dependency, defined below core, for owned
tasks, preparation jobs and monotonic deadlines. Core does not select an executor
per Fiber or per caller. Platform adapters supply native Tokio or browser Worker
execution; neither adapter adds a composition graph. Native constructors may
capture an explicitly entered Tokio runtime as a convenience. Drop paths and an
empty Runtime retain the same execution authority as ordinary active Fibers.

The browser adapter accepts only trusted bounded synchronous preparation. The
deadline includes that work but cannot interrupt it; stale results cannot publish
after control returns. Native unwind containment remains intact. On panic-abort
WASM, a trap destroys the Worker and cannot report cleanup or shutdown completion.

A `Runtime` owns all mutable registries, admission, scheduling, resource
accounting, persistent cleanup, and shutdown. A `Context` is a cloned
capability value that retains its Runtime and optional owning Fiber generation.
Lane-specific isolation and Portable call trace derive child contexts without
changing their parent. Product scope is carried by an explicit wrapper above
core; Context has no generic extension store or configuration intercept map.

A frozen Local catalog receives one contiguous range of fresh isolation
identities. Contracts come first, then events, in key order within each
lane. If the range would overflow, no identity is issued. An empty catalog
needs none. A failed selection never changes the parent or recycles an
issued identity. Only new markers use additional Context capacity.

`Context::with_isolations_from` shares all three isolation maps and their
capacity charge with a Context of the same Runtime and owning Fiber generation.
It keeps the receiving Context's child position, call trace and effect owner.
The maps remain copy-on-write. As with a clone, applying a child or changing
a selection still requires live admission.

Every structural mutation validates the Context's Runtime, Fiber, and
generation at its linearization point. A stale Context can be inspected but
cannot publish, open a call, register an effect, or create a child. Root
Contexts can apply root plugins but cannot impersonate a plugin generation.
Operations that need a live owner borrow the Fiber under the registry guard
and check its generation with the Fiber guard held. A missing Fiber and a
retired generation are both stale. This lookup grants no ongoing lease.
Applying a prepared child checks its parent generation once under the registry
and parent guards. The same admission claims its direct-child position and
links the Fiber to that generation before publishing registry membership.
A generation owns its children in increasing Fiber ID order. Reordering
composition positions leaves that order intact. An independently disposed
child leaves its failures with the parent once. When the parent takes
ownership of teardown it joins the remaining children in reverse admission
order and collects their results directly. Rejected application drops the
preparation outside the guards.

`Context::retirement_observer` captures an observation-only signal for the exact
live generation, or Runtime admission for a root Context. It fires when that
owner starts retirement, before draining calls, children, or deferred cleanup.
Root observers share the Runtime stop signal. Each generation creates its own
signal on the first observation. An admission gate only tracks closure and
outstanding uses. Drain waits begin after closure and only the last release
of a closed gate wakes them.
The observer retains neither execution admission nor the Runtime. Local adapters use it
to release suspended outbound calls that their later deferred cleanup must join;
the signal grants no cleanup authority and does not replace owned cleanup.



## Preparation, injection, and activation

`ResolvedFactory` contains one already bounded `FactoryIdentity`, static
`UpdateMode`, and the `PluginFactory` implementation. `into_parts` lets a trusted resolver consume that value to wrap its implementation
while retaining provenance and policy; it performs no execution or attestation.
The Runtime validates and
accounts the captured identity for the Fiber lifetime but never asks executable
plugin code to report it. The Runtime validates each desired
configuration at its owning input boundary, then retains that bounded value as
the proof reused by later attempts. A JSON null, boolean or empty container
has a known compact size and one node. Charge its exact byte count without
allocating a traversal stack or serializing it. Configuration numbers use the workspace's
exact JSON representation, including decimal text that binary floating point
cannot reproduce. Every preparation borrows that unchanged
desired value without repeating boundary validation; it never receives a
previous attempt's normalized output. A factory that accepts the desired value
as-is returns `PreparedActivation::unchanged` or `unchanged_with_state`. The
attempt shares the desired allocation and its existing reservation. An explicit
replacement, including JSON null, is independently validated and charged even
when it compares equal to the input. Preparation has no generation Context and
cannot read the services whose requirements it is deciding. It selects exact
requirements and at most one opaque `Send + 'static` state value. Configuration
and requirements are immutable after preparation. Each attempt owns its
requirements. Portable keys and Local marker types must be unique within
their respective declarations. The first invalid declaration in each lane
determines its diagnostic. Check short declarations against earlier entries
in place. Larger lists use a temporary ordered set to bound comparisons.
Distinct Local types may share a catalog key.
On initial registration, the Runtime indexes dependents directly
from those requirements in the same registry revision as the new Fiber.
If a required supply is missing or incompatible, registration publishes
the bounded `Pending` report and completes the apply without consuming the
attempt or claiming a worker. A ready registration joins the scheduler FIFO.
Appearance and withdrawal at any watched slot schedule fresh resolution.

An unapplied `PreparedPlugin` retains its pessimistic Fiber and attempt
reservations until consumed or dropped. Shutdown cannot report zero resources
while that proof is still live. `Context::apply_prepared` checks that the
receiving Runtime issued the proof. `Context::apply` takes its own preparation
directly to registration in that same Runtime.

Prepared state has one owner. Only one take can succeed and a wrong-type take
preserves it. Its declared byte charge remains owned by
the attempt until that attempt retires, including after activation takes the
value, because core cannot observe whether the plugin moved it into
generation-owned state. This is deliberately conservative rather than a claim
of byte-exact early release.

The Runtime resolves exact hard Local and Portable requirements from one
registry revision. Only an actual supply owned by an Active provider generation
can satisfy an external requirement. Missing supplies leave the Fiber
`Pending`; diagnostics report a bounded prefix of missing actual requirements
and failures. Optional Local lookup is point-of-use discovery and never becomes
a dependency edge. Portable has no optional discovery.

When all requirements resolve, the Runtime constructs one `ActivationPlan`
with capabilities minted directly from the exact resolved supply bindings plus
the prepared state. Before entering plugin code it allocates one nonzero
`CallId`, installs it on the activation Context as the root lineage with the
current Fiber as origin and no parent, and exposes it through
`ActivationPlan::lineage_call_id`. Exhaustion fails closed before `activate` is
called. A prepared activation is single-use. A desired-revision or
binding-identity change fences a stale Loading attempt, rolls it back, and
starts the next attempt with fresh preparation. Under one registry and Fiber
guard, the Runtime resolves the current prepared attempt. Missing providers
yield a `Pending` report for that attempt. When all providers are present,
the Runtime consumes the attempt and installs the `Loading` generation
and its cancellation token before releasing either guard. Plugin code runs
outside the guards. Publication checks the attempt, revision and exact
providers again after activation.

Reconfiguration and disposal use the same registry-to-Fiber lock order. A
previously admitted disposal blocks installation and reconfiguration. A
later request returns `FiberDisposed` without starting preparation or
scheduling a worker. Registration holds the new handle through reconciliation
and transfers it to the caller only on timely completion. Dropping an
unacknowledged apply requests disposal and cancels the generation's current
activation. Successful activation commits its setup transaction and becomes
`Active` in one registry publication.

The generation owner installs the root setup transaction, transfers the
activation inputs out of the registry and owns rollback and final
publication. A narrower activation driver contains
plugin future construction, polling, cancellation-time and normal future
destruction, prepared-state destruction, and caught panic-payload destruction.
The generation setup authority remains live through that teardown. No
plugin-owned prepared value is destroyed while a Runtime registry or Fiber-data
lock is held.

Each Fiber admits one reconfiguration at a time. Its preparation job hands
the claim and result sender directly to the reconciliation that will settle
the revision. This ownership survives caller cancellation and timeout. The
claim and any rejected preparation are released before the result wakes
the caller. Concurrent attempts
return `Busy` immediately. There is no wait queue.

Reconfiguration validates, reserves, and prepares the replacement desired value
before it changes the Fiber's installed revision or retires an Active
generation. While staging, the old desired value and active attempt coexist with
the replacement desired value and prepared attempt, and every distinct retained
allocation and requirement edge remains charged to its owner. Preparation or
reservation failure discards only the replacement and leaves the old revision,
watchers, and Active generation unchanged. Installing a desired revision
and registering the reconfiguration ticket share the registry and Fiber
guards with cancellation of an obsolete loading attempt. A Fiber with a
generation keeps its current watchers and stages the replacement separately
only until retirement. Reconciliation promotes it and updates watchers under
the guards that resolve the new bindings. A Fiber without a generation swaps
its pending attempt and watchers immediately. Superseded attempts are
released outside both guards. A Fiber's isolation is fixed. Watchers
follow changes of Portable service keys and nominal Local contract identities.
Retaining a watcher never reuses a binding decision. Each new attempt resolves
the exact contract and version, including when only the version changed.
An Active generation holds the exact bindings of every requirement. A
reconciliation for that revision compares them directly with the published
registry. It does not rebuild a second identity map. A failed or cancelled
activation has consumed its prepared attempt. Any subsequent activation
requires fresh preparation or a staged replacement.

Activation, supply changes, reconfiguration, disposal and shutdown converge
through one Runtime-owned bounded scheduler. A Fiber has at most one active
transition and one coalesced queued intent. Ready work is disjoint from active
work. A request for an active Fiber enters a separate one-entry rerun frontier
and moves to the ready tail when that exact transition finishes. Ready
selection is FIFO, so a repeatedly requested Fiber cannot overtake work that
was already waiting, and takes a ready Fiber directly instead of rescanning
active IDs. The first request to an idle scheduler claims the FIFO head for the
worker under its existing registry guard. That active claim owns the
worker slot. Resource snapshots report the single worker from dispatch
through release of the last claim. Shutdown joins the scheduler at that
same idle boundary. The worker alone polls transitions and claims subsequent
work, including nested apply, withdrawal and disposal. New requests
wake it when they add runnable work. When a transition releases its slot
during a poll, the worker only revisits the queue if another Fiber was
already waiting for capacity. On completion, only an intent with a pending
rerun needs to consult the Fiber registry. A registered Fiber rejoins the tail.
A plugin can enqueue a prepared child and
await it without reentering another activation from its own poll. Dropping
that waiter leaves the worker's claim intact. Claiming an intent fixes its
waiters. Callers that arrive later wait for the rerun. Terminal disposal
resolves both groups. Scheduled apply and withdrawal need only a
completion signal. Reconfiguration receives the exact snapshot for its run.
No caller holds a registry lock while waiting or takes one to consume a
completed ticket. Under one registry guard, the worker settles transitions
that finished in the same poll, admits ready work up to capacity, and
decides whether it can retire. The worker releases the guard before
polling transitions or delivering completion notifications.
The first reply belongs to the current poll. Only storage for additional
replies can survive to the next batch, emptied after delivery.

A transition keeps its scheduler slot through synchronous work. On the
first pending poll of a nested operation, including activation, preparation,
child work and capability drain, it yields the slot. It reacquires that slot
before resuming mutation or rollback. External
preparation remains fail-fast, while an already-admitted Runtime reconciliation
waits for transient preparation pressure rather than terminalizing a healthy
generation or spinning a retry intent.
Preparation and reconciliation each use one semaphore for admission and current
occupancy. The scheduler assigns an available permit when dispatching
each new transition. A permit assigned to a queued operation stays occupied
through handoff. Snapshots retain observed peak usage and nonblocking refusals. All
preparation permits retire before their Runtime admission. The worker
releases every reconciliation permit before becoming idle.
Caller cancellation or deadline expiry detaches only the waiter; admitted
preparation, activation rollback, retirement, and shutdown remain owned and
joinable. Inside the activation driver, explicit generation cancellation
takes precedence. A ready plugin result wins a simultaneous timer wakeup
so a parent can handle an expired child request. A still-pending activation
times out. The caller's absolute deadline always takes precedence over a
late public result.
An inserted apply retains its disposal guard through the final deadline check.
Only acceptance of the result transfers that responsibility to the returned
Fiber handle; a late successful activation is still disposed when its result is rejected.



## Transactional effects

Each generation owns its pair of effect counts and shares the Runtime's
entry and transaction ledgers. Each charge reserves one unit against both
limits of its kind. A Runtime refusal rolls back the generation charge.
Accepted charges last through cleanup, even after the generation transfers
its effect table to the retirement driver.
Caller-provided effect labels are bounded before registration. `defer`,
`begin_effect` and `RegistrationContext::register` retain a static string
slice or take ownership of a dynamic string. Activation, service withdrawal
and listener removal borrow static labels. A failure report materializes
these Runtime labels under the diagnostic byte limit, including the
truncation marker.

Every activation attempt begins with an `EffectTxn` record already installed
directly on its generation. This oldest transaction precedes any explicit
transactions in inspection and runs last during rollback and retirement.
Only effects installed while Active need a table keyed by transaction ID.
`defer` appends a bounded exact undo. Explicit effect
disposal and Fiber retirement claim the same idempotent record. Cleanup runs last-in,
first-out. Local contribution and listener entries retain the removal itself. A
synchronous removal returns its recorded result directly. When the caller
finishes an Active registration's undo and still owns the transaction, it
releases the entry and transaction and publishes the result before returning.
No scheduler turn is required to reuse that capacity. Cleanup joins an
in-flight owner if another caller claimed removal first. Early withdrawal
removes just that registration, preserving the order and identities of the
remaining entries and later appends.
Cleanup continues after returned errors, cleanup unwinds, and caught
panic-payload destructor unwinds while retaining bounded evidence. Cleanup
invocation and caught payload destruction use separate unwind boundaries, so a
hostile payload cannot skip sibling undos. The activation owner releases an
empty setup wrapper at commit. A setup Context retains the record directly.
Its close is published once. Append and close serialize on that record so
an observed open window cannot authorize a late append. Active effects check
generation ownership when installing the wrapper. A synchronous single
cleanup on an Active owner installs a committed record in one operation.
Failure to reserve either the wrapper or its entry releases both charges
before returning and leaves no empty transaction for a driver to abort.
Explicit setup transactions remain open across caller work.
Generation retirement takes both the root and table and fences any still-open
setup before releasing the owner. A driver that meets an open setup waits
for its close on the same signal that later announces the cleanup result.
Only publication of the result completes a join.
The driver drains closed records directly,
retains their reports in the retirement result and joins any explicit or
abort driver already running. An independent disposer starts a closed record's
shared run while its owner still holds the record. It retains that Fiber for
the duration of cleanup. On completion it removes the exact transaction
from the live generation and records any failures. If retirement took
the record first it collects the report itself.

An open transaction that errors, panics, is dropped, or races unload is aborted
by Runtime-owned work. Unload joins setup and rollback rather than skipping an
in-flight wrapper. Once unloading begins, creating a transaction and committing
one fail. The original owner of an already-open setup may still defer the exact
undo it acquired while unload was claiming the wrapper; abort, Drop, or the
failed commit then closes the setup window. Closed and stale transactions reject
further mutation. The transaction can reverse only mutations whose undo was
successfully registered; code that performs an external side effect before
registering cleanup remains responsible for that unowned interval.

`Context::registration_context` issues a narrow Local registrar credential for
one exact non-root generation. Retaining the credential keeps only the Runtime
identity and weak access to the owner and its setup. It cannot pin a Runtime,
Fiber, position or isolation scope. It cannot apply children, resolve
dependencies, provide services, or impersonate another Context.

One Runtime admission covers registration. Each attempt has one non-repeating
`RegistrationId` within that Runtime. Meta passes it to the undo and exposes
it on the published `RegistrationPosition`. It is also the registration
sequence for ordering within a composition position. Registrars bound to
one Runtime can key entries and remove the exact insertion by this ID. A
failed publication may still run its undo. It must leave any existing
registration of the same logical name intact. Registrars checking the
Runtime during publication must also check it during withdrawal, since
distinct Runtimes can issue equal IDs. The ID conveys no authority.
The registrar visits the exact Fiber once to check its generation, capture
its position and install undo.
Loading joins the open setup transaction. An Active owner installs one
committed cleanup. Publication checks shutdown and the captured generation's
retirement claim while serialized with exact removal. The bounded publication
closure only mutates the owning registrar and never invokes plugin callbacks
or waits. Business callbacks run after capturing a snapshot and releasing all
registrar and lifecycle locks.

The returned registration lease closes new admission immediately on explicit
retirement, disposal or drop. Synchronous retirement starts exact removal.
Disposal joins the result even after retirement. Generation retirement uses
the same exact removal, and retained
registration tokens observe that closure. Registrars check token liveness when
capturing new work; an already captured dispatch keeps its documented snapshot
semantics. Synchronous undo is contained and owned by the same effect record,
including failure reporting. Registration order tokens retain position and an
owner-local ordering tie-break, without granting mutation authority.

`InvocationContext::caller_effect` lets a service implement an operation on
behalf of its exact caller generation. Contributions made through that handle
retire with the caller, not the provider. The handle is generation-fenced and
cannot register after its owner transaction closes.



## Read-only inspection

`Runtime::inspect` returns a bounded, owned page of redacted Fiber metadata;
`Context::inspect` restricts membership to its owning Fiber and descendants and
fences a retired generation. A root Context observes the Runtime. Neither entry
point prepares plugins, invokes callbacks, mutates registries, or exposes config,
opaque state, service values, effect labels or raw failure/terminal diagnostics.
The page includes exact factory provenance, lifecycle kind, parent generation,
actual composition order, prepared requirements with captured provider bindings,
owned supplies, effect state/counts and listener/child counts. Only whole-Runtime
inspection includes the existing global resource snapshot.

Inspection accepts at most 64 Fibers and 128 items per Fiber collection. Each
collection reports its total as well as its retained prefix. An exclusive Fiber
ID cursor pages membership in ID order; clients use the captured order paths for
contribution order. Capture membership once under the registry lock. Scoped
inspection verifies the owner generation at capture and again before returning.
Each child has a higher ID than its parent, so a single forward pass can decide
membership from the direct parent and count the entire subtree even past a page
boundary. Only the owner and selected page retain Fiber references after
capture. Read page data outside the registry lock and observe effects and order
outside Fiber locks. This is an
operational observation across those boundaries, not a transactional graph or a
proof of cleanup quiescence. Callers own retention of returned pages. Bounded
identifiers and provenance remain observable metadata, not secret storage.
Effect-table counts exclude records already transferred to the cleanup driver;
the generation's existing effect budgets and cleanup phase report that retained
work separately. The phase belongs to that generation. Only phases with work
to perform are entered. A shutdown timeout reports `Scheduled` for a Fiber
still waiting to start teardown, including a child behind a retiring sibling.
A supply records whether its generation reached publication,
not a guarantee that an observed supply remains callable.

`Runtime::subscribe` exposes one coalescing revision watch for registry,
lifecycle, terminal and shutdown changes. A slow reader retains only the latest
revision and then pulls a bounded inspection page; it does not retain historical
snapshots, create a polling task, or invoke plugins. The revision is an
invalidation signal, not a transactional snapshot or an event count. It
saturates without wrapping and continues notifying at saturation. Dropping the
Runtime closes the watch; receivers do not retain Runtime ownership.
`RuntimeChanges` exposes copied revisions and asynchronous change notification;
it never exposes a borrowed watch guard that could invert Runtime lock order.

An optional consumer can use `Context::subscribe_local` before
`lookup_local`. It watches Active publications and withdrawals of just
that nominal contract in the selected Local isolation. Changes coalesce.
Reread through the Context after an invalidation. The signal carries no
object or authority and installs no dependency or replay edge. One channel
serves all interested readers per slot. The last reader releases it and
the readers do not keep the Runtime alive.

`FiberHandle::subscribe` starts with the current snapshot. The Fiber ID,
factory identity and update mode stay fixed through disposal. A publication
updates the generation and state together. Waiters borrow intermediate
states only until they decide whether the current value satisfies the wait.

A composing owner can attach a shared wakeup to the specific prepared
plugins whose lifecycle it observes. Each such Fiber signals after publishing
its snapshot, through shutdown. The wakeup carries no ownership,
event count or payload. Reads use the Fiber watches. Supplies, siblings and
descendants do not inherit the wakeup.



## Retirement and shutdown

A generation owns a Portable call gate from its first injected binding or
Portable supply, including self-capture. A provider can receive a transferred
capability without any declared requirements. Its gate therefore survives
individual supply withdrawals through the last cleanup effect. Local-only
generations need no Portable call gate.

Retirement withdraws Active supplies and fences new structural operations. It
converges exact dependents and disposes children while existing Portable
capability holders can still call the retiring provider. This is an ordinary
holder window, not a privileged cleanup context. It then closes provider call
admission, drains those calls, and runs effects serially in reverse order.
The generation retains its own captured capabilities through its effects, then
revokes them and drains remaining outbound calls before releasing ownership.
No old holder can enter after that final fence. The worker driving the
Fiber transition owns that generation's rollback or retirement through
completion. It needs no second task or join point for ordinary cleanup.
Dropping a waiter leaves the work intact. Fiber disposal, effect cleanup
and setup supply withdrawal each publish one immutable result. Rejoining
a finished run reads it directly without a Runtime or result lock.
User cleanup panic is contained as a bounded failure. A panic escaping ownership machinery terminalizes the Runtime because
registry withdrawal is no longer provable.

Runtime admission reads the shutdown flag and the first terminal reason
without locking the Fiber registry. Terminal publication still shares the
registry lock with generation publication and shutdown completion.
A scoped lease can borrow the gate while the operation holds its Runtime.
Preparation proofs and call drivers retain the gate independently. Both
forms reserve one operation and release it on drop.

Shutdown first closes Runtime-wide external admission, captures strong root
Fiber ownership, cancels call and dispatch drivers, and starts every root
disposal. Runtime shutdown closes all calls, including calls from existing
holders; the ordinary provider-retirement window does not reopen shutdown
admission. It drains pre-close leases. `Complete` requires an empty Fiber registry, idle scheduler,
zero logical resources, and a closed and drained gate. The single shutdown
driver checks each resource after admission and scheduler drain. It waits
only on outstanding usage, rechecking the count on each signal. One shared
run signals all waiters on success or failure. Individual roots contribute only
their failures to one bounded report. A waiter's deadline returns the report
so far with fresh unresolved evidence and leaves cleanup running. Later
waiters can join the final outcome.
