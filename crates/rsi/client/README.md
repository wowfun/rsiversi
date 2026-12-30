# rsi-client

Request tool sources use the attached Session's evidence reader. Names and
changes are a projection of the selected intent. Full schemas page through the
canonical evidence section, including references to earlier inline captures.

Native transcript preparation borrows claimed inputs from the current history
page or the current live batch. The live batch shares observation handles until
preparation or Turn termination, bounded by one presentation window and one
Session read page. For a referenced claim outside that window it reads the exact Fact through
the same Session handle. Authored entries and rejections require no claim-body read.
Presentation callbacks receive borrowed content with its durable source.

`ExternalController` retains a detachable external conversation view over the
Host capability. It owns one polling read, one non-queued control operation and a
128-record / 1 MiB text window. History reads advance within the exact replay
epoch; replacement discards the old projection. Detach cancels observation and
drains local control waiters, without closing the Host-owned peer. Explicit Close
is a separate action. Submit is sent once; an unknown response is displayed and
never reconciled by resending. Missing connection observations disable control
and display Unknown without rewriting journal evidence or claiming completion.
Permission answers bind the displayed generation, request and exact option ID.
All four standard option kinds remain visible; no answer creates a local grant.

The controller exposes completions through `SessionController::completion_catalog`,
which assembles composer-enabled Session commands and human
resource candidates from one Sources discovery and one List per present skill or
Agent source. Ranking borrows matching entries from the cached catalog and
preserves group, match quality and case-insensitive name ordering. GUI filtering caches that catalog per pane generation; the Web
document requests a refresh on each new popup and on explicit Refresh. Fresh spawn
definition resolution remains independent.
Skills use one collision policy and diagnostic. Applications supply their own
reserved command names and retain ownership of display limits and retry controls.

The controller shares its existing retained projection snapshot with contribution
models through a coalesced watch; this adds no Session projection observer and
holds only a clone of the same byte lease. One optional live Goal observer belongs
to the controller generation. Its small state remains separate from durable
projections. Retirement clears both watches. Goal controls retain an uncertain
invocation until explicit receipt reconciliation; reads never arm execution.
Renderers subscribe to the coalesced Goal watch for invalidation and read
its current value directly for display. Updates include loss of availability.
Identical updates do not wake renderers.
The live observer alone updates retained driver state. The controller returns
the canonical command receipt for both submission and reconciliation. It
ignores the live snapshot accompanying a submission. A receipt check addresses
only the displayed pending request, never republishes it and needs no driver
read. A missing, mismatched or unreadable receipt leaves the outcome unknown.
`GoalControlState` observes idle, an exact pending request, or a known rejection
with its request identity and at most 4 KiB of diagnostic text. Live and durable
refreshes never erase a rejection. A later explicit admitted control or receipt
reconciliation replaces that feedback. Controls keep the displayed revision;
conflicts never automatically rebase or replay a mutation.
Goal-driven publication starts the existing Fact/interaction observers just as
ordinary submission does. Current-Turn Jobs reads share the four-operation
admission and controller cancellation; they expose neither scope acquisition nor
output/reporting operations.

Shared Rust application control logic consumes domain contracts and an explicit
Execution. It does not own a Runtime, network transport, terminal, DOM or backend.
Application/controller plugins own the futures they drive and their cancellation.

SessionControllerFactory is an ordinary plugin requiring the Session domain and
an ObservationSink capability. Its bounded configuration names one SessionId and
an optional initial cursor. A surface can also start observation at the cursor
it obtains by inspecting the controller's attached Session after activation.
A fresh draft follows projections and live Goal state. Publication opens the
remaining history, model and interaction sources at the first accepted message.
Surfaces that inspect before opening can defer both until the inspected cut is
known, then attach all five sources with one subscription. A logical source that
fails can reconnect independently while its siblings continue. The factory
attaches only within its own Context's Session capability.
Each surface isolates its controller and sink contracts while inheriting its
connection/domain capabilities. Session-free application compositions omit these
plugins entirely.

The controller shares four non-queued work slots across submissions,
commands and detail reads. A full controller reports `Capacity`. Once retired
it reports `ShuttingDown`. Caller-owned reads borrow a slot until completion
or cancellation. A submitted task registers for draining before it may start.
Calling submit schedules reconciliation before returning a waiter. Dropping
the waiter leaves the work owned. Retirement closes admission, cancels
observations and drains admitted tasks.
An application may explicitly supply a reconciliation-stop token with
`submit_cancellable`. Cancelling it ends client reconciliation with the original
Session/Message unknown-outcome identity; it cannot cancel an admitted domain
mutation. Dropping its waiter alone still leaves reconciliation owned. This lets
an interrupted application drain its controller without waiting on an unavailable
service or starting a replacement submission.
An escaped controller rejects new work after withdrawal. It never cancels a
remote Session or stops the service. Observation failures reach the sink's stopped
callback with the failed stream kind; the renderer owns the recovery presentation.
Controller attachment uses the bounded read-capacity policy below while its
enclosing surface holds an admission slot.

Message submission retains the caller's complete input and MessageId. An unknown
outcome first queries that identity. Only an authoritative NotFound permits one
resubmission of the identical input; a second unknown outcome permits one final
query. Other query failures preserve the unknown outcome. This policy uses Session
durable identity, not a transport replay or a generic outcome ledger. Explicit
controller retry of a retained unresolved request begins with a status query;
query failure sends nothing, NotFound permits the same reconciliation sequence,
and an accepted receipt starts observation even when no replay was necessary.
Checking the status of a saved message also starts the same observers when the
returned receipt confirms its Session and message identity. An unavailable
status leaves the fresh draft ready for another check.

Session extension commands use the same controller's four non-queued work slots.
Discovery returns the pinned catalog and exact predecessor; preparing an invocation
selects a descriptor identity and freezes bounded JSON arguments, the caller's
request ID and that predecessor. Interactive slash syntax uses a JSON string for
the text following the name. Only registered names intercept message submission;
unknown slash names remain Human text for the existing workspace-skill resolver.
`//` remains ordinary message text. Structured callers may
provide any validated JSON arguments.

An execution sends the frozen invocation once. An unknown outcome queries that
same request ID once and validates the receipt's complete invocation digest.
An absent receipt can mean an admitted callback is still running, so neither
automatic reconciliation nor explicit result refresh sends another mutation.
Applications retain unresolved invocations across pane changes; they display
the original identity and keep result refresh available. A revision conflict is
a completed rejection, and a new explicit action captures a new predecessor.
Controller retirement cancels local command waits with their original unknown
identity; admitted server work retains its own owner.

`CommandSubmission` stores one unresolved bounded invocation and the last compact
receipt per saved Session. Admission can query the pending request identity
and retention can detect an empty slot without copying command arguments
or results. A dropped application waiter preserves that invocation.
Its separate single-work admission prevents a new command from replacing unknown
input; result refresh preserves it even if the current controller is unavailable.

Exact source windows use the same four controller work slots. They bind the
closed conversation SourceRef to this controller's captured Session handle,
request one preceding Fact and verify its exact sequence before selecting a
field. Missing neighbors never substitute for the requested Fact. Bounds are
checked before I/O. The controller owns an admitted read even after its waiter
is dropped; detail cancellation and controller retirement drop its I/O future
and release its work slot. The returned window retains no Fact or observation
lease. Applications additionally fence delivery with their detail generation.

Tool-value subfield windows use this same admission, exact Fact read and
cancellation path with a validated `ToolValuePath`. The controller selects the
borrowed subvalue before bounded serialization, so a small evidence field does
not require copying or serializing the complete Tool value. The enclosing Fact
read keeps its existing Store/API bound and is released before delivery.

`drive_message` follows one submitted message through its durable claim and the
claimed Turn's terminal Fact. It emits typed receipt, claim, Fact and outcome
events to an explicit sink; the caller owns the future and presentation lifetime.
An interrupt first attempts to cancel an unclaimed message. If that loses the
claim race, it still cancels the exact claimed Turn. A discarded message reports
its reason unless this caller requested cancellation. Terminal Fact and outcome
delivery remain part of completion even after an interrupt. Renderers own output
formatting and may stop presentation independently; the driver owns no terminal,
DOM, task scheduler or interaction subscription.

Interactive reads may overlap other finite reads whose maximum reply reserves
the same bounded API lane. `read_with_capacity_retry` retries only typed Session
or API Capacity errors, up to five attempts with 50, 100, 200 and 400 ms delays.
The caller must supply a read operation and own its bounded request slot and
cancellation; the helper creates no task or queue. Each underlying operation
retains its own I/O deadline. Other errors, including unknown outcomes, return
immediately. Mutations use their domain-specific reconciliation policy.

Public Fact/control, model, interaction and projection observers share one retry policy: 250 ms initial
delay, doubling to 2 seconds; successful delivery resets both delay and failure
count. Capacity failures, including API Capacity, do not consume the five-failure
cutoff. Other consecutive failures terminate on the fifth. Reconnection notices
are typed values delivered through the same explicit sink; presentation belongs
to the renderer. A stopped sink ends observation without another reconnect.

The Fact/control cursor advances only after the sink confirms delivery of that
record. A durable watermark can exceed the delivered sequence and never advances
this cursor. Applications supply an origin cursor for fresh drafts or the exact
inspection cursor used to render an attached Session's snapshot. Interaction
streams deliver replacement snapshots rather than polling individual questions.
Projection delivery transfers a retained snapshot without folding domain state.
Each reconnect starts with a complete baseline. Producer failures stay attached
to their entries; a failed projection stream stops only extension-state updates,
independently of core history. Renderers retain at most one latest snapshot and
release it on replacement or withdrawal; Session retention lasts through its final clone.
Dropping the observation future releases its stream and timer; it does not cancel
an admitted server mutation or terminate the connected service.

The shared production closure builds for native and wasm32 without terminal,
native backend or UDS dependencies. Native application regressions exercise the
controller through ordinary Shell-owned terminal surfaces. The [Worker probe](../../../fixtures/rsi/client-probe/README.md)
runs the same controller scope, submission-drain and acknowledged-cursor scenarios
in Chromium and Firefox. Product Web rendering and real domain transport integration
remain separate validation surfaces.

External refresh publishes a revision only when the visible observation, history
page or diagnostic changes. Terminal views request a UTF-8-safe bounded tail
before cloning transcript text; the full bounded view remains available to GUI.

External observation polls every 500 ms during activity and backs off unchanged
idle observations to at most eight seconds. Local controls wake the observer.
Detaching cancels controller waiters and drains local tasks promptly; mutations
already admitted by the Host remain Host-owned and are never resent on detach.

Queue presentation borrows pending routing metadata and the displayed Turn from
its bounded projection. Sorting a view does not clone message identifiers or Turn
identities; controls that outlive the view explicitly capture their own values.
Live acceptance supplies the current slot's content. A cold inspection carries
only routing metadata. A reader can fill the slot from its exact acceptance
record. Content lives in the client until the message leaves the queue and is
excluded from ordinary routing frames.

Exact queue-slot lookup borrows its indexed entry without allocating or sorting a view.
Reconciliation borrows the frozen request and checks a retrieved receipt
against it. Only explicit retry after an absent receipt sends another
mutation. A successful mutation already carries the
[Session handle's guarantee](../session-protocol/README.md) for that request.

The bounded queue projection exposes an immutable revision identity. Only a
visible slot change replaces it; unrelated controls preserve it. Consumers must
also bind displayed-Turn actions to their own current Turn identity.

Model previews use the independent coalesced model stream and never advance the durable cursor. Previews retain bounded text and an incremental event cursor, with no source references until the settlement Fact arrives. Committed history replaces the preview by exact effect and original content index; abandoned previews are discarded.
