# Supplies and capabilities

## Local and Portable supplies

The two contract lanes share Fiber effect ownership and dependency convergence,
but not their call interfaces.

A Local supply registers one safe-Rust object in the exact
`(TypeId, LocalIsolationId)` slot. For a service that lasts the generation,
`ActivationPlan::provide_local<C>` retains the binding in setup cleanup. It
requires the setup transaction to be open. Use `Context::provide_local<C>`
for an explicit `LocalSupplyId`-fenced disposer or after setup. Both paths
reserve one slot and one undo entry before insertion.

For services that are ready together and share an activation's failure
policy, use `ActivationPlan::provide_locals`. Keep intermediate setup effects
in order and register services with independent withdrawal separately.
The array of typed `LocalService` values supplies the order. It shares one
Runtime admission, owner check, setup guard and registry revision. Key lengths and supply identities are checked before taking the
registry. Group size guides storage allocation only. Each insertion claims
its own service and cleanup capacity. A conflict or capacity failure stops
at that service. Earlier services keep their undo entries just as for
sequential registration.
Propagating the error rolls them back with the generation. Remaining values
drop outside the guards. No other generation can use the new services
before publication.
`PreparedActivation::requiring_local<C>` creates a hard managed edge;
A point-in-time `Context::lookup_local<C>` creates no edge. The registry
selects the visible provider. A missing slot requires no owner lookup.
When the caller is an activation Context, its setup record identifies the
exact generation. The generation stops admitting lookups when it claims
cleanup, even if the Context and the service both outlive it. A Context
without setup authority still checks its owning Fiber when it has one.
One exact slot has one provider. Withdraw and re-provide in the same generation
allocate a new supply token, fence stale removal, and replay exact hard
consumers. Escaped `Arc` values remain ordinary caller-owned Rust objects and
are not revoked or drained by Runtime.

A Local contract already has a static key. A prepared requirement, its
binding and `LocalSupplyHandle::key()` borrow that same string. Key length
still counts toward the declared requirement metadata limit. Errors, Pending
reports and inspection results own their exported keys. The shared binding
alone owns the type-erased service holder. Supplying or looking up the
service preserves the original object's `Arc` identity, including for
unsized services.

A Local binding keeps the exact slot selected at registration. Only the
Runtime registry indexes Local supplies by slot. The owning generation keeps
the bindings in registration order for publication, inspection and retirement.
Withdrawing a binding removes only that insertion. Re-registering its marker
appends the new binding. Setup undo uses that same identity, which names its
owner and generation.
A generation and its activation plan share one immutable selection of Local
providers, indexed by marker type. Inspection and missing-provider reports
follow declaration order. A captured selection keeps the original objects
through teardown and cannot redirect a consumer to a replacement service.

Portable `Context::provide` remains the authority for a serialized endpoint.
It claims one isolated slot and returns a `SupplyId`-fenced disposer. The
registry, binding and disposer share the original key and isolation. An
injection rechecks visibility and identity in that exact slot. A cloned
disposer retains the key after withdrawal without keeping the endpoint alive.
`Context::provide_and_capture` additionally returns the provider generation's
own `Capability`. It reserves and registers that capability before the supply
can enter the registry, so any capability failure leaves no supply to observe
or withdraw.

Portable lookups borrow the exact name from the caller. A generation and
its activation share the same selected bindings in key order. The plan
mints one capability for each binding and looks it up by that capability's
key. Inspection follows declaration order. A Context first checks its own
supply in the selected isolation, then the generation's injected binding.
Selecting another isolation cannot retarget the injection. Both publication
forms apply the same identifier limits before claiming a supply.

A Loading supply occupies its slot immediately and is available to its own
providing generation, but it cannot satisfy external lookup, injection, or
call opening until the provider is Active. This exception prevents a dependent
activation from becoming part of an uncommitted provider transaction.
Transferring a captured capability does not bypass this publication fence.
Previously published providers remain callable through their existing retirement
lease window; a never-published provider is available only to its own generation.

Listeners, transferable capabilities, and product contributions are visible
while their owner is Loading because their exact undo is already installed.
Activation failure therefore permits a bounded visible-add/visible-remove
sequence and then awaits deterministic rollback.

Active add and withdrawal notify only consumers of the complete lane-specific
slot and exact supply identity. Registration and withdrawal update the
generation and registry together. After rechecking the attempt and its
dependencies, publication makes that generation's remaining supplies visible
across both lanes and queues interested consumers in one registry transaction.
It starts or wakes the scheduler after releasing the registry. Withdrawal
removes external visibility and fences every exact dependent Loading attempt
in the same registry transaction. Each affected consumer joins the queue once
in Fiber ID order, even when it depends on several withdrawn supplies across
both lanes. Local withdrawal joins that convergence and then
drops Runtime ownership without waiting for escaped objects. Portable
withdrawal additionally drains calls admitted before closure. No notification
is derived from a declaration.

Registration admits the slot and its exact undo under the same owner and
registry guards. A rejected duplicate reserves no service or cleanup capacity.
Each staged or published slot owns one service reservation. Removal releases
that capacity under the registry guard, even when listener teardown or an
admitted call is still draining. A replacement can claim the slot. Earlier
effects and calls retain their original bindings and cannot withdraw a
replacement. An Active registration uses one committed cleanup entry. A
Loading registration joins the activation's setup record.

At retirement the driver takes the generation’s supplies. Inspection
reports only the remaining staged and published supplies. The driver withdraws the
claimed bindings together, fences dependents and drains Portable calls
before running effects. Each service releases its endpoint at its
original place in reverse cleanup order. An explicit disposal that won
the same claim remains responsible for its own withdrawal and drain.

Registration installs the generation's undo before returning. Keep a supply
handle only for its identity or an explicit withdrawal. Dropping the handle
leaves visibility and retirement unchanged. A provider with work to cancel
or join registers that work separately.

A dormant supply cleanup holds its slot, binding and cleanup reservations
without keeping the Runtime alive through the effect record. An explicit
withdrawal of a single setup supply uses a weak Runtime link to start an
independent driver. An Active supply uses the Runtime driving its effect.
Both claims survive waiter cancellation and retain the Runtime until
publication. After the Runtime drops there is no registry left to reconcile.



## Messages and capabilities

The universal call value is `Message { bytes, capabilities }`. One queue
transaction admits the destination channel position, byte weight, and
capability references together; all three remain owned while queued and are
released when the Message is consumed or dropped. The scheduler accepts
positive `usize` byte limits and requires the aggregate limit to cover a
single message. Only the channel capacity must fit Tokio's permit range.
A sender that cannot yet
enter that transaction consumes one independently bounded pending-send
reservation and holds none of the three queue resources. Pending senders are
keyed for logarithmic removal. Each channel exposes a constant 65-entry
candidate window to the mixed-weight scheduler; registering or cancelling a
nonfitting waiter does not rescan an unchanged global candidate set, while
removing a fairness barrier or exposing a newly fitting channel candidate
resumes scheduling. A newly registered fitting waiter displaces the youngest
nonfitting candidate when that channel's window is already full, so the
constant window cannot hide usable capacity. Minting owns one
Runtime-wide capability entry; cloning or transferring a safe-Rust handle
shares that entry and does not mint or register another authority. A capability
is an opaque Runtime- and generation-fenced possession authority; safe Rust
exposes no raw token, reconstruction, import operation, kind, or rights
metadata. Native ABI capability IDs belong to independent Loader-owned adapter
tables. A core capability is not an implementation pointer or a product schema.
Its safe diagnostic form shows only bounded logical service and provider facts.
Retirement follows the [holder and cleanup ordering](runtime-lifecycle.md#retirement-and-shutdown).
Entries minted by one generation share its outbound admission gate.
Closing it after effects fences all of that generation's transfers, calls
and minting at once, including entries now held by another generation.
Each admitted use pins the issuing gate until its driver finishes. The
generation drains all such uses and its own outbound calls together.
Core entries need no numeric identity or per-generation registry.
After revocation, a live safe handle continues to own its unique entry
reservation until its final clone or containing Message drops. This prevents
repeated mint-retire-retain cycles from bypassing the Runtime memory bound. A
clean shutdown therefore requires callers to release every capability they
still own; stale possession is bounded state, not an unaccounted tombstone.
An adapter that must retain possession without retaining Runtime lifetime
consumes the handle into `DetachedCapability`. It keeps the exact entry and its
resource charge plus a weak snapshot of the original holder scope, excluding
activation setup authority. `upgrade` can reconstruct only that original holder
while its Runtime still exists; it cannot rebind authority to another Context.
This breaks structural adapter ownership cycles without freeing stale capacity,
forging a tombstone, or weakening generation fences.

`Capability::open` returns one deadline-bound bidirectional call. The issuer's
gate pins a direct caller through both driver and inbox release. No second
holder lookup is needed. A transfer to a different generation pins the
issuer through driver completion and separately admits the holder under the
registry guard through the last driver and inbox release. Provider admission
independently fences withdrawal and publication.
The Runtime schedules the driver on its own execution backend.
One nonblocking Runtime reservation enforces the live-call limit and supplies
the service-call statistics. Its limit is any positive `usize`. There is no
queue of callers waiting for a slot. The reservation remains with the call
until the driver and the caller inbox both release it.
`Capability::invoke` is an exact unary adapter: one request, request-side
close, exactly one response, then clean terminal. Zero responses, a second
response, provider error, panic, timeout, cancellation, or an absent terminal
cannot be reported as unary success.

One Runtime-owned driver retains the caller generation, provider generation,
channel halves, queued-message accounting, cancellation, deadline, and unique
terminal. Safe-Rust providers receive a borrowed channel that cannot escape the
callback lifetime. Receiving or dropping a Message releases its queue
reservation; observing the terminal destroys the caller inbox and releases
late queued responses. The bounded terminal result remains sticky on the public
call: subsequent reads repeat its error, while only a clean terminal is EOF.
`CapabilityCall::cancellation_observer` returns a cloneable observation-only
view of that exact call's cancellation fact. It remains valid while an adapter
temporarily transfers the caller half to blocking or foreign execution, but it
cannot request cancellation or expose the underlying token. Provider callbacks
receive the same observation-only surface.
At serialized fail-fast adapter seams, unrelated contention and same-lineage
recursion remain distinct typed terminals: `MetaError::Busy` and
`MetaError::Reentrant`. Adapters preserve that distinction rather than
recovering authority semantics from diagnostic text. Core safe-Rust provider
callbacks are not implicitly serialized by this adapter rule.

Every Portable service callback receives three distinct call facts. `call_id`
names that callback, `parent_call_id` names only its immediate enclosing call,
and `lineage_call_id` names the activation seed for the complete chain. The
first callback opened from an activation Context therefore has a distinct
`call_id`, no parent, and the plan's lineage. A provider Context carries that
lineage and its current call into subsequent service calls, so
arbitrary re-entry preserves one root identity without thread-local or global
tracing state.
