# rsi-serve

Each application generation admits at most 256 captured Tool views, including
captures with an uncertain outcome and dropped views awaiting release. Admission
reserves ownership before dispatch and release retries retain it until a definite
reply or generation retirement. Exhaustion rejects new captures with capacity;
it does not discard cleanup or accumulate unbounded retry tasks.

Application capture carries each exact registration's required `timeout_ms`
field: `null` means no execution deadline; a number is the DSH `timeoutMs`
declaration. Serve checks finite positive numbers and converts milliseconds to
`Duration` with checked nanosecond precision; values below that precision or
outside the runtime clock's range are rejected, never clamped or replaced by a
600-second timeout. Fractional and longer representable durations are retained.
The application's captured Tool remains automatic unless its actual native
contract independently declares human interaction.

Deadline expiry cancels and joins the original application operation. Native
Tools preserve a non-cancellation outcome that settles after cancellation,
including evidence of a completed effect. This intentionally differs from DSH's
optional `timeout-policy` wrapper, which replaces its own expired result. A
selected original JS wrapper keeps its classification at its original pipeline
position; Serve adds no duplicate wrapper and never erases a settled receipt.

Application Workspace Session moves use Navigation's shared native account order.
Workspace summaries report the latest committed registration or membership
change. Reading a Workspace or chatting in an existing member preserves that time.
Application rename returns the committed account or a distinct unknown-ID,
invalid-title or occupied-title result. Creation distinguishes a rejected path
from failures to commit or recover its account.
The caller's actual location and Session protection authority cover the commit;
the bridge owns only the DSH error and projection mapping.

The selected application's Tool listener can prepare and wrap a native Tool on a
dedicated authenticated loopback WebSocket. One invocation owns the connection.
Before the durable intent the application may request one approval with its
reason, deny the invocation with a `denied` frame carrying its rendered reason
and any deferred Tool messages from the completed policy,
supply a successful answer, or reach its one native
continuation. An application ask and native approval share the exact prepared
process review. The Host enters that continuation only after publishing the
Tool start. Disconnect cannot authorize another start.
The native owner attaches enforcement after the application finishes. If only
the presentation or deferred inputs change, the application returns those fields
alone. The owner preserves the exact native JSON value, including wide integers.
Native middleware borrows the admitted Tool's lifetime. The separate admission
for application-owned Tools stays available while native bodies or their human
interactions are pending.

Application inbox `wait_idle` delegates to the attached Session's read-only native
idle wait. It retains the request lifetime while waiting and creates no inbox
snapshot, message resource, polling timer or per-Turn cancellation request.

Application inbox `open` returns pending identities, routing and execution state
at one native cut. Accepted durable message bodies come from history controls at
that cut. Unpublished draft inputs are included directly; their native aggregate
bound fits the process reply. Neither capture retains an inbox reader or needs
message-fragment and close calls. Durable message reads use the history interface.

Inherited history metadata preserves parent and child identities and creation
timestamps from the [authenticated interval capture](../../crates/rsi-agent/store-protocol/README.md).
Presentation adds no Header retention or Store lookup.

Application inbox `wait_draft` waits until the supplied draft revision changes or
the Session is published, using the standard Session draft subscription. It
retains no inbox snapshot and does not extend the draft lifetime. Request
cancellation releases the observation; expiry and access failures remain errors.

Application inbox `retain_draft` binds an exact native draft owner to the
application callback and a caller-selected key. `release_draft` releases only
that Session/key pair. All draft owners share one callback resource, with one
entry per Session; replacing a key retires the previous entry, and inactive
generations are pruned on acquisition. Thus native draft admission bounds live
entries without consuming a snapshot slot per Agent. Callback retirement drops
all owners. These owners prevent idle expiry, not explicit discard or shutdown.

The application inbox's `discard_draft` operation forwards selected message
identities to the native draft owner and returns its resulting revision. It
does not manufacture durable slots or receipts for unpublished inputs. Published
queue withdrawal continues to use the native operation receipt, including claim
races and execution-owner rejections.

Serve owns connection negotiation and Web asset operations for its entire
generation. Closing or retiring a local registration reports that owner's state;
it never redirects those operations to a colliding parent service registration.

Host command execution uses the original request credential. Command discovery and receipt lookup use the interactive Session caller. The model picker delegates a typed model selection.
For a durable edit the trusted application can use the command `prepare`
operation to obtain the canonical revision even before the first prompt. Its
request credential must have Host owner authority. Supplying an observed draft
revision publishes only that exact draft and returns the final baseline control
position, including any pending inputs. Ordinary `list` reads do
not publish a draft. The trusted application's Goal operation forwards the exact control identity and expected
revision to the Session's Goal controller. Its receipt covers the durable command and the
live driver's status.

## Resident product listeners

Serve natively hosts the DeepSeek Harness browser workbench, `window.__DSH_BOOT__`
module graph, `/api` Connection RPCs, `/api/remote.mux` Typert stream multiplexing,
`$events` notifications and waterfalls, workspace file views/search, inline
`fileReferences/list` completions, attachments and workspace-change diffs directly
inside `rsi.exe` using the verified `workbench` payload bundled with the selected
Web assets. If the selected Web source has neither an explicit custom
`rsi.web.application` owning `/document` nor verified workbench boot assets,
listener activation fails before issuing launch tickets or reporting ready. Native
HTTP, WebSocket and sidecar-forwarded routes preserve the caller's actual
authenticated device and revocation lifetime alongside the shared Session
principal: owner, configuration, credential and plugin administration require
actual-device authority, and credentials remain solely in the Credentials owner.
When zero third-party Cordis bundles are enabled in the managed profile and no
Marketplace staging operation is active, Serve runs with zero `node` child processes.

Opening an application with enabled third-party Cordis bundles (or invoking a
Marketplace package staging/install operation) lazily activates the supervised
plugin sidecar and restores its installed package leases; when the last enabled
third-party bundle is disabled or uninstalled and in-flight plugin work settles,
Serve closes and reaps the `node` sidecar back to zero processes. The
process connection supervises liveness and the application scope cancels
preparation on retirement. Time spent verifying installed artifacts does not
expire the document handoff.

A Service Profile can select an application process with
`rsi.web.application`. Its configuration names a `source` (the same Web
asset selection as the browser), a private `profile` name, and a `process`
using the installed package process descriptor. Unless `dsh_runtime` is
explicitly configured on `rsi.web.application` to opt into the hybrid native DSH
gateway and on-demand Cordis sidecar, Serve activates the configured `process`
directly without inspecting unrelated installed packages. One supervised process owns
the application's routes across local browser attachments. At activation the
optional `host_desktop` setting supplies the operating-system home as
`RSI_HOST_HOME` and the inherited SSH launch indicators `SSH_TTY` and
`SSH_CONNECTION`. On Linux it also supplies `DISPLAY`, `WAYLAND_DISPLAY`,
`XDG_RUNTIME_DIR`, `XAUTHORITY` and `DBUS_SESSION_BUS_ADDRESS` for native
choosers. Explicit process environment values take precedence. The Host
resolves these values in memory for the running application. The
host sends `application.open` with protocol 16, a private profile directory
and a random upstream key over the generation's private process connection.
The optional `deepseek_request_fields` grant lets the application contribute
fields to DeepSeek model calls. While a contributor is active, the Host sends
the base JSON and the caller's optional session and purpose over a private
loopback transaction on that generation's listener. The credential and HTTP
headers stay with the provider. See the [DeepSeek request contract](../../crates/rsi-ai/deepseek/README.md).
The opening payload also supplies an opaque `owner` callback handle. Native
composition gives it the product's shared browser identity and the application
process's lifetime. Background plugin work uses this handle without borrowing
a browser credential or a completed HTTP request. It remains a device caller
through Session ingress and cannot perform local-only administration. Browser
closure or credential revocation retires that browser's requests; application
replacement retires the owner handle and all resources it retained.
The application Session catalog treats either durable Facts or controls as
nonempty state. Held input remains discoverable before any Turn starts; empty
unpublished drafts retain their separate draft presentation.
The reply names its loopback port and owned route prefixes. Only the selected
assets' listeners forward those paths. After a published process disconnects,
the Host retires its sockets and request handles and prepares a fresh process
for subsequent browser requests. Each process authenticates a different key.
An initial or replacement activation failure is reported and stops recovery.

`application.submit` keeps caller, Session and message identities outside its
inline or paged body. The body carries origin, attribution, delivery and content
within the native 8 MiB encoded request ceiling. Values above 256 KiB remain in
the application's originating request and are pulled through
`application.submit.read` using its token. At most two bodies (16 MiB total) are
assembled per connection. Authorization precedes reads and is checked again
before native admission; incomplete or cancelled bodies never submit input.

A Host profile can use `replace_preset_tools` with `tools = true` to assign
specific names to its selected application. Those native bodies are omitted
from the request even if the application withdraws a tool or cannot answer.
`replace_tools_in_presets` limits this assignment to the listed preset IDs.
Omitting the list applies the configured assignment to every preset.
All other preset names retain precedence and delegated Sessions still obey
their tool allowlist.

An application configured with `tools = true` can advertise a separate private
loopback listener in its opening reply. Tool protocol 18 owns capture, input
preparation, overlap classification, stopping, start, outcome, cancellation and view release.
`POST /v1/parallel-safe` receives the producing view, registration and model call.
Its boolean result applies only to the supplied arguments at this admission. A missing
or failed classification leaves the call exclusive. Classification executes no Tool body
and produces no durable receipt. Native preset Tools retain their registered scheduling.
Each Session's Agent loop schedules its own batch. A started application Tool
keeps its caller authority until settlement or cancellation, including while
other Sessions use the same listener.
Before an
idle language Turn settles, `POST /v1/stopping` names its producing view.
The application returns JSON null once its stopping listeners and their native
publications have settled. If a preparation or stopping reply is lost, the
Host may send one read-only `POST /v1/callback-outcome` to the same live
listener with the original `view` and `callback` (`prepare` or `stopping`).
It returns the original invocation's result or error. A missing invocation,
a released view or a lost generation leaves the outcome unconfirmed. Neither
callback is dispatched by a lookup. Caller cancellation ends the read.
Application output and rendered native results carry the Tool protocol's
optional result metadata through normal publication and recovery. A render
reply updates only the supplied producer namespaces on the original native
result. Preparation borrows the captured claims and retains the same view
even without Tools. Local Turns
wait for this process's opening handshake when it owns input preparation. A
closed publisher wakes waiting Turns, and the Host continues serving unrelated
operations during startup. Capture and
preparation share the executor's deadline. It authenticates the process key,
has independent admission and bounded streamed replies. Browsers cannot
forward requests to this listener. HTTP 400 can carry a short JSON `error`
diagnostic for the caller. The native source resolves registrations
against the initiating local Session and a started model call admitted by the
ordinary execution policy. Application origin alone does not add an approval.
Each captured registration declares `requires_full_access`; native admission
attaches that trusted declaration to the exact Tool definition. A true value
requires full access in the actual Turn or native per-call approval before start.
It does not infer authority from the application's operator-level process mode.
The captured view, registration and exact native intent identity bind start, outcome reads
and cancellation. A lost start response permits queries on that view while it is
alive. Source retirement ends those queries with an unknown outcome. The durable
native Tool intent prevents re-execution after a crash.
Capture includes `modelSelection` with the native request's provider, model and
optional reasoning effort. This is the admitted request choice, independent of
the immutable Session Header and any later model-selection command.
Its reply includes required rendered `instructions` from the same captured
application context, with an empty string meaning no system contribution. Native
admission applies the Step instruction bound before retaining the request view.
Capture, preparation and start use the caller's cancellation/deadline. Receipt
queries and control requests retain their ten-second transport timeout. Idle
loopback connections expire after four seconds so non-idempotent Tool starts
do not race upstream server keep-alive teardown.
Dropping the final request view delivers an idempotent release to its original
listener. Uncertain delivery and capacity refusals retry with a bounded backoff
until acknowledged or that process generation retires. Definite endpoint refusals
end delivery; a replacement listener never receives an old
view's release. Release does not prove that a non-cooperative callback returned.
The process supervisor owns forced termination after graceful close expires.
The application returns its materialized result and ordered context messages from
the captured view. If a reply is lost, the Host queries that view while its Worker
is alive. Releasing the view discards its results. A retired Worker leaves any
uncommitted outcome unknown. The native ToolResult Fact owns durable results.
Cancellation allows five seconds for a live outcome. A body that ignores its
signal keeps its Worker admission until it actually exits. The native caller
receives an unknown outcome when that grace expires.

The opt-in `application::tools::tests::transport_probe::native_tool_transport`
test drives the existing Rust `View::start_and_observe` path against an isolated
application listener. Its line-delimited stdin accepts `{"type":"bind","path":...}`
for a private listener descriptor containing `port` and `key`, then
`{"type":"start","request":...}` for already captured fixture invocations.
Output lines prefixed `RSI_TOOL_TRANSPORT ` carry readiness, binding confirmation,
or elapsed milliseconds and the typed Tool result; credentials are never output.
EOF closes the probe; a run without any invocation fails. Build the optimized test executable with
`cargo test -p rsi-serve --lib --release --no-run`, and run the exact ignored test
with `--ignored --exact --nocapture`. The measured interval includes native
transport, application execution and receipt settlement, but excludes fixture
stdin/stdout, capture, browser startup and subsequent Kernel Fact publication.
This probe does not replace live Kernel execution or recovery acceptance.

An application observing a root Session can follow its pending human
interactions under the shared browser owner's authority. The observation
starts with the native complete snapshot. Its bounded fragments retain the
same snapshot through the last byte. Approval decisions and question answers
use the exact root, subject and request identity on the native Session handle.
Withdrawing a view releases its observation. It does not answer the user.

The history opening snapshot includes the native preset identity alongside its
immutable coordinates and captured draft or durable cursor. Application readers
may project that snapshot into read-only Session handles; this does not grant
write ownership, create an Agent, or make an unpublished draft durable.

`application.inbox` can observe any Session visible to the caller, including a
Kernel subagent preparing a model request. A trusted application can establish
an unseeded plugin child using its generation's private callback. The Host
verifies the parent Session and records the package identity supplied by the
plugin runtime. A delegation from a model Tool uses the executor's live
capability for the same application generation, parent and effect. That
callback can submit work to its plugin-owned child.
Interactive commands and queue mutations from a device go through the parent.
The inbox opening captures
the exact active Turn, Fact and
control cursors and pending-message metadata. A durable opening also returns
`history`: the Header metadata, model baseline, `through` and `selection_cursor`
from that same inspection. Readers replay model controls through this captured
cut; opening does not subscribe to current projections or read the Header again.
Draft model selection remains revision-matched through the history opening,
because a draft's selected model belongs to its command baseline, not its Header.
Opening returns the complete
metadata object, bounded by the native 64-message count and typed identities.
Opening retains no reader and needs no close operation. Immutable message bodies
are read through `application.history` using the returned acceptance cursor;
that read does not assert the message is still pending. For an unpublished draft
opening captures the Header revision and held command
inputs from the same native draft snapshot. The reply distinguishes draft input
from durable acceptance; a draft has no invented control cursor or queue slot.
Queue mutations and receipt lookups use the same native Session methods as other
clients. A withdrawal names the original slot and expected message identity;
claim or replacement races return their actual rejection, never cancel a Turn.
Only Human input is currently editable through this queue contract.
An owner application can begin maintenance on an idle Session and watch for a
Session stop. Begin returns whether the caller acquired the driver. Finishing
the callback or retiring its application generation
releases the native driver reservation. The temporary handle belongs to that
generation and Session.
The read-only `message_status` operation returns the native message receipt or
null when no acceptance exists. It does not publish a draft or submit input.
Its acceptance cursor can address the immutable body through `application.history`.
Transport and access failures remain errors; absence is not proof that an earlier
in-flight submission cannot still commit.

Application history control pages include committed model selections and mailbox
acceptance, successor, claim, promotion and discard transitions, with their stored
Fact anchors. Each acceptance carries its immutable message body in that same
page, so replay does not read the acceptance again. The separate exact-message
read remains available for receipt recovery. Pending state is never reconstructed
from the mutable mailbox tail.
Model controls originating from a command include its exact invocation and
committed receipt. Baselines have neither: a draft baseline folds multiple
changes together and cannot identify an individual command by matching its value.

The optional `importer` selection names the package, manifest digest, export and executable
allowed to handle `application.stage`. A callback supplies package
specifications and optional importer options. Serve fixes its workspace to the application profile and
passes process cancellation to the shared PackageStore import operation.
The callback returns admitted package digests and an opaque stage handle owned by
this application connection, without changing persistent profile roots.
`application.stage.release` idempotently drops that handle. A cancelled stage
returns `{ "cancelled": true }` only after importer and admission cleanup settle.
Unrelated admission failures remain errors even when cancellation races them;
confirmation does not wait for another payload operation's lease-map lock. Cancellation and
process retirement release candidates; published selections retain their own
roots and payload leases. Staged and materialized roots share the 32-digest budget.
The process can materialize an exact installed selection with
`application.payloads`. The reply contains its named payload and the named
payload of each direct dependency. Reads of the same digest share one closure
lease. After retiring every user of a selection, the application can send
`application.release` with its digest. Release is idempotent. The limit of
32 counts simultaneously held digests. Process retirement releases all
remaining leases.
An importing application reads its own profile's retained roots with
`application.roots`. Sending `expected` and `next` replaces that profile's
set under the Store writer lock. The Host selects the profile identity from
its configuration. A retiring process cannot overwrite a different root set.
The successful application handshake retains the exact application and importer
as separate bootstrap roots. Inspecting the importer manifest for retention
does not start or materialize its process or npm payload.
The [HTTP forwarder](../../crates/rsi-api/http/README.md) identifies the
configured browser owner on each authenticated application request. An
application can offer a separate entry to other paired devices and reserve
operator actions, including package installation, for the owner. Each request
and streaming attachment retains its own lifetime.
Session reads use `application.session` with the active HTTP request handle
and a Session ID. Native Session ingress resolves the durable Header under
the shared owner's authority. For an unpublished Session it reads the existing
draft handle. A local filesystem plugin can only receive a native local
workspace path through this operation.
`application.sessions` reads one page of visible durable Sessions with the
same live request authority. Each listed row supplies its Header, activity time and
durable Fact/control watermarks from one Store read snapshot. The blank flag
remains set until the first Turn starts, including while the first input is
queued. Inherited Turns count as history. The running
flag reports current Kernel ownership of a nonterminal Turn for that visible
identity. A cold open Turn stays in the list with a clear running flag.
Listing reads neither transcript bodies nor pending human interactions.
With `history: true`, the same cursor returns immutable history metadata and
the durable Fact/control cursor from that same listed row. The
parent names the history source for both independent and Agent forks. The
working directory is present for local execution only. A trusted application uses
`application.directory` for an admitted Session. An explicit path resolves from
its current local directory. Omitting it checks the selection and restores the
creation directory if the selection disappeared. A change is published to the
Session history and queued for the model at its next Step. Workspace membership
continues to use the creation directory.
`application.create` resolves a named Workspace or registers an explicit
local directory through Workspace ingress for the live device. An unplaced
conversation uses the first visible registered local Workspace in insertion
order. A Home without one requires an explicit directory. Creation returns
the native draft identity, preset, whether the identity was reused, and its
creation-time list summary. Reusing a named Session before its first Turn selects
the explicit preset or the current Host default after checking workspace placement.
An accepted mailbox message or a saved permission still permits reuse. Opening a Session from history preserves its
recorded preset. Ordinary
application conversations reserve their identity in the Host catalog before
returning. Devices with access to that Workspace can discover an empty
conversation after restart. Unsent composer text stays in the originating browser.
The application
can announce that accepted draft through its own list event contract without
another catalog query. A requested blank draft can be reused;
a used or archived root in the same Workspace opens a fresh identity. Without a
requested identity, creation claims the supplied fresh ID exclusively. A
collision leaves the existing conversation intact.
Creation can also select a manual fork at an exact local terminal Turn.
Serve derives its Workspace and preset from the admitted source. The draft
starts an independent root and retains the native inherited cut.
`application.workspaces` pages the visible Workspace registry and reads
membership, archive and pin state through Navigation under the browser owner.
Membership follows the authorized durable Session catalog in pages. Each
enrolled row carries its registration, account position and immutable header.
The workbench can enumerate or restore these accounts across a large corpus
without opening transcripts or requesting a complete manual reorder seed.
A pin intent on a published Session merges with current metadata under the
Navigation writer. Its receipt lists the owner's visible pins in pin order.
Archive admission reads the root and its activation-owned descendants at one
durable cut. It reports open, parked or waking work, including a pending
approval, and identifies running subagents by Session ID and task name.
The inspection returns activity families. Running and stopping Jobs contribute
their IDs and labels from the root's current executor and its Session background
scope. A finished Turn can still have live Session commands. Confirming the
archive stops those commands and reaps the active Turn's work.
Independent forks and detached program branches have their own lifetimes.
The owner confirms by sending the archive command with `stop_activity` set. Navigation publishes the archive, then asks the Session and job owners to stop the root's work and active subagents. The parent's history records the stopped child's cancellation notice
without starting another Turn. Repeating the archive skips
the stop.
It uses the Workspace registry for creating, renaming and deleting
registrations. Creation returns the registry's atomic inserted flag.
Resolving, renaming, selecting the default or reordering one registration
returns its current visible members directly. The owner device's unpublished
drafts are read before the committed account so publication preserves position.
An application chat creation with an explicit Workspace ID attaches its Session
to that registration. Reusing a requested blank requires membership of the
selected Workspace. Creating a Session with only a cwd resolves that directory
under the caller's execution authority. The Workspace catalog changes only on
explicit registration.
The application can also list the browser owner's unpublished draft
locations. Both creation receipts and draft listings mark a draft nonblank when
its immutable selection retains completed history, including before first input.
Reconnecting does not require publishing the fork or reading its transcript.
An authenticated application request can page the committed
Language model catalog through `application.models`. Each page reports
the configured creation default, the deployment and model identifiers,
and reasoning efforts actually supported by each route. The standalone
adapter requests this catalog with `optional_default` and receives the exact
route's context window and effective output token default when present.
The session model picker uses the smaller list. An unavailable
catalog or missing default reports its native failure.
The selected application process may also invoke the Host Language router
directly on behalf of an enabled, trusted plugin. Its private
`application.language` request owns one provider attempt and the delivery of
its normalized events. Intermediate batches require acknowledgement from the
consumer. The request reply carries the final batch when it fits inline.
Cancelling the request or retiring the process ends the stream.
These calls use the configured Host provider and credentials and create no
Session, Turn, retry schedule, or stored model transcript.
`application.presets` reads the Host's current Agent preset catalog or the
exact composition document through the configuration API with the initiating
caller's grant. A read spanning extension frames retains one result for that
request. It releases the result after its final fragment, cancellation or
request retirement. A native preset's source is the TOML accepted by the Host.
An application can resolve an explicit ID or the current default through the
same grant. This returns a small identity and health result without reading
display metadata or enumerating sibling presets.
With `presets = true` and `tools = true`, the selected process answers exact
`application.preset.resolve` requests for its own declarations over the active
duplex connection. It supplies their activation status. The Host contributes the
model context builder and the Session model-selection and Goal domains. The Goal
domain exposes the same native controls and projection to other clients. The application
supplies its scoped request inputs and Tools. This source is available for local workspaces.
The workbench reads and edits the active executor's concurrency override through
`application.loop-settings`. The callback requires Host configuration access.
It returns the configured base, the optional saved override and its Settings
version. Saving and clearing use that version. After an uncertain save, reopening
the form reads the provider's recorded choice through Settings recovery.

`application.permission-settings` uses the same Host configuration authority
and Settings revision checks. The workbench resolves its configured default
preset into a name, sandbox and approval policy before saving that field in
`rsi.agent`. Resetting the field restores the configured sandbox for new
Sessions and preserves model, pricing and other Agent settings.

Applications read and change the default for new Sessions through the Host's
`rsi.agent-presets` Settings namespace. The callback returns the effective ID,
the optional user override, and the Settings version. The caller needs Host
configuration access. Changing the default preserves user-supplied discovery
roots. A stale version reports a conflict. Creation uses the shared default
when the caller omits a preset, including when it reuses a named blank. Opening
an existing Session preserves its selection. In an SSH workspace, an
application-only default prompts the user to choose a native preset for that
creation. The shared default remains available for local workspaces.
Selecting a preset targets the existing Session's interactive handle. Only a
regular Session before its first Turn accepts a change. The switch uses the
current draft or durable control revision. A queued message retains its ID,
payload and position and runs with the newly selected composition. The
receipt reports whether the selection changed.

`application.model.select` executes the Session's pinned model-selection command
with a caller-supplied request identity and the current command revision. The
existing command validates route and effort support and commits the choice.
The reply contains the selected value and the actual draft or durable receipt.
Recovery uses `application.command` with the original complete invocation; it
does not call the convenience selector again with a new revision.
The application does not change the creation default for unrelated Sessions.
`application.command` lists the addressed Session's pinned commands, executes a
complete caller-supplied invocation, or reads its request receipt. These operations
use the same live request authority and native Session command service as other
clients. Execution returns its actual draft or durable receipt; the application
cannot choose a publication sequence or replace the expected revision silently.
The owner application's `disarm_goal` operation drops the addressed Session's
live scheduling permission. It returns an acknowledgement without a Store write.
The `compact` operation takes the explicit command's `request_id` and returns
the addressed Session's native manual compaction outcome. It requires the
current caller's credential and the Session owner's authority. A retry reuses
any model attempt recorded for that command.
An enabled trusted application can send `compact_region` for the current
owner's open Turn. Its region names the observed native Fact prefix and the
inclusive positions of retained messages after the system prompt. The reply
identifies the installed summary effect. The executor retains all source Facts.
An engine that provides its own text can use `install_plugin_checkpoint` instead.
The reply is null on durable installation. A rejected selection returns its
reason so the application can close the attempt. A lost acknowledgement leaves
the outcome unresolved until the Session is observed.
A workbench uses draft locations to place blank conversations before their
first message publishes them into the durable Navigation catalog.

The selected application opens one directory observation before paginating.
Its owner callback waits for coalesced changes until the application retires.
Workspace registration and Navigation metadata commits wake Workspace readers
directly. Session changes also wake the Session catalog. The directory uses a
periodic refresh only for a provider that cannot notify it of changes.
An explicit `application.submit` attaches the addressed Session with the
live browser request. It uses the caller's durable message ID,
validated ordered content and native mailbox delivery mode. Success returns
the existing or newly committed message receipt.
`application.terminal` uses the browser owner and the addressed
interactive Session. It exposes the Session terminal catalog and validated
native PTY operations. A create whose key retired before delivery returns
`{"type":"retired"}` so clients can discard the missing terminal. Other
failures keep their own diagnostics. Controller takeover, resize and input receipts remain
owned by the native PTY.
`application.cancel` passes the caller's `keep_inbox` choice to one native
Session-wide cancellation operation, or uses inbox-only cancellation when
`inbox_only` is true, and returns its receipt. It does not first
inspect an active Turn or enumerate message-removal requests. The standard
Session adapter handles unpublished drafts without publication. Interactive
root commands reject an Agent-owned child.
For an explicitly opened Session, `application.history` reads immutable Facts
under the active browser owner's authority. Opening a persisted Session reads
the authorized durable Header, immutable model baseline and indexed
Fact/control cut without attaching
a Session handle, opening activity, or creating projection subscriptions. The
caller's location access and any addressed direct-parent relationship still apply.
Its `through` equals the durable cursor's Fact watermark. Persisted history can
reconstruct selection from that baseline and canonical controls without requesting
a live model projection; catalog rows retain their smaller metadata shape.
Opening an absent or inaccessible Session returns null. A metadata-only read also
returns null for an unpublished draft. Other read failures remain errors. The captured Fact watermark
selects the history cut, while the control watermark identifies its independent
selection revision. An absent producer uses the immutable Header baseline.
A draft open still reads its revision-matched model projection; a failed draft
producer is reported rather than replaced with a default. Durable history does
not require executable Agent or MCP contributions to activate.
The durable `capture` operation accepts the caller's already projected Fact and
control positions. It authorizes one fresh summary and returns that metadata
with the first missing Fact and control slices at its cut. It does not attach
a Session or read a live projection. Absent or inaccessible Sessions return a
null capture; positions ahead of the captured cut are invalid. Unchanged streams
carry no page. Each slice reports its own covered position; control Fact anchors
remain unchanged even when its paired Fact slice ends earlier.
The entire encoded capture fits the ordinary history page budget, including
metadata and both slices. The remaining budget is shared between advancing
streams. An individual record that cannot fit is left to the ordinary paged
reader; capture does not retry with a larger Store allocation or retain a second
page. Captures use
the same two prepared-page reservations and fragmentation lifetime as other
history pages. Their identity binds the Session, parent and both starting
positions; continuations do not recapture a newer cut. Every new capture
authorizes afresh. Listing metadata does not read event bodies.
Fact, control and exact acceptance history reads authorize the
durable Header directly and use the Store, without allocating a Session handle
or opening runtime activity. Every read checks caller retirement before returning;
addressed parent access and lineage still apply. Exact message reads bind both
the message ID and its acceptance control sequence through the canonical control
record, moving its body directly into serialization.
Fact, control, exact-message and inherited Fact pages carry a unique `reader`
identity for one page. Offset zero reads and serializes that page once; subsequent
offsets borrow the same encoded bytes under the original physical request,
Session and read coordinates. Fact, control and exact-message pages also bind
the addressed parent. Their first fragment authorizes the Session and parent
and captures the page. Continuations check the retained
request's live authority and exact page identity without reading Session
metadata again. They finish that immutable cut even if storage later changes;
a new page authorizes and captures its own cut.
The final fragment releases the page. `page_close` releases an abandoned reader;
request or upstream retirement releases every remaining page. Failed or cancelled
preparation retains no page. A single-fragment response retains no resource.
At most two page preparations/transfers share native storage at once. The
application queues page readers before sending their first RPC, leaving native
request slots available for continuation and close. No durable cache is created.
Each UTF-8 fragment uses the available process-frame payload budget, counting
JSON string escaping before choosing its boundary. Eight KiB of the existing
1 MiB frame remains reserved for bounded reply coordinates and framing. Ordinary
Store pages admit 1 MiB of logical records independently of the encoded fragment
boundary. JSON escaping can spread that page across several frames without
another Store read. Larger individual records retain their existing exact-size
read and fragmentation path; the two retained-page permits and serialized-page
ceiling also apply to these ordinary pages.
Control history uses a captured control horizon.
Its wire projection borrows the Store's validated control payloads through
serialization, without materializing a second JSON tree of message bodies.
Its exclusive `after_seq`, inclusive `through_seq` and UTF-8 byte `offset` select
fragments of one JSON event array. Pages contain at most 64 control records,
normally within that ordinary page budget; one larger record uses its exact
Store-reported size. Non-projected records still advance the returned watermark.
Pages expose model-selection commits with their Store-owned Fact anchors;
before the first Turn, a recovered executable generation also supplies its
effective Agent preset. Readers can replay multiple switches at their actual
control positions, including a return to the creation preset.
the native model-selection codec resolves complete replacements. The same
control position carries any change to the Goal domain. Its public summary
contains the current identity, objective, phase, round cap and stopping reason.
A null current value clears the previous Goal. An application-authored command
can carry its original publication time in addition to the Store timestamp.
Control history omits frozen round input
and model reports from this summary. A wait returns
a coherent pair of current watermarks after either stream advances.
Fact reads supply an exclusive `after_seq` and inclusive captured `through_seq`.
They return contiguous pages of at most 512 Facts, within the same ordinary
encoded-body budget. An individual larger Fact is read alone using its exact
Store-reported length. The response never advances beyond the captured horizon;
inherited reads also stay inside their retained fork interval. Pages and decoded
model attempts embedded in Fact pages use UTF-8 fragments. The
[Agent extension history view](../../crates/rsi-extension/agent/README.md) owns
the normalized attempt representation and serialized-page ceiling. Workbench and
inherited reads use that same view, without a second attempt lookup or durable
history copy.
Waiting subscribes to
native observations after the supplied control and Fact cursors. A retired
upstream request loses access. Session listing uses its independent cold path.
Draft and published catalog rows include the native creation timestamp, so an
application can associate its presentation metadata with the same Session.
`application.descendants` reads an authorized Session's atomic Store subtree
without activating Agents. It returns reachable, individually visible descendants
in Agent path order, with direct parents and depth relative to the requested
Session. An open Turn with no known live owner has unknown activity.
Model observers belong to their physical application request and one authorized
Session and attempt. They read bounded pages of the native coalesced prefix,
independently of durable Fact cursors. Closing the reader, losing the device,
or retiring the upstream releases its observer.
If the serving extension disconnects, Host diagnostics report its terminal
operation and error.
An inherited-history reader is bound to its authorized target Session and
physical request. The application can request Facts and model-attempt data
only by interval ordinal and cursor inside the captured selection. Opening a
subagent address also verifies its direct parent before returning any data.
With `RSI_PACKAGE_TIMINGS=1`, the Host also requests process startup timings
in the application opening reply. Applications may supply elapsed setup,
composition and reconciliation milliseconds for the Host diagnostic log.
The opaque continuation belongs to the requesting principal. Retirement also
invalidates a page which was still being read.
Large package closures prepare in the background as soon as the application
profile starts. Optional `routes` announce paths whose first authenticated
request should wait for readiness. Other Service operations and the document
bootstrap remain available while the application verifies its packages.

The product launcher connects to the already selected local Host. Its ordinary
`rsi.service.web` plugin owns browser listeners and per-connection Serve/Desktop
listeners. Control frames are bounded, native-peer authenticated and fenced by
Host epoch plus the `rsi.web.control` descriptor. Applications do not create an
additional Store or rotate credentials when attaching.
Invalid Web/Serve arguments are rejected before activation and retain a bounded
application diagnostic, so the CLI can report the specific rejected option.
Failures before listener/frontend readiness use bootstrap exit code 2. After
readiness, failures including an unexpected Host listener or watched frontend
exit use runtime exit code 1. The foreground application's own shutdown request
or signal succeeds; an independently requested Host stop is listener loss for
that application and exits 1. This follows the application
[failure classification](../../crates/rsi/application/README.md).

`rsi web` starts or reuses one loopback listener, prints a fresh one-use ticket,
opens the browser in the caller's desktop environment and returns. Omitting
`--port` reuses the actual bound port; changing an explicit port or source requires
`rsi web stop` first. Stop retires only that browser listener. Serve and Desktop
instead retain a control connection; disconnect retires their own listener.
Serve is API-only by default. `rsi serve --assets ABSOLUTE_DIRECTORY` additionally
serves an internally verified Web launcher and workbench bundle from that same
authenticated listener using device-receipt and cookie authentication (`POST /api/v2/login`),
without enabling loopback launch tickets. Its explicit HTTP Origin and TLS policy remain unchanged.

An Application Profile may configure `rsi.application.web` with
`assets = { kind = "package", package = "NAME", export = "EXPORT" }` (or an
explicit absolute directory). The resident listener acquires and retains the
selected package closure. Package-backed listener creation has a five-minute
readiness deadline for complete archive and expanded-tree verification; other
Web control commands retain the thirty-second deadline. No hash, file-type or
path check is skipped when starting a listener. An invocation's `--assets` and configured assets are
mutually exclusive. Port and browser-opening options remain invocation-owned.

Ordinary Desktop retains its loopback port in `state/desktop-port`, so the exact
Origin and WebView drafts survive both window and Host restarts. The first
listener selects a free port and durably publishes it before issuing a ticket.
This private record is exactly one nonzero big-endian u16; no-follow reads reject
malformed or nonregular entries. Publication syncs a private staging file before
linking it without replacement and syncing the state directory. A later launch
reclaims only the known regular `desktop-port.pending` staging entry. File work
runs on blocking workers under a Desktop creation coordinator; the selected Host
already holds exclusive state authority. A busy retained port fails explicitly,
without silently changing Origin. Thus one ordinary Desktop listener can be
active per state home. Connection loss still retires the listener, and `web stop`
does not affect it. Explicit source frontends use their configured Origin.

Asset presence never selects browser authentication: Serve retains device
authentication and its requested binding; only local Web/Desktop listeners
issue browser launch tickets.
There are at most 32 control connections, of which at most 16 can retain
connection-owned listeners. Long-lived attachments leave 16 slots for commands.
Excess connections or attachments receive a bounded capacity error. There are
at most 64 pending ten-minute tickets per listener. Repeated tickets share one Host-owned managed device credential.
Revocation prevents new tickets and successful redemption until an explicit Host
restart reauthorizes the managed device.

The default Web source is the installed `web` package's `web` export. An explicit
absolute `--assets` directory is local operator authority. Both sources verify
the internal bootstrap receipt; installed packages additionally retain their
immutable package closure and check required interfaces. Core executable identity
is not a Web bundle family.
The embedded local Web adapter applies the same internal bundle verification.
Its merged operation catalog uses the same Application-local precedence as
dispatch. A later Service generation publishing the same operation ID cannot
replace that local operation or erase unrelated discovery entries.

A watch invocation with an explicit source frontend recipe creates an independent
connection-owned listener. Its exact frontend Origin is validated before HTTP
activation; forwarded headers never select that authority. The caller's ordinary
Process/Sandbox children supervise Vite, including bounded control frames,
readiness deadlines, exit and descendant cleanup. The verified bundle supplies
the launcher and workbench assets; frontend source changes use Vite's document reload.
This listener does not replace the persistent browser listener.

After a source package is admitted, `Refresh` re-resolves that package for all
live listeners using its export. Each listener stages a verified candidate and
publishes only renderer changes, retaining the new package lease. A changed
bootstrap reports restart-required and leaves the old generation serving.
The watching application then drains and re-resolves its own composition.

The following embedded SDK contracts apply only to explicitly composed
in-process services; product commands use the resident listener contract above.

Retained service observation and reload handles do not own the native service
lifetime. After service cleanup, observing its stopped result remains valid and
reload fails; neither operation pins the stopped generation's owner lock.

The native Serve application owns HTTP configuration, process signals and one
ApplicationRun entry. It consumes the API dispatcher, device authentication and
connection-description capabilities, plus a ServingService capability for the
chosen service generation's failure notification and Profile reload. It creates
no backend or Runtime: an ordinary
HttpFactory child owns the listener and its requests within the invoking Profile.
The standard product composes its independently owned service generation beside
this application.
Native signal ownership supports Unix and Windows. Windows handles Ctrl+C,
Ctrl+Break, console close, logoff and shutdown; the OS can bound the grace period
for the last three. Profile reload remains available through its API; SIGHUP is
Unix-only. Unsupported platforms reject before creating the HTTP child or listener.
Complete static HTTP/argument validation precedes platform admission. Malformed
configuration returns `MetaError::InvalidInput`; valid configuration requiring
unavailable signals returns `MetaError::Activation`. The retained application
diagnostic uses the existing `RsiError::Boot` class for Host bootstrap failures.
Activation failures also use `MetaError::Activation` and retain that diagnostic.

The factory validates arguments and HTTP policy during preparation, before any
backend activates. Configuration may be an HttpConfig object with no arguments,
or null with `--bind ADDRESS --origin ORIGIN` and either `--tls-certificate FILE
--tls-key FILE` or explicit `--dev-http`. Production requires TLS and the existing
HTTP/2 browser contract. Development HTTP requires loopback binding and origin.
Certificate contents are read by the HTTP owner at activation, never as arguments.

Calling ApplicationRun schedules its one owned entry before returning a waiter.
Dropping the waiter does not stop the listener. SIGINT or SIGTERM finishes the
entry, allowing the enclosing Profile to drain requests and shut down its owned
service. Listener failure returns a failed exit. Withdrawal fences entry, cancels
the signal waiter and drains owned work; it never signals another service process.
On Unix, SIGHUP starts at most one reload waiter. Stop remains selectable during
reload and drops that waiter before composition shutdown; a closed SIGHUP source
is disabled. The application republishes the read-only HttpListener observation
so another application plugin can discover the actual bound address.

ServeFactory::with_web_assets selects StaticHttpFactory and explicitly requires
the separately composed HttpAssets capability. Embedded SDK callers compose it directly
with `rsi.web.assets` owning the bundle. The product catalog uses the resident
`rsi.application.serve` entry instead.
Its argument and lifecycle contracts match Serve; it does not resolve asset
paths or read files itself. API-only Serve requires no Web build artifacts.

Serve Web additionally owns the authenticated renderer-generation API. Its scoped
HTTP dispatch combines the selected Service's live dispatch with an independent
Application registration owner for asset leases. Only `connection.describe` and
`connection.operations` are deliberately replaced to negotiate the combined
catalog; other duplicate operation identities reject activation. The endpoint
identity and Host epoch remain those of the selected Service. The listener and
lease registrations retire together; renderer publication preserves both. This
composition neither exposes the Service's registrar to the document nor changes
its domain ownership.

## Local Web launch

After frontend readiness, bounded stdout chunks are drained until EOF or child
exit. Unexpected output is reported once without echoing its contents; a log
line is not process termination, including bytes received in the same chunk as
the readiness frame. Before readiness, stdout carries only protocol frames.
Package closure verification runs on blocking
workers, leaving async runtime workers available for listener control.

The ordinary local Web factories own `--port` (default 8787, range 0..65535),
`--no-open`, `--assets ABSOLUTE_DIRECTORY`, and Web-only help. The launcher
supplies frozen executable-relative assets and SSH/browser-opening inputs.
Assets activate before the Service. Missing bundles identify the selected path
and build command. Opening never builds assets or replaces an existing Host.
The ordinary loopback listener derives its exact Origin from its own socket;
owned source frontends use the resident plugin described above.
Local listener failure reports the requested port and suggests `rsi web --port 0`
to select a free port, including Windows reserved-port failures.

Explicit startup rotates a product-managed browser device credential while
retaining its DeviceId, then grants configuration access through the product's
existing Local authority. Revocation during that run is never reversed. The
application retains one random 256-bit launch ticket for ten minutes, redeemable
once at that listener. It closes the ticket owner on retirement. Readiness
prints a fragment-bearing link; the secret is never placed in a query string.
Browser opening uses argument arrays, is bounded and best effort, and is skipped
under SSH. A used, expired or revoked link without a valid cookie requires restarting
`rsi web`; normal reloads and additional tabs recover through the cookie.
Redemption consumes the ticket before authenticating its device. A concurrent
revocation, deletion or credential rotation makes that token unusable; failure
does not undo revocation, issue a replacement token or restore the one-use ticket.

The automatic OS opener receives the launch URL as a process argument. Local
users able to inspect those arguments may see the unused ticket, including while
it remains in a browser's initial command line. Fragment transport prevents HTTP
URL logging, not local process inspection. `--no-open` avoids this automatic
handoff and leaves the explicit printed-link channel. The current opener does
not provide a private cross-platform credential-transfer channel.

Resident browser creation has a separate coordinator from published status.
Package hashing and listener activation never hold the status mutex. Stop fences
any in-flight creation before awaiting its cleanup; a cancelled creation cannot
publish readiness. Status returns Stopped for a terminated listener.

Embedded and resident launchers share one ticket implementation for entropy,
expiry, redemption and retirement. Embedded SDK composition remains a supported
public surface, exercised independently from the product resident launcher.
