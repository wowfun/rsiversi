# rsi-agent-schedule

Schedule owns a bounded reminder domain, pure reserve/settle commands, model
Tools and a projection. Its live native Host controller is supplied through a
Local contract; domain state and projection never grant execution authority.
The domain resets on fork. Host startup reschedules enabled reminders from
their committed state, including existing reminders. A consumed one-shot or
inactive reminder stays inactive. An accepted occurrence is reconciled by its
original message identity before another occurrence can reserve a Turn.
An unclaimed input left by an interrupted Host keeps its original admission.
For linked delivery the current Schedule callback and exact committed reservation must still match
before the Kernel can claim it. Claimed or terminal occurrences keep their
existing Turn identity.
The domain rejects codecs other than `SCHEDULE_CODEC_VERSION`.
The reservation retains a single exact input. Its text consists of the
reminder ID, UTC occurrence and round in a fixed header, the bounded prompt
and the fixed automatic-work suffix. The reader checks that framing and the
inner prompt even when the reminder has been edited or deleted. The accepted
message remains the authority for delivery and recovery.

The Host owner can schedule work in a retained root Session through the
ordinary `rsi.schedule.change` Session command. It accepts one of two actions.

- `create` takes a prompt, rule and optional `new_session_interval_secs`. The command request ID identifies the reminder. An optional `title` labels the task independently of its prompt.
- `edit` takes the exact observed reminder in `expected` and a patch to
  `title`, `prompt`, `rule`, `active` or `new_session_interval_secs`. The command refuses stale edits, including
  changes to delivery state since the observation. Each patch affects only
  that reminder. Editing text, toggling a reminder or restating its existing
  cadence keeps the committed UTC anchor and deadline. Daily and all seven
  weekdays are the same cadence. A changed rule starts at the controller's
  current clock reading. A relative delay is measured from that reading.
  An edit with no effective change is rejected without publishing a revision.
  The shared reminder editor distinguishes a title change or pause from
  changes to future delivery. The latter include resuming a paused rule.

Absent or null on creation, `new_session_interval_secs` selects the linked
Session. A whole number from 60 through 604800 selects a fresh independent
Session per delivery and sets the minimum delay in seconds from confirmed
admission, for manual and automatic runs alike. On edit, omission preserves the
destination and null restores linked delivery. An edit never shortens an
existing hold. Protected sources cannot dispatch to an unprotected destination.
The rule determines recurrence independently of this delay.

Independent conversations, including independent history forks, can host
their own reminders. Drafts and delegated children cannot. In Plan mode the
command only accepts a pause, which affects future occurrences. A consumed one-shot cannot be restarted by an edit. No change replenishes
the lifetime allowance, discards the last delivery's rate limit or changes an
already accepted occurrence. The scheduler evaluates the current rule on its
next admission, including after an overdue paused reminder is resumed. The
ordinary Session command receipt owns retries. A command publication observer
notifies the captured controller after durable acceptance. Rejection and
unknown persistence never activate work. Saving does not submit a Turn.

An operator can delete a retained reminder directly. Deletion removes its future
occurrences and display history. An outstanding cross-Session attempt must
finish before its reminder can be changed or deleted. Any accepted linked input keeps its exact identity, prompt, lifetime charge
and settlement, including across Host restart. The confirming client identifies
the reminder and its Session; deleting an absent reminder has no side effects.
For an attached or executing Session, the manager also injects a held change
notice into the next model step. Its title is quoted display data. The notice
does not dispatch a Turn. A cold Session has no notice to deliver, and a full
mailbox still permits removal of the rule.
Model-facing Tools may create, resume or delete reminders only in an initial
human-origin root Turn. An automatic Goal/Schedule round and a child cannot create or replenish
automatic work. Each mutation is authenticated against the exact started Tool,
committed through a typed domain proposal, reconciled by its canonical receipt,
and then armed in the accepting Host generation. Results distinguish
created_armed, created_disarmed and persistence_unknown. A successful
`schedule_create` returns its own `task` with ID, explicit title when supplied
and UTC deadline. The other mutating Tools return the receipt and diagnostic.
Only `schedule_list` requests the complete task list. Cancellation or uncertain
persistence never arms work. Creation fixes the deadline at the first validated clock observation. A validated
mutation revokes its previous timer owner and awaits reservation cleanup before
committing. The current Plan policy still governs admission. If cleanup changed
the Schedule revision, the same edit is applied to the updated state.
The Tool retains the selected Schedule state and exact revision while awaiting
cleanup. The commit captures a fresh policy guard. Neither wait for commit
nor arming needs the full set of other domains.
If persistence rejects the mutation, existing intent remains disarmed for explicit
resume. A known committed mutation whose arming fails returns created_disarmed,
including its receipt identity, rather than presenting it as a rejected create.
Plan mode denies model-initiated scheduling mutations.

A Session holds at most 16 reminders and spends at most 100 automatic parent
Turns across its lifetime, including deleted reminders. Prompt text is limited
to 2 KiB UTF-8. `after`, `at` and `at_local` create one-shot reminders.
`at_local` uses `date` YYYY-MM-DD, `time` HH:MM and the explicit IANA
`time_zone`. It rejects a missing local minute and resolves a fold to its
earlier instant. Every deadline must fit the same Jiff timestamp range as
a calendar occurrence, including on reload. `every` requires at least one
minute. Its first deadline is one interval after creation or a cadence
change and remains the UTC anchor. An accepted occurrence ends the rule
when no later deadline fits the calendar. A `cron` rule takes a numeric
five-field `expression` (minute, hour, day of month, month, day of week) and an
IANA `time_zone` (`UTC` or an Area/Location name). The expression is bounded
to 512 UTF-8 bytes and the zone to 255. Fields accept lists, inclusive ranges, wildcards and steps on
ranges and wildcards. Sunday is 0 or 7. When both day fields are restricted,
either may match. When either starts with a wildcard, both must match.
A missing local minute in a clock change is skipped. A repeated minute runs
once, at its earlier instant. Creation requires a future occurrence.
Late confirmation advances to the first occurrence beyond both the reserved
occurrence and confirmation, coalescing any additional missed intervals.
The durable rule retains the expression and zone alongside its UTC deadline.

Titles contain 1–120 non-control characters after trimming. Untitled linked
reminders use the first nonempty prompt line for display. Calendar authoring
also accepts `daily`, `weekly` and `monthly` with a local `time` in HH:MM format
and an explicit IANA `time_zone`. A weekly `weekdays_mask` sets bits 0–6 for
Monday through Sunday. Daily normalizes to all seven days. Monthly uses
`day` 1–31 and skips months without that day. The same civil-time gap and
fold rules apply to all calendar forms.

An `rrule` contains a two-line RFC 5545 string in `rrule` with a UTC or
TZID date-time DTSTART and one RRULE. Minutely, hourly, daily, weekly,
monthly and yearly frequencies accept positive INTERVAL and either COUNT
1–1000 or UTC UNTIL. WKST defaults to Monday. Day-or-longer frequencies
accept BYDAY, BYMONTH, BYHOUR, BYMINUTE and one BYSECOND. BYMONTHDAY
and ordinal weekdays apply to monthly and yearly rules. BYYEARDAY and
BYWEEKNO apply to yearly rules. Ordinal weekdays cannot select week
numbers. BYSETPOS selects up to 31 positive or negative positions among
the other BY selectors in each period. A period must have at most 10,080
possible candidates. Unknown or repeated fields and nonexistent start
times are invalid. COUNT applies to actual distinct instants. Restating
the current fixed interval during an edit preserves its anchor.

A late recurring reminder
coalesces missed occurrences into one Turn, then advances to the next anchored
or calendar occurrence. The reservation identifies the latest due occurrence
even after a long pause. Its mailbox identity is `schedule-round-<round>` in
the owning Session, whose lifetime allocation never reuses a round.
The earliest eligible deadline runs first, even after a delay that leaves
several reminders overdue. This deadline includes the previous delivery's
spacing floor. Ties use the original deadline and then the reminder ID.
The controller can preview the next due input without constructing a successor
state. The command recomputes the same input at the frozen time, advances the
rule and retains that input in the reservation. A mismatch rejects publication.
Only the command computes the following calendar occurrence. Arithmetic is
checked. One due reminder reserves through the shared idle
continuation admission; Busy neither spends budget nor revokes the owner.
Ordinary Tool execution remains available during the resulting finite Turn.

An operator may run any retained reminder in its selected destination, including a
paused or consumed reminder and one in a Session with no automatic rounds
left. The linked manual follow-up starts a new Turn with Schedule command provenance.
It keeps the original deadline, recurrence, enabled status and automatic
allowance. An archived target holds delivery while the navigation service
reports it archived.

Each reminder retains the latest delivery's mailbox identity and the UTC
instant when it may be delivered again. Both delivery paths hold a reused
target through its activity. The linked one-minute interval starts at the scheduled
occurrence for a recurring automatic delivery and at admission for a one-shot
or operator delivery. The catalog and Session projection share that deadline.
`ScheduleController::delivery_holds` reports Session-owned reminders only.
A request ID identifies a reminder within the Session that created it.

The `rsi.schedule.next` Session projection gives the next automatic reminder
as a linked `ScheduleMark` with its ID, optional explicit title, effective
UTC deadline in milliseconds and `workspace: false`. Its selection follows
the same order as admission.
The result is JSON null while an automatic reservation or cross-Session
attempt is pending, when all rules have stopped or when the lifetime
allowance is exhausted. The projection describes the observed rules.
Only the Host can admit a delivery. Instructions, recurrence and receipts
belong to the separately authorized task catalog and `schedule_list`.

For fresh delivery the source commits a single `DeliveryAttempt` before
creating the destination. The reminder, UTC occurrence and lifetime round
identify an automatic attempt. The existing reservation holds its exact input.
An operator attempt uses its command message identity and admission time
without allocating a round. Both retain a stable destination Session ID.
Presence means pending. Only confirmed admission transitions the attempt to
a delivery receipt and frees the source for another round. It never queues
input in the source or waits for the independent Turn to finish.
The latest receipt and up to 19 older receipts per reminder contain message,
destination, occurrence, optional round and admission times, without prompt
copies. Trimming the oldest receipt cannot touch a pending attempt.
Only history reads include older receipts. Sessions without Schedule activity
allocate no durable Schedule state.

Resume accepts one to sixteen distinct reminder identities. It validates the
entire selection before changing any rule and keeps the lifetime
budget. Selecting the reminder of an unsettled accepted reservation also permits
cleanup after restart, including a consumed one-shot or exhausted allowance; it
never reactivates a consumed reminder or refunds an accepted round. An overdue one-shot fires at most once. A completed/failed/cancelled
accepted round remains charged. Human input has priority and eligible Goal and
Schedule owners alternate. UTC time and timer waits are injectable. Dropping a
clock wait disarms it. Only the [Host dispatcher](../../rsi/schedule/README.md)
owns the shutdown signal. Deterministic tests use an injected clock.

Model-initiated Schedule mutations guard the observed disabled plan-policy revision at Kernel
commit admission, including after disarming an earlier controller. A concurrent
policy write rejects the mutation without rewriting the policy domain.

`ScheduleController::mark_tasks` supplies a batched view of the upcoming
task for visible conversation identities. Its optional display title never
falls back to the instruction. The caller owns Session visibility and the
service owns active timer state.

The Schedule mutation ID uses the Tool intent Fact sequence. This uniquely
identifies a call within the Session that owns the domain receipt.

Session retirement disarms live owners before deletion. The Host receives committed
retirements to remove destination holds and reconcile reusable workspace tasks.
Startup recovers missed notifications from the Store tombstones for current destinations.
