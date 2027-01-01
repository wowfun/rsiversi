# rsi-jobs

Producer `JobControl::read`, `stream_end`, `peek` and `cancel` are prompt synchronous operations
over retained in-memory state. They must not perform blocking I/O or wait for
terminal completion; cancellation only signals the producer. Completion and
reaping belong to asynchronous `wait`. Registry locks are released before
invoking producer controls, including their destructors.

`peek` samples bounded producer tails without reporting, reader retention,
waiting, cancellation or scope acquisition. It requires the exact opaque scope,
job ID and originating invocation ID. Missing/compacted output returns `None`.
Producers can decline preview; a preview never falls back to consuming `read`.
An observer can subscribe to producer stdout and stderr changes before its first
preview. The same scope generation and originating invocation bind both operations.
Output signals are coalescible and do not advance reporting.
`JobOrigin` is a trusted in-process Tool extension, independent of Agent types.

A Session submission can start attached to a distinct live foreground scope.
Both scopes admit it before the producer starts. Finalizing either scope
waits for an admitted start even when publication fails. Both capture
uncertain effects until promotion releases the foreground scope. While
attached, current-scope status and non-consuming preview remain available and
the Session roster omits the job. Under the registry lock, settlement or
cancellation closes the promotion window. Only a still-running attachment
can be promoted, transferring reporting to the Session and publishing its
roster row. A collected foreground result releases the record immediately.
Explicit background starts publish directly. The producer's existing waiter
delivers uncollected background completion outside the registry lock.
Scope and producer teardown suppress delivery.

A producer can use `MAXIMUM_JOB_TOOL_STREAM_BYTES` to tell whether a
complete stream fits the [Job Tools](../tools/README.md) inline. This limit
does not reduce the producer's retained bytes or change raw read offsets.

An output observer can bind a known job and origin, or find the first
visible job for the invoking Tool effect within its exact scope. The
binding returns its process-local identity and change receivers. An
attached submission wakes foreground observers when it publishes.
This lookup neither reports the job nor retains the control.

A live scope can observe changes to its job roster. The first subscription
allocates the generation's signal. Each wait borrows it from the scope
and starts before reading the snapshot so changes before the first poll
are visible to every waiting subscriber. Publication, stopping,
settlement and changes in retained output invalidate that scope's snapshot.
A human stop requests cancellation and leaves the terminal output and
completion notice available to the Session.

`JobSummary::validate` checks the bounded identifiers, terminal/status agreement
and reporting invariants before a summary crosses an external read boundary.
The Job name is display text of up to 256 UTF-8 bytes with no control characters. Only IDs,
origins and producer keys use the identifier grammar. `active` returns the
IDs and labels of running or stopping Jobs from the given scope, oldest first.
Status reads never report a terminal job or release its output. A Host shutdown
summary can read `active_count` across the provider. This includes admitted
starts and cancellations awaiting settlement, counted once per producer call.

Output reads may carry an optional producer-issued `full_output` reference for
a complete best-effort log. Jobs passes the bounded opaque reference through;
the producer's output reader owns its interpretation and expiry. The reference
does not extend Job lifetime or make Jobs restart-recoverable.

This package owns runtime-independent process-local Jobs contracts. A producer
generation consumes a move-only, type-erased request and returns a live control
object. Only that producer can take the typed payload. A failed start cannot
replay it. Jobs performs scope, producer, and capacity preflight before calling the
producer and assigns a job identifier only after the control object is owned by
the registry. A racing scope revocation or producer retirement cancels admitted
work instead of publishing it under stale authority.

Callers identify a scope with a bounded `JobScopeId`, but scoped operations
require a cloneable opaque `JobScopeAuthority` minted by the live Jobs provider.
The authority is process-local, non-serializable, generation-bound, and shares
its identity and revocation state with every clone. A later same-identity scope is a distinct
generation rather than a permanent tombstone.

The registry exposes `list`, `get`, raw offset-based `read`, `wait`, and `kill`
operations. One exact-scope list contains at most 256 records, aligning the
generic provider contract with bounded Tool JSON consumers. Reads of active
work do not report it. An initially terminal `read` samples both final stream tails once and reuses
their offsets for reporting. A read that observes a transition to terminal
re-samples both streams before reporting; independent finalization samples its
own tails. The active/terminal decision and active summary are
observed under one registry lock; a transition to terminal never combines an earlier active stream snapshot
with a terminal summary. `kill` reports only after cancellation has settled. Reporting
drops producer control and captured output, retaining only a bounded tombstone.
Terminal jobs requiring a report are never evicted before that report. Reported
tombstones are evicted oldest-first within explicit scope and provider bounds.
A `Completed` terminal represents successful work: it may carry no process exit
code or exit code zero, and it cannot carry a terminating signal. Nonzero exits
and signals must be classified as `Failed` unless cancellation owns the
terminal classification.

Scope finalization synchronously revokes admission, snapshots unfinished work,
requests cancellation, and returns a report containing every terminal job that
still required reporting. Waiting and reaping belong to the provider: timeout
or cancellation of the finalizer future cannot abandon admitted work.

The package contains no executor, persistence, retry policy, process spawning,
shell policy, or plugin lifecycle.

Producer start may perform work before returning its control object. Signals from
that work, including child-process readiness, do not establish Jobs publication.
Only successful `submit` establishes an identifier visible to list/read. Consumers
without that receipt must observe the Jobs registry independently. Reservations
keep unpublished work owned if publication fails.

A submission selects its settlement owner. Foreground work requires a reporting
read before its scope finishes. Automatic work releases on settlement. Session
background work notifies its owner when uncollected and never holds the
launching Turn open. A model's reporting read releases producer control; the
panel can still read a bounded terminal tail until the registry evicts the row.

Producer start and Jobs submit are asynchronous. After capacity admission, the
provider owns start, publication and any unpublished reaping in a retained task.
Dropping the submit waiter does not release a reservation or abandon the work.
Producer panics during future construction or polling settle as execution errors.
Registry locks cover only preflight/publication and never span producer awaits.

An uncertain producer start returns `JobsError::OutcomeUnknown`. An uncertain
control settlement becomes terminal `JobStatus::OutcomeUnknown`, with no invented
exit code or signal. Reporting and finalization preserve that classification;
model-facing consumers must not turn it into an ordinary error result or retry.

Scope finalization also reports a monotonic `outcome_unknown` bit. It includes
uncertain unpublished starts and already reported or evicted jobs, so dropping
a submit waiter or collecting output cannot erase uncertainty. The bit lives
with the exact scope generation and adds no provider-wide identity tombstones.

Complete-output references use the validated Spill reference type. Jobs preserves
that reference and exact raw byte length while retaining only its bounded tail;
format validation belongs to Spill, not each in-process Jobs read.
