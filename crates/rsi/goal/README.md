# rsi-goal

Control DTOs and observation contracts are portable. The controller factory and
driver compile only for native Hosts; browser clients use Session API and do
not create a local scheduling owner.
Each in-process Goal snapshot retains its captured immutable Session Header.

The Host-generation Goal controller owns a bounded set of at most 64 live
Session drivers, with one lease per Session. GUI detach leaves that owner
running. Host withdrawal revokes leases, discards pending continuation input,
cancels and joins drivers. Startup is disarmed. The controller admits activation against a committed
Goal action as described below.
Shutdown gives the existing driver and its final settlement one shared 30-second
deadline from stop. It revokes scheduling and drains the same future before
reading final state. The owner and driver share one live reservation. Each dispatched mutation
retains its original request, message, kind and the evidence needed to
reconcile it. A draft-first reservation commits a baseline, so reconciliation
uses the canonical message receipt and matching durable Goal reservation
with its input digest. Other mutations use the invocation digest and
canonical command receipt. A definite result or matching receipt releases
this evidence.
An absent receipt cannot prove that a
retained Kernel mutation has stopped. Timeout reports unresolved identities and
never replays the mutation or claims clean shutdown. Final live-state publication
does not wait beyond that deadline for the control gate.

Each round atomically reserves by an internal command/CAS and accepts the exact
frozen message through idle Kernel admission. Busy preserves the live owner and
waits for Session changes without charging an allocation. When an active Goal
edit invalidates a queued attempt, its armed driver can issue a new attempt
at the same round number after the Kernel records its pre-claim discard. A draft first round
computes a private candidate baseline and publishes it only with acceptance. Claim uses the existing atomic
activation/Turn/Step/input path. Neither receipt reads nor uncertain outcomes
start a new round. A Store failure disarms and retains the original reservation
identity; the controller does not fabricate a persisted blocked state.

Pause revokes before pending-only discard and lets an already claimed Turn
finish. Cancel also targets the exact automatic message or claimed Turn.
The driver prepares only the next reservation from the current Goal. It passes
ownership of its frozen text to admission; the previous round stays in place.
Explicit block and completion check the caller's expected revision before
disarming a live driver. A stale command leaves the current owner's lease intact.
A trusted application's live disarm revokes scheduling for the addressed
Session. It preserves the durable Goal, its revision and any admitted Turn.
Disarming an idle Session creates no scheduling owner.
Ordinary waking input has priority at acceptance and claim. Driver state is
separate from the pure durable Goal projection and is explicitly unavailable
after its owning Host generation ends.

`GoalSession` is the standard Session owner's narrow bridge: it serializes draft
freeze/publication with other draft mutations, prepares Workspace access through
the existing Session path, and supplies canonical domain/message/Turn reads.
The controller holds that bridge during execution. It never imports the standard
Session implementation, and the Agent Goal plugin never imports this controller.
Application controls carry an immutable request identity and expected revision.
A trusted application may supply the millisecond timestamp it assigned to a
Goal change. The native command receipt binds this timestamp to the action.
The Store records its own commit time.
The controller validates the invocation at admission and transfers it to the
Session. A lost reply can be reconciled only with the original request's digest.
After control admission, shutdown, panic or timeout can leave its command outcome
unknown; callers retain that original identity and reconcile its receipt.
Arming requires a successful command receipt matching the latest captured
revision. A native client arms with create or resume. The application can also
activate an already committed edit when its original Goal service remains
armed. A trusted edit on the Goal already being driven shares that driver and
its charged round. A native participant edit preserves the current activation.

Pause/cancel revoke scheduling for the addressed Goal before waiting for
the per-Session control gate. Recovering an old command receipt can report
that command's outcome. It cannot pause, discard or cancel a different
Goal's reservation that now occupies the same Session. A pause or cancel
from before the current activation also cannot preempt a resumed driver.
This holds while the resumed round finishes under a later pause, too.
Within one activation, Pause and Cancel still revoke scheduling before
waiting for a command receipt, including on a revision conflict. Without
a live owner, only the latest command can recover settlement.
A pending-only discard or a claimed Turn's natural terminal outcome is settled
through the retained revoked lease. An allocated input that was never accepted
stays unresolved on Pause with its original identity; explicit Resume can
reconcile and submit that allocation. Explicit Cancel abandons it without
provider execution. A paused or blocked Goal must be completed or explicitly
cleared before it can be replaced. Editing an armed Goal retains its lease
and uses the new cap for subsequent rounds. Outcome reads
do not fabricate a discard, abandonment or refund.
A draft published by human input still has zero automatic allocations. Its first
automatic round uses the ordinary durable reserve transaction once idle.

Execution outcome uncertainty remains a distinct error through the Goal and
Session adapters, even when no domain-command request identity is available.
It never becomes a definite backend rejection or authorizes replay.

Disarm continuation before [tree deletion](../session/README.md#interactive-tree-deletion) waits for settlement. A timeout leaves the goal stopped.
