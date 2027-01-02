# rsi-session

The Host owner can import into a registered workspace under its execution
admission. The Session owner resolves the current default preset, settings
and generation exactly as for a new conversation and commits the complete
[historical prefix](../../rsi-agent/store-protocol/README.md) with its Header.
There is no intermediate blank, persisted ZIP, prompt submission, model
invocation or tool replay. After commit, [Navigation](../navigation/README.md)
enrolls the new identity. A failed enrollment returns the saved identity
with `enrolled` false. Callers must stop on this result or an uncertain
write and never replay a mutation automatically.

File submission resolves the optional file reader at admission time, so a
Profile-installed namespace can become available after the Session service
starts. The selected reader verifies the immutable object before mailbox
admission. Session facts retain only `FileRef`; provider request assembly owns
location projection and never makes file bytes part of the prompt.

`wait_idle` returns immediately for an unpublished draft and delegates published
driver quiescence to Kernel. It is a read owned by the handle lifetime, with no
mutation, publication or reservation of future idle state.

The [exact acceptance read](../session-protocol/README.md) moves the Store's
owned control-record body directly into the reply. It avoids both a body clone
and an additional queue-index lookup; handle admission and read lifetime still
apply.

For published Sessions, cancellation checks the calling device against the current
managed Web slot, or admits a Local caller, before delegating to Kernel. Explicit
Goal cancellation applies this check before transferring work or
revoking the Goal scheduling lease.
A caller with access to the addressed Session can mark its Goal complete as a
participant. Operator and plugin attribution require their respective authorities.
Session-wide cancellation delegates one atomic durable inbox/Turn stop to Kernel.
For an unpublished draft, clearing input drops all held command inputs in one
revision while retaining command receipts and domain state; keeping input is a
no-op. Neither form publishes the draft. The result acknowledges the operation,
not executor convergence, and the adapter does not replay an unknown stop.
Inbox-only cancellation clears a draft identically; for a published Session it
preserves execution and suspension while atomically discarding pending input.

An unpublished manual fork retains a hard source lifecycle owner until first
publication or release. This blocks product purge while preserving source Turn
admission. A Store validation lease alone is not collection ownership. Once the
child Header commits, its canonical history reference retains the source instead.

A manual fork with no explicit preset inherits the source's selected Agent
preset at the fork boundary. A manual ForkDraft requires an unprotected source at the authorized execution
location. Revoking the creating device cancels preparation. The draft captures an immutable completed-turn history boundary and prepares its transformed
domain baseline without publishing a Session. Creation retries keep that exact
draft cut. Its first input publishes an independent root with historical provenance;
the source's active execution, child controls and completion notices are not
inherited. Each inherited transcript page stays inside one captured interval.
The [recorded attempt](../../rsi-agent/session-protocol/README.md) supplies
the two bounded assistant fields. A page aligns claims with their prepared input
and omits any entry without visible content except Tool results and imported
rows. Plugin record reads use the child's selected descriptors and retained
CAS objects before its first input. The view reports the prepared domain's first
revision and a zero local Fact watermark. An absent domain has revision zero.
Reading its records leaves the draft unpublished.
Expiry or discard releases unpublished CAS retention. Draft preset
changes must revalidate the captured domain baseline against the selected catalog.

Purge response waits have a 60-second deadline and report the original operation
identity as an unknown outcome on expiry. Actual Store work retains its maintenance
permit and lifecycle fences until completion; a timeout cannot prove that native
I/O stopped. Navigation and Spill cleanup run after releasing that Store permit. A competing
request from the same principal with the exact same operation and selection reads
the existing receipt without reacquiring that permit; absent acknowledgement is
still OutcomeUnknown. It never starts a second mutation. Different operations
receive Capacity while Store work owns the single lane. A live
hard owner returns a Busy preview before retirement; unattributed lifecycle close
contention returns Capacity. The separate 30-second drain deadline is shared by all selected
readers. Retired streams emit ShuttingDown once, then EOF. A guarded stream
transfers its opening lifecycle read and protection lease to the worker.
Setup releases draft activity and execution admission at handoff. Later
captures acquire draft activity only while reading. The worker owns the
source until it exits, including when a caller leaves a stream unpolled.
Each request authorizes one item, with access checked again before delivery.
Dropping the stream interrupts idle and pending reads. Authorization failure
ends demand before delivery so retaining the error cannot pin the source.
An uncertain purge admission retains its closing owners and kernel reservations
until a subsequent Store binding read settles admission. An absent binding after
the writer has returned reopens new attachments; an existing binding permanently
retires the old generation. Status and subsequent purge requests reconcile this
single outstanding admission before proceeding. Internal binding resolution does
not require execution grants; receipt reads and new mutations still do. Failed
resolution retains its owners and returns Capacity without revealing another
caller's operation identity.
Draft and attached handles share the captured immutable Header with their
readers. Once first publication and workspace enrollment finish, attachments
in the same live lifecycle epoch can reuse that Header while a reader or
handle holds it. A miss checks the draft owner before asking
the Store for an attachment Header. Blank reservations go through the draft
owner even when their Header is present in storage.
Each attachment checks the caller, Header protection and location independently.
The [recorded Tool result](../session-protocol/README.md) is a finite read.
It reads only the two named Facts, then follows bounded control pages up to
the intent's generation cut. It subscribes to no live stream, consumes no
observer capacity and skips the catalog for Tool errors. The declaration
resolver reads only the named Tool in the selected generation.

Derived conversation tail reads (`conversation_history_before`) project visible
user, assistant (text + reasoning), and tool entries in one pass over the
selected backward page without re-encoding `ModelAttemptSettled` chunks or
loading unrequested Headers. The same reconciled state supplies the root
identity for the [history projection](../session-api/README.md), including
empty drafts. The Host retains up to 16 immutable tail pages
keyed by Session ID, limit and [reader class](../session-protocol/README.md).
The Host resolves owner status before each lookup. Readers of the same class
share the page while both Store watermarks match. No credential or grant
enters the key. An earlier cursor bypasses the cache.
The outline uses the projected earlier count and an admitted, read-only
lookup for the single mark a reader asks to preview. A lookup neither
attaches a new observer nor materializes the entire history.
Attachment retains its lifecycle gate before reading a Header. This joins any
concurrent retirement even when no older handle survives; durable tombstones
reject later attachments without retaining every retired identity in memory.
The directory admits up to 1,024 live gates. It reuses a live gate by identity,
replaces dead weak entries and collects unused slots before refusing capacity.
A dead weak entry carries no open Session or admission rights. If the live
gates fill the directory, the service releases idle expired drafts before
deciding that a new lifecycle cannot fit. The two directories never hold
each other's locks during reclamation.
Finite projection, resource, reference, command, job and metrics reads observe
Session retirement. Evidence workers retain ownership until dispatched Store I/O
returns, then stop before further reads or cache publication.

Native workspace canonicalization uses the shared
[path representation](../../rsi-workspace/path/README.md) after verifying the
physical directory.

An unsupported Media or Agent Store capability becomes Session API unavailability,
not invalid caller input; backend diagnostics do not cross that projection.
Fresh Session preparation rejects an unavailable requested Agent preset as a
bounded invalid-input diagnostic before publishing any durable Session. Composition
capacity and shutdown retain their admission errors rather than becoming an unknown
mutation outcome.

Metrics acquisition supplies each Session's immutable output budget table to its
reducer, including separate child tables during tree scans. It never derives a
historical request cap from the current live model catalog.

Request-evidence reads bind an exact ModelIntent sequence in the attached Session.
Tool inspection lists the recorded function names, hosted tools and tool choice.
It compares complete definitions against the preceding intent of the same purpose
in that Session. It exposes the compared sequence or the recorded omission.
When a tool section references that preceding intent directly, the comparison
reuses the original already verified for the selected request.
Schema bytes remain available through the existing paged Tools section.
The Session owner resolves one direct original-inline reference per selected
section, checks its digest/length and returns at most 256 KiB aligned UTF-8 bytes.
Reads neither reconstruct context nor acquire execution authority. The API client
validates the echoed identity, page bounds and unavailable state.
The service generation retains only selected section text, digest and binding:
64 entries / 64 MiB, with four concurrent cold loads shared by all Sessions and
handles on the service. There is no cold-load queue: a new distinct load returns
retryable `Capacity` when no worker or retention capacity is available. Cache
hits and coalesced requests do not acquire another worker. Each cold load reserves
16 MiB before Store I/O, then shrinks to the selected UTF-8 text length. The
maximum simultaneous reservations fit the byte pool; admission uses that pool's
actual limit. With three cold loads still reserved, admitting the fourth can
evict every idle text entry even when the eventual sections are small. This preserves
the worst-case selected-text bound before the Store reveals section sizes. Idle
entries are evicted least recently used for both entry and byte capacity; pinned
entries and in-flight loads cannot be evicted. An unavailable result uses an
entry but no text bytes, and yields only for entry-count pressure. Unpublished
Fresh handles return `NotFound` without evidence cache admission or Store fact I/O.
Page readers retain admission and activity through response materialization.
Ready results stay pinned while a page reader or
completion-channel waiter owns them; with all 64 entries pinned, a distinct
request fails even if bytes are free. One pinned entry does not prevent eviction
of other idle entries. Equal section requests coalesce.
Admission plans the required idle evictions before applying them; a rejected
cold load preserves the warm cache. Selected text moves out of the owned Fact
instead of being cloned from a borrow. Shrinking its allocation to the retained
text length may relocate bytes; this is not an allocator-level zero-copy promise.
Errors are not cached. Every hit still passes handle authorization and draft
reconciliation. The retained-text budget does not include transient Store
materialization, which remains governed by the Store's own bounds.
Service-owned loads retain their admission and activity through actual completion
after caller cancellation. Shutdown closes admission, clears retained entries,
wakes waiters and joins loads for up to 30 seconds alongside draft-command cleanup.
A stuck Store read yields a cleanup error while its task and reservations remain
owned; shutdown never detaches byte accounting or allows a late cache insertion.

An attached Goal read takes its command revision and Goal state from the
same [Store snapshot](../../rsi-agent/store-protocol/README.md) at the current
control tail. The Store owns page consistency. The Goal owner decodes the
selected domain snapshot.

Goal control revision and identity conflicts remain typed command conflicts,
bound to the original request ID, across Session API. Live-owner contention
uses the existing retryable `SessionError::Capacity` admission error so clients can retry without classifying it as
a backend failure. A rejected pause/cancel
still revokes live scheduling before its command gate; it does not claim a
durable phase change or cancellation of the current Turn. The caller can issue
a new explicit control from a fresh revision after a known rejection. Unknown
outcomes retain their original identity and require receipt reconciliation.

A Session roster uses the immutable Header's live Jobs scope. A direct
foreground shell appears only after promotion. Closing a Turn leaves promoted
and explicit background commands running. A human stop checks Host ownership,
the Session, Job ID and originating effect and requests cancellation without
consuming completion. Neither roster nor output survives service shutdown.

Current-Turn Jobs reads delegate to the Kernel's read-only claim relay through
this handle's exact Header. Capture and returned-page retention have a separate
bounded owner. These reads acquire no Jobs scope. A missing, finalized or
replaced claim returns unavailable rather than a fabricated empty historical list.
Page semantics and bounds belong to the [shared Jobs contract](../session-protocol/README.md).

Model selection and Goal state read their own named domain
from a draft or durable Session.

New root drafts sample the [Team](../../rsi-agent/team/README.md) default once
when the preset includes the board. Reading a batch of task descriptions
loads only that domain on the attached root under one finite admission. The read releases
the handle lock before storage access and never follows a child to its root.

Goal controls delegate to the separately owned Host Goal controller. Clearing a Goal
releases its slot and retires its scheduling lease. The Session
adapter supplies a narrow `GoalSession` bridge: current typed domain plus command
revision from one Store snapshot, staged draft freeze under its mutation lock,
ordinary command receipt reconciliation, Workspace preparation and exact Kernel
continuation submission. It retains the existing Header and selected composition;
the controller cannot choose another preset or execution policy.
Outcome waiting subscribes before reading canonical message/Turn state and uses
coalesced changes, bounded reads and cancellation. Live Goal status is separate
from the durable Goal projection. A Session without this optional Host capability
returns an explicit unavailable result; observation never arms execution.

This package implements the native Session domain service over the Agent Kernel,
Store, Agent composition, Workspace and Media. Its transport-independent
[contract](../session-protocol/README.md) owns requests, handles, receipts,
observation retention and errors. Application roots consume Session services.

Extension capture uses the Agent's independent `SessionProjections` service for
durable state and the actual retained draft for unpublished state. Draft mutation,
publication and expiry publish coalesced notifications under their state admission;
callbacks run after releasing it. A live projection stream subscribes to Kernel
commit hints before its first capture. Handles opened on a draft also subscribe
to draft changes before capture and share publication state across callers.
Direct durable attachments have no draft lease, publication flag or draft change
channel. Their draft revision stream yields the terminal value once. While
waiting, a projection stream retains the
immutable Header fingerprint and the last delivered cursor. A durable cursor
already covering both positions in a hint skips the redundant capture. Draft
changes and retirement still require reconciliation. Service retirement cancels
all live streams.

`SessionFactory` publishes `SessionContract`, trusted `SessionIngressContract`,
and narrow `SessionTurnIngressContract`
from one service generation, injecting its exact
Kernel, Store, composition, Workspace, Settings and live capabilities through
Meta, including the shared `ContextBudgetContract`. Scoped services and handles
share one immutable set of generation dependencies. A builder that reconfigures a
clone keeps its changes local. Caller identity, lifecycle admission, protection
leases and draft ownership remain separate. The registry that holds drafts stays
outside those dependencies so a handle cannot keep its own registry alive.
Each preparation owns one deadline on the service clock. Only a live,
unowned draft needs an idle deadline update at completion. Retained owners
refer weakly to the exact entry, so retirement can release the preparation
while stale owners still exist. A create or retry checks the requested
identity. The minute sweep and admission under capacity pressure reclaim
expired slots before any unused shared preparation is displaced. Cleanup
releases the old preparation after unlocking the directory.
The standard Host's approval broker is also an ordinary plugin; the launcher neither
constructs Session adapters nor registers a second broker per client.

Trusted ingress binds a service view to the actual authenticated caller for all
operations, including streams and Header reads. Returned handles retain that
caller and consult Execution admission for every new operation. Reconciliation
of an existing draft shares its state, not the original caller's authority.
Recent enumeration applies a retained visibility grant inside the Store's
creation-ordered page query. Catalog observers subscribe to
[location grant changes](../../rsi-execution/core/README.md) before scanning.
Protected Session policies have their own generation check.
Activity visibility checks the caller's current
locations and obtains a fresh protection lease for each protected Session on
every read. The activity cache may reuse a Session's immutable Header location
and protection scope across commits. Retirement removes the entry and
[the Store](../../rsi-agent/store-protocol/README.md) forbids identity reuse.
No caller grant or protection lease enters the cache. Missing Header projections
come from one ordered Store access batch before new cuts or broker routes are read.
The service captures managed identities and cached rows under one lock,
then releases it before checking visibility or calling the Store. The
selected Session order carries through the durable cut read. A complete
cache hit needs only the initial [Kernel revision](../../rsi-agent/turn-protocol/README.md).
Expire only the Sessions named by a complete interval of changes since the
cached revision. If the interval is unavailable, expire all cuts. Expiry
applies to unselected rows as well. The immutable route survives a failed refresh,
and the next request retries the cut.
Misses use batches of at most
64 Sessions. Each batch has one durable read snapshot. Successful misses publish
together under one cache lock after a stable revision check. Cut failures produce Unknown activity;
access failures remain explicit, and publication rechecks caller and protection
revocation. A revision change during cut collection prevents cache publication.
Stream publication checks current authorization for each item and releases that
short-lived admission before yielding ownership to a consumer. A suspended
consumer cannot hold the shared operation pool; the next item rechecks revocation.
Remote metadata reads require Use but remain available while disconnected.
Execution coordinates never authorize an operation or select a Local fallback.
Resource list/body reads resolve one current-caller execution lease and pass it
through the draft or resident composition to the reader. The immutable Sources
catalog remains a metadata read and does not require an online target.
Draft creation accepts a registered SSH workspace after current-caller Use
admission. It freezes coordinates without resolving a connection or touching the
Service filesystem. First input acquires the live target lease; a disconnected
draft cannot start work.
Input preparation acquires one current-caller execution lease before checking the
workspace and carries that same lease into the prepared submission. It never
resolves a newer provider between path validation and Turn admission. The selected
provider canonicalizes the durable coordinates; Session submission does not
re-register a removed Workspace or consult a different filesystem.
The standard factory requires the product Execution resolver; an explicitly
constructed native-only service without that capability rejects SSH coordinates.

`LocalSessionService` is constructed from already-owned capabilities. Draft
creation resolves a registered WorkspaceId, freezes the canonical workspace and settings,
rejects a durable identity collision and retains the actual Agent draft payload,
including typed initial states and its preset generation. Trusted application
ingress can also create an ordinary shared blank at caller-resolved canonical
execution coordinates. A Workspace registration is optional. The service
acquires the draft lifecycle before composing or saving the shared Header.
A cold attachment restores its
saved Header and composes its preset on demand. Changing that draft's preset
updates the saved selection. Unpublished held inputs and live draft revisions
expire with the draft lease. An owner application's durable command preparation
publishes the selected baseline and its held inputs under the same session
admission as the first prompt. The caller receives a durable revision for
its edit, and a cold attachment can read the eventual receipt without a Turn.
The creator may choose the initial Agent preset. Once a Session exists, only
the Host owner may change its preset, including on a paired device's own
unpublished draft. The selection stays editable until the first Turn starts. Saving
a permission choice or queuing a message preserves that choice window. The
first Turn uses the most recently accepted preset, including for messages
already queued. The [surface observation](../session-api/README.md)
carries the published selection window even when queued input has
replaced the blank screen. Selection and Turn acceptance share Session admission, so a
selection that loses that race returns a locked result. The original Header
and accepted message identities remain available for receipt lookup and
lineage after a change of composition.
Submission defers execution dependencies
until the selected operation requires them; fresh publication serializes the
one transition from draft to durable attachment. Input preparation uses the Header
of the draft being frozen. Publication freezes its retained payload, including
its baseline digest, under the same admission.
A registered draft binds its Workspace identity at creation. Session resolves
that identity on the pinned execution location when each Turn starts. It admits
only currently available, canonical directories outside the creation root and
collapses contained roots. Containment follows the execution location.
Only `/` separates SSH path components, including on Windows Hosts.
One ordered lookup checks the candidate set
against the pinned provider. A changed physical spelling excludes that
entry. An unavailable lookup admits no additional roots. Folder edits
affect subsequent Turns. Selecting a
new main directory leaves existing Sessions' creation directories unchanged.
A deleted registration supplies no further roots, even after another workspace
registers the same path.

With Navigation mounted, opening a new workspace conversation saves its Header
and enrolls it in the chosen registration during Host-owned preparation. An
exact-ID private draft enrolls when published. A manual fork inherits
the source's explicit membership at preparation. Private frozen Sessions and
independently created plugin Agents do not enroll. An application fork uses its
authorized source's directory, including when that directory is unregistered.
The Session Store commits the conversation and Navigation commits the workspace
account separately.
If enrollment fails after publication, the accepted input remains addressable
by its original identity. Message callers can reconcile that receipt. Reopening
the live draft reservation retries enrollment without blocking access to the
Session.

The current Header belongs to the Fresh or Attached state. A handle retains only
its Session identity separately, so preset changes cannot leave a second stale
Header behind for binding or publication reconciliation.
Already admitted publication
waiters recheck the draft state after acquiring that transition lock; a draft
expired by a conflicting publication returns NotFound.
Activity admission rechecks successful publication when its former draft lease
has retired between the initial publication check and lease acquisition. Only
confirmed publication permits the durable path; actual expiry, capacity and
shutdown remain errors.
Fresh handle Header/history reads also reconcile against the Store. A matching
publication releases the draft pin and exposes durable history; a different
Header expires the old handle. A new attach then returns the durable Header.

Answering and holding route the same [live interaction](../session-protocol/README.md).
The Host owner check on Session commands applies independently to remembering,
revoking and enabling automatic review, even for a client allowed to answer.

Live interaction collection reserves its bounded snapshot budget before broker
payloads are copied. The resulting immutable snapshot and all its clones retain
the same byte lease. Its observer holds live services and identities, never a
fresh composition pin. Native filesystem work remains outside shared protocol
consumers.

The same service generation also publishes `SessionReadContract`. It binds the
actual ingress origin before attachment and rechecks location admission. A finite read
acquires the existing draft activity owner and reconciles against the Store.
A caller-supplied observation must match the Header under that activity.
Bound UI sources obtain their Header and read lifetime together. Durable reads need no Agent pin;
expired drafts are rejected and service retirement cancels leases. The owning
API establishes authentication separately, then retains this lease through the
read. File tokens hold only correlation data and filesystem resources.
At [workspace write admission](../session-protocol/README.md), the service
reads the draft baseline or the single permission domain of a published
Session. It resolves the sandbox under the Agent's delegation ceiling without
activating an Agent or changing the Header.

A Session metrics read samples the selected model and durable Fact watermark
in the same Domain read. Its attached Header supplies the frozen output
caps. A draft without a durable cut reports empty usage. A scan finishes
its current cut before accepting a newer one. A reader that waited with
an older cut cannot rewind the shared result. Pages stop at that cut even
when later Facts already exist.

Metrics cache admission reserves at most 64 own-Session or tree slots, conservatively charged
as 256 KiB each (16 MiB total), and four concurrent scans. A Session has one
serialized forward scan. Concurrent callers wait on its cursor. Only work
that needs Store reads acquires a worker. Completed tree cycles and unchanged
Session summaries remain readable when all four workers are busy. Cache-slot
and worker admission failures report `SessionError::Capacity`. Inactive entries
evict in least-recent-use order. Each read yields a progress response after at
most eight 128-Fact pages or 16 MiB of processed Facts. One larger Fact is processed
alone to guarantee progress; a Store page remains indivisible during acquisition
under the Store's existing page bound. This cache retains
only reducers and tree counters, never Facts, headers, transcripts or effect-ID sets. Shutdown and
caller cancellation drop the read work and its permits.

An explicit tree metrics cycle freezes root plus at most 255 lexical descendants
from one Store inspection. It reports the membership control cursor and whether
the roster was truncated. The root uses that inspection's Fact watermark.
Each descendant freezes its own cut with its first Fact page. The cuts can
therefore differ in time. The eight-page allowance counts data pages, including
the first page of a member. One [usage reducer](../conversation/README.md)
advances members in order, retaining their cursors and a checked aggregate.
No member requires a separate Header read or subtree inspection. Per-member completion and whole-cycle completion are distinct from
membership completeness. A completed cycle remains readable until an explicit
refresh starts another; reads never attach or resume descendants. This avoids
thrashing the own-Session cache when a tree contains more than 64 Sessions.
The 256 KiB slot covers the [bounded reducer](../conversation/README.md)
and inline state. An individual scan keeps at most 256 pending Turn starts,
one frozen output table, one pending request and the most recent request
and context. A tree scan instead owns at most 256 member cursors and one
member's aggregate reduction. It builds the bounded roster directly, so
unused capacity in the Store's source is never retained. Neither form uses
encoded JSON length as a heap estimate. For individual scans the reservation
allows 96 KiB for the pending Turns including map nodes, 80 KiB for the
64 KiB output table and its entry vector, 48 KiB for two model descriptions
and 32 KiB for inline state and other identities. For a tree, the member
vector and identities replace those Turns and model details. These are
storage allowances within a slot, not independent rejection thresholds.
Temporary pages, response copies and allocator overhead are separate. No response stores a lifetime
set of effect identities. Tree aggregate currencies are capped at eight and
checked overflow is an explicit read error, never a saturated reported total.

Reads that need a draft snapshot capture it under the lock that reconciles
external publication. Draft projections capture the composition and its
[revision-zero views](../../rsi-agent/composition-protocol/README.md) together.
Export captures its Header and publication state together.
A durable projection refresh carries forward both the last delivered
positions and any newer committed watch positions. The subscription marks
the hint seen before capturing the new complete snapshot, so a later
commit remains pending. On a hint already covered by the durable cut, the
subscription checks only the resident generation status. Unchanged status
skips both the Store and the projection callbacks. A rebuild or rejection
change publishes a fresh complete snapshot at the same or a newer cut.
Idle subscribers keep the cursor, Header identity and transient diagnostic,
without retaining the snapshot. Initial captures and unpositioned wakes
request a fresh Store cut.
A matching publication keeps the existing Header. A conflicting publication
expires the draft. Preset preparation and command callbacks release the lock
while they run and reacquire the current state before applying their results.

A new draft command captures its callback input under that first reconciled
read. Admission transfers the caller's lifecycle and draft activity to the
tracked task through settlement, even if the caller disconnects. Exact retries
join that task by typed invocation. A changed request conflicts before any
callback can run. Completed retries use the retained receipt. No callback,
Store read or argument digest runs under the service's pending-request lock.

Attached handles share their immutable Header internally. Metrics and model
availability polling do not copy the frozen pricing table; an owned Header is
materialized only for the public Header response.

Live terminals are retained by one registry owned by the Session service
generation. Creation freezes authorization against a durable Header. On a fresh
Session, the first valid manual launch publishes the selected baseline and its
held inputs after preparing the shell plan, before starting the PTY. It creates
no Turn. A failed native spawn leaves that baseline available for a retry.
Existing Sessions and Agent launches must match their saved Header.
Ordinary manual input, output and resize use the typed live scope without Store
reads or Header fingerprints. Creation revalidates its canonical workspace and requests a
PTY plan for the selected program. Local Unix shells receive fixed PATH,
workspace HOME, SHELL, TERM, LANG and disabled HISTFILE. SSH shells receive
target account HOME and the target's fixed program environment. Neither
inherits Service credentials or shell startup files.
On local Windows, manual terminals discover installed PowerShell, `pwsh`, `cmd`,
and Git Bash shells and launch them with the current user's OS permissions,
independently of the Agent's saved sandbox mode. On local Linux/Unix, manual
terminals discover Bash (default) plus installed `zsh`, `fish`, and `sh` under
the frozen Bubblewrap policy. The sandbox provider decides whether it can
confine a restricted PTY. Windows uses an explicit unconfined ConPTY plan
with profiles disabled and an allowlist of non-secret Windows variables.

The [Workspace preview](../session-protocol/README.md#live-session-terminals)
requires Local or Device authority and the caller's current execution
access to the registered location.
It shares the ordered shell candidates with the catalog and `Create`. Each executable
has one entry using its first installed absolute path. A missing local default
is unavailable. Selection stops at the first matching ID or exact discovered
path. Listing shells never constructs a launch environment. A local launch
builds the environment once, after selection. SSH resolves its program on
the target without probing local installations. `Rename` updates the
caller's live binding title (1–120 non-control characters). The terminal status and catalog expose actual
execution location and sandbox mode, and the UI labels full access as current-user
permissions. Session
Agent settings and execution-tool authorization are never changed by terminal
creation. SSH terminals retain their target's restricted Bash policy.
The trusted Local `open_agent_terminal` creates a distinct Agent binding.
Only its original live executor can use its private controller. It can read
the terminal during user takeover. Cancellation or release permanently
withdraws the Agent's input authority while leaving the user's shell alive.
The existing keyed creation receipt identifies the original owner and
workspace without adding a durable record. A manual creation key cannot
replay an Agent attachment. Agent shell openings wake the existing Session
surface. Each observer reads only its caller's live executor bindings, skips
empty notices and never probes the shell catalog or execution provider.
Leaving the Session drops the observer.

At launch and before a return, the actual OS sandbox must fit both the
executor's request and the current Session permission, including a parent's
delegated limit. A Windows user shell cannot return to a restricted Agent.
A takeover hint uses the live binding. Returning control rechecks the
original executor, current working coordinates, permission and execution
provider. The PTY then atomically tests the [transfer preconditions](../../rsi-pty/README.md).
Agent writes require current mutation authority, a sufficient sandbox ceiling
and the issuing provider. They address an already running process, so they
do not resolve its launch directory again.
Retiring this service retires all scopes even while detached handles remain.
The registry neither pins an Agent composition nor writes terminal state to Store.
Closing the last terminal releases its empty scope after admitted operations finish;
failed first creation also releases that slot. Detach and Kernel eviction retain
nonempty scopes. Explicit operation leases determine the last admitted operation,
independently of incidental shared-owner clones. Its release checks the local
scope emptiness snapshot without issuing a List operation. Concurrent creation
and closure serialize scope mutations. A replayed creation key checks
for a running terminal. Rename and close observation also accept an exited
terminal until its binding is removed. Each of these lookups reads one
authorized binding. Only catalog reads join bindings with the status list.
A title change or a different terminal opening cannot complete a close wait.
Create, Close and Rename keep their own request data until completion.
Admitted key mutations outlive a disconnected waiter. A validated title
moves into its binding, trimmed if necessary.

Service retirement attempts every terminal scope even if one cleanup fails. The
first cleanup error propagates through the Session plugin's finalizer; successful
draft cleanup cannot turn a failed native reap into a clean Host shutdown.
Retirement retains scopes until cleanup completes, so cancelling a waiter does
not lose cleanup ownership. Repeated completed retirements return the same error.

The standard `SessionFactory` requires both PTY and Sandbox local contracts and
publishes the complete product service. Direct `LocalSessionService::new` callers
may omit optional capabilities, as with other embedded/test service assemblies;
without `with_terminals`, terminal requests return unavailable. This constructor
is not an alternative plugin dependency declaration. Terminal authority is
Session-wide for authorized single-user clients, not a per-pane shell ACL.

Activity caches at most 128 durable watermark/open-Turn pairs with the
immutable location and protection scope from their Headers for one Kernel
commit revision. It never caches a caller, a decision or a lease. After a
roster change the cache keeps selected Sessions ahead of departed ones.
Repeating that selection at a stable revision needs no new Store reads for
successful rows, regardless of ID order. It allocates no Session observers
or generation pins. Providers without a revision fall back to fresh reads. Each collection with visible identities samples current approval and question
routes independently of the durable cut cache. The brokers see the ordered
visible selection only. Empty selections need no broker or cut reads. A closed durable cut is Idle even when the earlier
resident sample reports running work; Idle does not establish effect settlement.
Running requires both an open durable Turn and a sampled current owner.

The [summary read](../session-protocol/README.md) authorizes the Header returned
by the Store's single metadata snapshot before returning its activity and cuts.

A direct submission consumes the [validated input](../session-protocol/README.md)
with its aggregate image limit already enforced. Queue replacement arrives
as a frozen Agent edit, so Session applies its image limit to the new content
before any media reads. Both paths verify the referenced objects in place
and hold their publication guards through Kernel submission. Published
Sessions release handle state before preparing a new input. A draft keeps
its lock until the first acceptance has been reconciled. In either case a
successful acceptance releases the same pending reference reservations. Validation neither clones the replacement payload nor
converts it through an intermediate wire representation. Replacement and
conversion resolve committed retries before reading media or workspace
state. Withdrawal needs neither and relies on the Kernel's receipt lookup
under queue admission. Explicit resume also needs no message bodies or
workspace lookup. It authorizes Session input and forwards the frozen
operation and Control sequence to the [Kernel](../../rsi-agent/turn-protocol/README.md#queue-mutation).

Output observation resolves the Session's existing scope once and delegates
paging to the [PTY stream](../../rsi-pty/protocol/README.md). The ordinary
Session stream guard admits publication for the current caller and cancels
an idle read on revocation, Session retirement or projection shutdown.

Terminal creation resolves one execution lease for the authenticated caller,
verifies the durable workspace
through that lease, and freezes the terminal
program/environment and restricted plan. Remote shells use the target's
`terminal` selector; native-only embeddings retain their explicit Local path.
The retained scope is Session-owned. Each input and resize selects the current
caller's lease and the PTY owner rejects a different provider or connection epoch.
Other bounded terminal operations use the Session's metadata admission and remain
available without reconnecting; private output pumping never publishes to a caller
without a separately admitted request. Creator revocation does not lend that
creator's authority to another authorized attachment.

## Protected Sessions and listing

Opaque Session IDs do not provide existence secrecy: explicit refusals distinguish
Unauthorized protected Sessions from NotFound IDs. Preserving these categories
lets known callers distinguish revocation from absent durable state.

Protected Sessions retain the Header's immutable product scope. Their public
handles are read-only, including Local handles.
The private frozen ingress is a trusted composition capability: its Local issuer
validates the exact catalog, Tools, Domains and standing authority before passing
the pin. Session validates the Header/preset binding, not the issuer's product
policy; possession of this in-process port is not granted by serialized callers.
Recent listing scans at most 128
source pages per request and returns an opaque continuation for the last scanned
row, including an empty visible page. A Schedule observer advances a private
Store position within each pass and uses the delivery watch from that pass.
It reads one archive view across the pages of a pass and releases that view
before publishing completion or waiting for further changes.
A caller's visibility admission precedes any cursor lookup. Only paginated
caller requests enter the continuation table. Observation fills each logical
page directly, keeping the protection leases for every emitted group through
the final authorization check even when empty groups span several Store reads.
Archive changes and delivery holds only affect existing groups. An empty
catalog still observes task edits, authorization changes and owner replacement.
Subscribe to the Local Schedule controller and Navigation slots before
the scan. Other plugins' lifecycle changes leave the scan asleep.
For each page of nonempty groups the observer compares a process-local
hash of the visible fields, including delivery holds and archive state.
A random seed belongs to one subscription. Only the UI update decision
uses this value. Calendar rules contribute
their expression and zone. The observer encodes no JSON for comparison and
keeps no prompts from completed pages.
Cursor ownership and bounds belong to the
[Session protocol](../session-protocol/README.md).
The Host owner's [Schedule command](../../rsi-agent/schedule/README.md) uses
ordinary durable command admission and receipts. History reads use the visible source domain without opening a target.
Single-task deletion compares the [reviewed reminder](../session-protocol/README.md)
at the same control cut used for the delete command. A new cut after contention
must still match. The command needs only the reminder ID and notification choice.
Inactive cleanup checks the observed ended identities again at mutation
admission. Schedule owns live changes
through its command publication observer. Session has no timer side effects.
The service checks each recent page against its requested cursor and count
before scanning hidden rows. It moves Store-validated Header and activity rows
through visibility filtering without reconstructing summaries or rereading metadata. Caller and protection leases remain live through publication.
The optional protection policy
checks actual callers and cancels reading leases on revocation; absent policy
rejects protected reads without affecting ordinary Sessions. A Local frozen
draft entry accepts exact Header/composition inputs and retains a private owner
handle for Goal control; it is never exposed through serialized API arguments.

Activity visibility omits absent or unauthorized Headers; other Store or policy
failures propagate, rather than silently removing Sessions from the projection.
Activity retains reading leases throughout collection and rechecks them and the
caller before publishing a page; revocation during collection refuses delivery.

Purge selections authorize ordered Store access projections from one batch.
The adapter verifies exact row count and positional Session identities before
authorization. Malformed selected-access batches fail closed; malformed source
batches redact their source identities without authorizing an unrelated row.
The in-process Store owns batch shape and identity; Session owns visibility policy.
Missing selected identities remain NotFound locally and Unauthorized for Devices.
Referenced blocker sources are deduplicated into batches of at most 256; failed
or unauthorized reads hide their identities. Product protection tokens and
execution admissions stay retained through the final projection, with protection
and Device revocation rechecked before output. Store begin_purge still performs
its own atomic immutable-header and durable-cursor recheck.

After durable retirement admission and before the first canonical deletion batch,
Session fences the selected Spill scopes. A refused admission leaves capture live;
uncertain admission retains lifecycle ownership until the Store binding is known.
Resume fences the original selection again, including after restart. Navigation
and Spill have independent cleanup receipts. Cache cleanup failures cannot undo
canonical retirement; an explicit retry uses the retained Store selection even
when the Session payload is already gone. Status only observes cleanup. Spill's
local incomplete-cleanup markers recover interrupted filesystem work on restart.

A Session file read grant binds a single nonempty workspace-relative object
to the Session's exact execution location and read lease. Presented regular
files and project skill documents use the same admission as the Files view.
A grant confers no directory, write or cross-host authority. A bare name
outside the Session root cannot acquire one.

## Response decisions

The Host-owner [interaction stream](../session-protocol/README.md) includes
a response fallback only for the attached Session. Answering it targets the
same Session, live claim and model effect. The permission catalog applies
the Session ceiling and the active owner switch. For an enabled reviewer,
resolve the current primary model and the immutable Header from one
reconciled Session state. Only the reviewer route needs a provider profile.
Disabled review reads no model state. Approval rules continue to cover
individual prepared actions only.

### Interactive tree deletion

An owner authorized for archiving can request deletion of an unprotected root.
Resolve the entire Agent tree and authorize every execution location and
protection scope before stopping work. Reserve every member together.
An unpublished fork or competing hard owner refuses the operation before any
stop. Quiescence fences fresh work, disarms goals and cancels Turns, jobs and
terminal scopes. The three-second settlement deadline releases this fence
on expiry and returns Busy without admitting a Store purge. Already stopped
work stays stopped. After admission ordinary purge recovery owns cleanup.
