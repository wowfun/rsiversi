# rsi-tools

A caller can attach an around hook to a started invocation. The hook receives
the prepared body's immutable name and arguments and can consume its continuation
once. Preparation, process approval, timeout, quiescent cancellation, enforcement
and retention remain with the native owner. Both the waiter and recovery see the
hook's final result, including a result returned without entering the body.

This ordinary plugin owns one process-wide Tool catalog provider. A caller
opens a bounded unpublished stage, contributes exact-name definitions through
its registrar, and consumes the stage to seal one immutable runtime. Duplicate
names fail atomically, schema listing is deterministic, and runtime execution
never shares the staging lock or holds provider locks across Tool code. The
[protocol](../protocol/README.md) bounds count and encoded output declarations.
An open stage accounts for each batch once and releases its contribution on
withdrawal. The sealed catalog retires all of its entries together and retains
distinct result ownership for each registration. Registrations declare an interaction category
independently from their optional execution deadline. A deadline must be positive
and representable by the runtime clock; absence creates no execution timer.
Human-interaction Tools require exclusive-final scheduling. Native producers keep
their chosen deadlines; automatic unbounded Tools still retain bounded invocation
ownership and cooperative shutdown semantics. Preparation remains bounded by
30 seconds or the shorter declared deadline, independently of execution.

A stage holds one catalog slot until abandonment or transfer to its sealed
runtime. Dropping that runtime releases the slot while withdrawing its
result ownership. Stale registrars cannot keep a slot allocated.

Registration leases support activation rollback by withdrawing their exact
batch while the stage is open. Once the stage is sealed, dropping or retiring
a contributor lease cannot change definitions, invalidate prepared calls, or
cancel admitted calls. The immutable catalog owns that generation until it is
dropped; provider teardown owns the bounded cancel-and-join path.

Timeout and caller cancellation cancel a child token and then wait for the
tool future to settle before returning. A body-owned result or non-cancellation
error that settles after that signal remains authoritative, because it can
carry exact evidence of already-applied effects; only a cooperative
`Cancelled` outcome is classified by the Runtime as cancellation or timeout.
This preserves quiescence but cannot preempt a trusted tool that ignores
cooperative cancellation.

Cancellation already signalled before the settlement task first enters the body
produces a retained Cancelled outcome without invoking Tool code. Body-first
completion priority applies only after this initial cancellation fence; it never
permits a pre-cancelled invocation to perform a new effect.

A trusted Tool body returns an admitted [Tool result](../protocol/README.md).
Settlement replaces its process evidence with the host-collected enforcement
stamps. Only the changed evidence needs checking at that point.
The provider publishes one [shared result](../protocol/README.md) to
the started caller and the retained slot. Queries and waits clone only
the handle. Removing the slot releases its permit even if a caller still
holds the completed value.

Starting a prepared call transfers settlement to the provider-wide result
owner while the immutable runtime pins its exact catalog generation.
Dropping the caller's waiter does not abandon the body or its retained outcome.
Each started invocation holds one result slot under its exact identity from
admission through settlement. Its permit counts toward the provider-wide limit
of 1,024 active-or-retained invocations, including non-cooperative bodies after
timeout, cancellation or catalog withdrawal. Commit or catalog withdrawal
releases a settled slot. Capacity exhaustion and provider shutdown have their
own stable protocol errors.
Retained-result waiters register their notification before querying the
snapshot, so settlement cannot be lost between observation and suspension.
Tool-body panics and destruction of their panic payloads use separate unwind
boundaries; a recursively panicking payload becomes a retained execution
failure instead of terminating the provider-owned settlement task.
An orchestrator retires a settled outcome only after its own durable evidence
is committed. Dropping the catalog cancels its active calls and removes its
settled entries immediately. Its pending slots remain visible to shutdown
until the bodies settle, at which point the provider discards those outcomes.

Provider cleanup stops new admission, releases settled results, cancels active
calls, and joins them for `shutdown_timeout_ms` (default 10 seconds, maximum 5
minutes). A body that does
not settle within that interval remains recorded and retains its admission
until its eventual settlement while unresolved cleanup is reported; safe Rust
cannot forcibly stop arbitrary trusted Tool code.

Preparation binds the [admitted invocation](../protocol/README.md) to its
registration owner. The catalog performs no additional argument encoding.

`PortableToolsFactory` is an ordinary contributor configured with one explicit
Portable service key. It imports the [Portable Tool protocol](../protocol/README.md#portable-contributions)
into an injected unpublished Local registrar. Its effect owns the batch lease;
failed activation withdraws an open batch, and sealing pins its exact Portable
executors. The bridge adds no provider catalog, policy or result store.

A sealed catalog retains its exact executor but does not override Meta generation
fences. Retiring the bridge or its Portable provider closes that capability's
admission. Standard product generation pins must therefore retain the native
provider and bridge together with their catalog; replacement must not retire a
scope still pinned by an old Session.

Registration rejects Callable definitions with human interaction and
requires Coordinators to be exclusive. A non-human wait can be Callable
and exclusive-final. Inside a program it runs alone and may park the
executor lane. Local program roles never propagate through the Portable
definition adapter.

`ToolError::OutcomeUnknown` is retained as its own failure category, including
when it arrives while cancellation or timeout is settling the body. It carries
no model-facing Tool result. Orchestrators interrupt the owning effect and may
retire the retained failure only after that terminal evidence is durable.

For Portable calls, opening a capability can still reject before sending work.
After sending Execute, an incomplete or malformed exchange is `OutcomeUnknown`,
including transport cancellation: transport settlement alone does not prove
external effects were undone. Only a complete validated result establishes the
Tool outcome. The bridge joins the transport before returning uncertainty.

Explicit execution preparation holds one provider-wide invocation permit while
awaiting Approval. Its callback runs outside registry locks, has a 30-second
ceiling (or the smaller registration timeout), and settles cooperatively after
cancellation. Start binds the reviewed authority once before transferring
that same permit into retained-result ownership. A changed authority leaves
no slot. A matching authority that loses admission at execution settles a
retained failure.
Standalone starts prepare inside the admitted settlement task, preserving a
queryable failure even for pre-cancelled invocations. Preparation metadata and
plans are process-local and cannot replay a retained invocation.
Prepared native calls own their optional one-shot middleware. Dropping the
preparation releases it even if the call waited for a human or another member
of its parallel batch. Started calls move it into the retained Tool body.
A suspended application review is withdrawn when its invocation ends. Its
owner can observe that lifetime on the existing connection throughout the
native human wait. Preparation and answer delivery have the policy-stage
deadline. Time spent waiting for a human is outside that deadline.
