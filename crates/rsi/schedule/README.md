# rsi-schedule

The native Host-generation controller waits on one UTC timer for all scheduled
Sessions. A future reminder holds its Session identity and next UTC deadline.
Operator follow-ups share one idle wait per active target Session. A
Session-owned reminder and a Workspace task can have the same ID and
destination. Their execution holds belong to separate catalogs, including
after restart. Admission and release wake only the owning catalog. A
delivery admitted during an idle observation requires a fresh idle check
before releasing either owner's holds. Recovery checks the
last message in the canonical inbox before admitting another delivery.
The controller previews the [due input](../../rsi-agent/schedule/README.md)
at the observed time and sends it for atomic reservation. The driver keeps only the selected input while awaiting admission or settlement.
A later decision uses a fresh snapshot, including after a busy response.
Arming requires exactly one update matching the current Schedule snapshot
and revision, plus the canonical receipt of the started Tool.
Only due work takes an execution slot and pins a continuation lease. At most 64
Sessions can execute concurrently, with one automatic round per Session through
Kernel admission. Its Agent-side Local interface and durable semantics belong to
[rsi-agent-schedule](../../rsi-agent/schedule/README.md).

A fresh-Session dispatch uses the same source idle and lifetime admission.
Before creating a destination and on recovery, the driver checks the reserved
Session and message. A matching accepted application message confirms
delivery for either scheduler. The application attribution repeats the assigned
message ID and names the source kind `schedule` so the recipient can identify
the trigger without retaining a second copy of the prompt. Only a known absent destination permits creation at
that same ID. An occupied ID with different input or an unknown outcome
leaves the attempt pending. The driver uses the source workspace and preset
and restricts execution to the source and target permissions. The private
draft publishes its Header and first input together through normal Session
submission. Shutdown leaves an unconfirmed dispatch recoverable. It cannot
discard a destination message as a local continuation.

A due reminder for an archived Session stays in the calendar with its original
deadline. Restoring the Session wakes the existing dispatcher. Other Sessions
continue to run. An already claimed Turn can finish and settle its original
reservation.
When a Host Profile omits the navigation owner, enabled reminders continue to
run, including reminders for Sessions archived in a previous Profile. Editing a
running standard Host's navigation setting takes effect on Host restart.
Restoring a calendar and starting deliveries are distinct. A controller
that replaces the standard clock must also honor the
[Host readiness boundary](../core/README.md) before dispatching restored
work, including when the new Profile omits navigation.
The dispatcher owns cancellation of clock waits. Dropping a wait cancels
just that timer. When stop overlaps a clock wake, the dispatcher exits
before consulting or arming the calendar again, including when a future
Workspace task remains on disk.

Tool mutation admission captures a Host epoch before persistence. Arming requires
a matching canonical receipt and the same still-open epoch after persistence.
Arming is serialized per Session; a short generation gate only covers admission
and publication, never Store or continuation I/O. At most 64 arming operations
are retained alongside the 64 drivers. Host stop cancels in-flight arming before
joining it. Shutdown revokes leases, discards pending automatic input or cancels
its claimed Turn, and durably settles the linked reservation before joining.
Cleanup failure is retained in a bounded per-Session diagnostic, exposed by
`schedule_list`, and makes Host stop fail rather than report clean disarming.
The Host discovers edited Schedule domains at startup and restores their next
enabled occurrence or outstanding reservation. Observation and UI attachment
are read-only. Restoring a reminder keeps its original UTC anchor, identity and
lifetime allowance. UI detach does not stop an embedded Host's drivers.

Operator changes reconcile the timer under the per-Session gate after command
publication. Only a committed creation or explicit resume can arm a
disarmed Session, and only at its matching domain revision. Other edits and
deletion refresh an existing timer. When the
driver already owns the Session, changes coalesce into a single wake after the
driver finishes. The wake reads current intent and never displaces a live
delivery. The ordinary retry and shutdown rules still apply.

The first delivery decision uses the exact Schedule snapshot admitted by the
continuation lease. After a reserve, settlement or wait for an idle Session the
driver reads the committed state again. Each delivery attempt prepares the Session once and uses the Store's current
control watermark as the command predecessor, including non-domain controls.
Settlement names the round and message from the original reservation.
Command preparation and settlement re-read current revisions on contention.
Capacity and revision contention are retried at most six times, with exponential
10–320 ms delays; persistent failures remain visible and stop the driver. Busy
reserve attempts wait for idle admission. Store errors and unknown commit outcomes
are never replayed. The driver's cancellation and cleanup deadline bound retries.

## Workspace schedules

Owner-managed tasks that create conversations live in the Base domain
`rsi.workspace-schedules` v1. The `tasks` table holds one row per rule.
The Workspace registration, title, prompt and [timing](../../rsi-agent/schedule/README.md)
are sufficient to save a rule before any Session exists. An existing
conversation remains a Session-owned reminder. Saving a Workspace task
neither creates a placeholder Session nor sends a prompt.

`new_once` allocates one reserved Session ID and a first delivery message ID
on creation. It creates the destination on first use, then reuses it.
`new` allocates a fresh pair for each delivery. Both freeze the creation
sandbox and approval ceilings, require an unprotected root and preserve
the selected Workspace ID. An optional creator Session narrows these
ceilings and supplies its preset. The caller must have current read access
to that Session, independently of destination access. The Session owner
supplies its selection even before the first Turn. A missing creator
rejects the request. Unavailable policy data prevents creation.
A protected or delegated creator cannot create an unprotected
destination. Delivery intersects the frozen sandbox with current
destination permission and refuses a weaker approval policy. On that
refusal before first submission the Host releases the unpublished
destination draft. Retrying resolves new defaults under the original
ceiling at the same reserved IDs. A linked Session keeps its own policy.

Creating, retargeting, running, resuming or changing future instructions or
timing also requires the caller's current Use grant for the destination.
The [Workspace ingress](../../rsi-workspace/protocol/README.md) admits the
exact registration and the Schedule owner retains its guard through publication.
Editing only the title or pausing must preserve a suspension. After
registration or grant loss the Host owner can still read history. When
no delivery is pending the owner can also pause or remove the task or
retarget it to an authorized registration. Host delivery of
previously admitted work retains its original execution identity and ceilings.
No caller credential or grant is stored in a task.

A pending record binds one UTC occurrence and message to a destination
before Session submission. Each retry checks the canonical Store inbox.
A matching application message is sufficient to confirm delivery even after
restart. A missing destination permits initial creation at the reserved ID.
An occupied unrelated ID or conflicting message never authorizes reuse.
At startup, the Host also restores the running status of a confirmed
delivery that is still queued or executing. Only the latest receipt for
each task can hold it. The owner checks the ready and open indexes before
reading an exact message. Unrelated Turns do not hold a task. The existing
idle wait releases it without changing the task revision or sending input.
An absent registration suspends the task with `workspace_not_found`.
Archived targets hold the original deadline. Manual runs share admission
without advancing timing. An automatic run settles only the latest due
occurrence and advances once. Each confirmation retains the newest twenty
records, including whether the run was manual and the instruction as
delivered. Equal prompts share a single saved value. Immutable task
snapshots share the text of previous instructions through reservation,
submission and confirmation. Once a receipt is trimmed, only older
readers can keep its otherwise unused text alive.
Reads and observations use the storage domain snapshot without file I/O.

The managed Host browser and local operator use `rsi-schedule` v2.
Mutation replies distinguish a rejected input or grant from an unknown
storage outcome. After an uncertain creation, inspect the current catalog
before submitting again.
`schedule/observe/2` supplies the current task list on subscription and
after changes. A snapshot covers every change through its publication
revision. A batch or burst while a reader is busy produces one fresh list,
then observation resumes with later changes. A task ID and its revision
identify its saved fields. Live `running` and `archived` flags can change
without a new revision. Only a task with a confirmed delivery can have
a running destination. Until then Session delivery holds do not republish
the Workspace list. The first creation and delivery still wake the observer.
A reused task names its current receiving Session only after its first
confirmed delivery. A fresh-Session task links to its latest delivery.
The observer watches archive membership while any task has a link. It
samples the same committed Navigation view as the dispatcher and sets
`archived` for the linked Session, even outside the current sidebar page.
An unrelated Session hold or archive must not republish the catalog.
Compare only the live flags of delivered tasks at the same committed
table revision. Drop the table before waiting for another update.
Only an archived reused destination holds the next run. The flag stays
out of the saved task.
`schedule/change/1` accepts create, edit, run, delete and
clear-ended commands. Edits and removals compare the observed revision.
Clear-ended checks the whole selection against one committed table and
one delivery view under the writer. A stale, missing, running or unfinished
task leaves the selection untouched. The accepted batch uses one deletion.
Changing the Workspace or new-Session mode starts a new destination reservation
under the same creation ceiling and preserves existing records. Restating the
current title, instruction or cadence alongside a new destination preserves
the existing deadline. An edit that changes neither the destination nor
the [reminder](../../rsi-agent/schedule/README.md) is rejected before writing.
`schedule/history/1` reads saved instructions and receipts for one task.
The shared Host clock controls both types of schedules. Workspace
deliveries share a writer with edits and deletes and use no per-rule timer.
The timer skips the exact Workspace task revision whose publication
failed. A later edit or deletion supersedes that failure. A failure that
still applies at shutdown prevents a clean stop, including when storage
cannot establish the outcome. A restart reconciles durable attempts
against the inbox. Other rules continue to run. Workspace publication
errors do not belong to the destination's Session reminders.

The same calendar supplies the next armed task for authorized navigation
rows. A reused Workspace destination becomes eligible after its first
delivery. New-per-delivery tasks have no associated conversation to mark.
The calendar retains an explicit title and identity alongside the deadline,
without keeping an instruction or querying Session storage during navigation.

Session retirement fences dispatch. Under the workspace writer reconcile durable
retirements before management and timer work and at startup. Remove NewOnce
tasks including paused tasks. Clear a matching New pending run and rotate its
reservation. Release matching calendar, hold and failure state. A no-op emits
no changes. A failed write keeps the cleanup pending for retry.
