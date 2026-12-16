# rsi-session-ui

This ordinary application contribution plugin owns Session and Tool inspection
cards over `rsi-ui`. It contributes an application-independent Session surface,
a Tool block renderer, and exact-source paging actions. Web and TUI render its
closed views and forward bound references without branching on its factory id.
The Session details card identifies the attached Session. Each Tool card owns
its own arguments, results and rejection details.

`SessionUiTargetFactory` runs in the actual Shell surface and requires its
`SessionControllerContract`. Controller replacement therefore retires the UI
target through Meta's existing dependency graph. It publishes `UiTargetContract`
in the same isolated Local mapping. The application never supplies a Session id
to a contribution callback or creates another observer for a card.

The conversation renderer borrows shared `ToolState` and source membership.
Other blocks show a bounded text preview and their first 32 exact references;
the application source list remains the complete retained reference browser. It displays
intent completeness, phase and exact argument/result/rejection actions. Source
reads use the existing controller-owned exact Fact reader and closed `SourceRef`.
The plugin owns a 16 KiB raw UTF-8 page preference within the conversation window
ceiling; neither the card nor paging payload retains a Fact.
Tool output references use pages of 32 links. Continuations carry only the exact
ToolResult source and offset, re-read that Fact under the current Session target,
and preserve access to every reference without exceeding the view element bound.

Completed `apply_patch` blocks additionally bind an inline Presentation. The
source captures only their exact ToolValue reference. Its owned asynchronous
model reads only the `evidence` subfield, bounded to 96 KiB pretty JSON, and
validates the version-1 32 KiB compact envelope before rendering recorded diffs.
Missing, oversized or unsupported evidence is explicit; it never triggers a
filesystem or git read. Omission is shown separately from an empty effect list.
The same model and standard renderer serve inline and detail presentations;
complete result paging remains available through the existing source action.

Frozen human references expose an inline card with their recorded origin,
capture horizon, omission state and bounded preview. Read actions carry only
the recorded Session/Fact/content index and byte offset; the Session reference
service verifies the durable entry and immutable envelope. Each page is 8 KiB.
No history card recaptures its source or accepts a caller-supplied CAS digest.

Goal and current-Turn Jobs are separate contributed surfaces. The target watches
the controller's existing projection cache and its one live Goal observer, then
invalidates only this target's presentations. The Goal card decodes and validates
the cached projection directly. Rendering reads the existing snapshots without
adding a subscriber. Goal shows durable phase, allocated rounds, model report
and process-local driving separately. An unavailable driver cannot supply an
armed state or authorize new actions. A pending receipt remains checkable
even before a durable projection arrives. Check control result binds the
displayed request ID and cannot inspect a later control.
Show the disarmed state once and preserve distinct stopping and failure details. When the stopping
reason repeats the model's report, the card shows the text once with the report's
source Turn. A distinct controller reason and a model claim both remain visible.
An explicit completion names the Host owner, a Session participant or the
plugin that made the decision. Goal buttons bind the displayed revision
and action. Rendering never mints request identities. Invoking a valid form
allocates the control identity and, on creation, the new Goal identity.
Create requires a positive whole-number round cap. Pause leaves claimed work
running, Cancel targets
the automatic round, and Resume never resets allocations. An active, armed Goal
offers Pause. A paused or disarmed Goal with an unallocated round offers
Resume. A participant can mark an active, paused or blocked Goal complete while its
current round finishes. A paused Goal identifies an outstanding round until its settlement arrives. Clear releases the Goal slot. The creation form is available when the slot is empty or the previous Goal is complete. Unknown controls keep
their exact identity and expose receipt checking without automatic resubmission.
Known control rejections remain visible across live and durable refreshes until
the next explicit control. Live Disarmed alone does not prove that the independent
durable projection has delivered the preceding round's settlement.
Jobs reads [finite current-Turn status pages](../session-protocol/README.md); controls offer refresh/paging,
never acquire, wait, read output, report or kill. Terminal diagnostic previews are
bounded and marked when shortened. Closed/finished scopes are shown unavailable.

Tool cards expose stdout/stderr and generic typed text references when the target
has the read-only Spill capability. A locator already exposed by a stream has no
duplicate generic action. Output actions validate the
closed cache identity and decimal-string offset before I/O, capture that target's
reader and cancel on detail/target retirement. They read 16 KiB per page, within
the Process hard limit, and display safe text or exact hex with source byte
offsets. Pages never create a process, reopen a file or reconstruct missing
cache contents. A missing/evicted cache result remains an explicit read failure.
Text/hex toggling rereads the same immutable cache identity; provider withdrawal
can make a later page unavailable. Cache admission, retention and remote access
remain owned by the Process domain. Media byte access remains separate.

Read actions acquire the actual controller before I/O and cancel on detail close
or either owner retiring. An admitted mutation's ownership is independent of a
presentation waiter. Both adapters discard responses from closed detail or target
generations. Tests use deterministic Session fixtures; native/Worker and visual
product evidence are reported separately from live-provider evidence.

`SessionUiBinderFactory` is the explicit server export policy for `scope.kind =
session`. It accepts a validated Session id from an authenticated or trusted local
API origin, following the Session API's existing deployment-wide attachment
policy. It never accepts a raw Context, Local key, filesystem path or caller
origin in the scope. Revoked origins are rejected before creating a target.

A catalog read checks attachment to the requested Session under the same origin
and releases the handle immediately. It opens no controller or subscriptions.
Each actual observation is a real child `ScopedProfile` with isolated controller, observation
sink and target slots. It retains the ordinary Session controller and its domain
facets; observation delivery invalidates only this binding's target through a
private weak registration lease, attached after target activation. Before that
activation no presentation exists; an early notice needs no retained replay.
Session details shows the fixed Session ID. Its export attaches the controller
without opening live feeds. The Workflows export also defers controller feeds.
After the controller attaches under the actual caller it subscribes to the
Kernel's coalesced change hints for that Session before reading the first view.
Each change rereads canonical Workflow data. Neither a live Goal baseline nor
an initial projection can invalidate its displayed input ticket. Other exports
use the ordinary controller feeds.
The controller publishes the latest projection once its sink accepts it. This
publication alone invalidates projection readers, so they see the new value.
The export sink does not invalidate readers before the cache update. Presentations never retain
a separate Session observer or Fact-page lease.
The UI API closes presentations and drains admitted actions before the binder
closes this Profile. A cancelled startup waiter leaves owned startup and cleanup
with the binder task tracker, including results which the waiter no longer receives.
Dropping a delivered binding also schedules owned Profile shutdown. Its binding
slot stays held until that shutdown finishes; a discarded response cannot leave
an orphan controller or release admission ahead of actual cleanup.

Each server target also publishes `UiBusinessApiContract` in its isolated mapping.
Its `SessionTargetClient` retains this binding's trusted origin and permits only
the controller's Session. Portable presentation children consume this explicit
facet; neither the UI source nor a presentation identity selects a global API.
`web_fetch` and `web_search` additionally contribute a recorded-source card.
It uses the [Session pair](../session-protocol/README.md) and checks the
request, result operation and bounded retrieval DTO. Previews and text paging
read only those durable Facts. Neither model content nor a card can initiate
network retrieval; URLs remain plain attributed text for explicit user use.

Tool output references, recorded sources and completed Tool details use the
controller's existing Session handle. Contract fields and bounded JSON previews
render as literal data.

Exported Session UI children bind their Session service to the actual API origin
before controller activation. Source consumers also receive a server-only bound
Session source capability from this child: it selects the current execution lease
for the controller's exact Header, retains finite read activity, and never infers
Local authority from the absence of a caller. The capability is not serialized or
exported to browser code. Each source request rechecks the same origin's Use grant.

Only a Host owner sees actions to cancel an automatic round or a running Workflow.
Pausing a Goal lets the admitted round finish.

Workflows is a shared Session surface for Web, native Desktop and TUI (`/workflows`).
The local controller watches ProgramRun invalidations on the existing Session observer
and rereads Kernel snapshots; there is no client lifecycle reducer. Latest history
captures a new server watermark in its history request; older pages retain their
seed. A list entry shows the state, any named phase and child settlement when
there are children. Each Open action identifies its row within the page and
carries the exact run ID. Detail exposes that ID. Control positions stay in
typed navigation and cancellation data.
One bounded pane selection retains only the current list cursor, setup view,
detail request or admitted child identity.
Each render captures that selection once before I/O. Child actions carry the
displayed canonical revision, so navigation needs only its selected child page
and rejects a stale snapshot instead of silently recapturing a newer revision.
The setup action and empty history show coarse Host readiness separately
from captured Session tools and plan state. Opening a populated page, inspecting
a run or displaying a lifecycle update to either requests only its own data.
Run detail includes finite child receipts, frozen script/result pages and user
cancel. Refresh reads an unpinned first page once. Refreshing a pinned fragment
first obtains the latest revision for the selected run.
A fragment request omits child rows and keeps navigation back to the children
at the displayed revision.
Orphaned runs require startup recovery. The cancellation receipt confirms acceptance;
the current run snapshot alone labels cleanup as pending until its canonical
terminal outcome. Child navigation reuses the Session
tree's existing read-only history inspector and does not open an interactive branch.
Detached run_workflow cards describe the returned invocation and offer Open workflow;
they never label that returned Tool result as completion of the background run.

Refresh current view rereads readiness and the selected page without navigation or
execution. Detail refresh recaptures the current canonical revision; history refresh
keeps its fixed-watermark cursor. Host readiness is observed on reads, independently
of the Session Program and projection invalidations.
