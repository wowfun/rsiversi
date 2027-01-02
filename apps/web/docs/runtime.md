# Web document runtime

Only a Host owner sees the option to save the decision for a prepared
Tool marked `can_remember`. Submit this intent once to the owning Session
with the reviewed digest and its durable command revision. The
[Host](../../../crates/rsi/session-protocol/README.md) settles the answer
before it attempts a save. A lost reply may follow a committed write.
Check the original command receipt once and report any remaining
uncertainty. Never retry this change against a newer revision.
For session control commands
(`session/select-preset`, `session/select-model`, and slash commands), the
controller tracks the newest observed `CommandRevisionWire` for the active
Session (`durable` control sequences outrank `draft` revisions), sends that
latest known revision as `expected_revision`, and on `command_revision_conflict`
reconciles against the Host's actual revision and retries once. The [permission domain](../../../crates/rsi-agent/permission/README.md)
is the source of saved rules and the selected mode. The owner-only
[Host settings](../../../crates/rsi/core/README.md#live-agent-settings)
control review availability. The Session catalog defines its allowed
modes. A disabled owner switch also withdraws Auto if the catalog and
the first settings update arrive out of order.
Invalidate the permission catalog and any cached [introduction choices](persistence.md) on reconnect. Use the
current response identity to answer a live fallback once. Historical
rows carry the decision from the Host. The live Session stream supplies
the latest response decision before its matching Tool intents. Keep it
only until the next response or the end of the Turn.

`npm ci --ignore-scripts --prefix apps/web` installs the pinned release bundler.
The UTF-8 release document loads one minified JavaScript shell (`assets/workbench.js`),
lazy ESM route/viewer chunks (`assets/chunks/*`), and one stylesheet (`assets/workbench.css`).
The Models editor loads provider defaults, catalog names, capacity helpers,
discovery, quota and provider or key changes in its existing module on first
use. The startup shell reads available conversation models from the Host.
Opening Models starts its authorized configuration reads alongside the
module import. The setup controller still owns shared catalog state, access
changes and receipts for admitted operations after the editor closes.
Plugins loads the package market, plugin details and the
Host inventory, profile and enhancement operations together. These calls
use the mounted workspace's Mux and cancellation signals. Their preview
and commit checks stay with the plugin catalog.
Settings editors, Plugins and Automation tasks share an in-flight import
for each view. Once the code is available, opening the view mounts fresh
controls immediately. A failed import leaves the next visit free to try
again. A browser that retains a failed module request may require a reload.
Only the active placement can mount controls or report an import failure.
If a main panel fails to load, restore the conversation and its opener
before reporting the error.
Trajectory loads on activation. Focus and pointer motion through the
tab strip leave the inspector unloaded. One pending activation preserves
the reading position and waits for the latest transcript. A failed load
restores Chat, returns tab focus if still held and explains how to recover.
Switching away withdraws the pending activation and its error.
Chat actions and Desktop updates use the same small confirmation dialog
without opening or downloading either view.
Session rename, workspace edit and removal, and Service extensions open a
modal during the triggering action. A repeated click cannot queue a second
prompt. The dialog owns subsequent Host reads and releases them on close.
The Files navigator and diff renderer load on first use. The tab host owns
pending focus and line requests during the import. Closing or replacing
a tab discards its pending mount before it can start a watch or move focus.
Review loads its renderer in parallel with the comparison. One completion
draws the latest selected file in the mounted native pane. A renderer
failure keeps file selection available and recommends reloading the page.
Pending, expired, or failed comparison requests still offer Refresh.
Inline previews inherit the workbench theme and code typography.
The workbench stylesheet and the opaque document share
[code font defaults](../src/code-font.css) and
[preview controls](../viewers/preview.css) at build time. The frame
needs no additional style request. Its existing theme message carries
the resolved color scheme and, for HTML Source, just the code font
and size overrides. A preference edit updates mounted readers without
another file read or document handoff.
The shell contains its static dependencies. Lazy modules import any shared
bindings from that same shell and keep their own on-demand dependencies.
Plugin illustrations and the empty schedule illustration ship with their
respective views. The terminal artwork shared with the sidebar stays in the
shell. Each inline gradient uses an ID unique to its rendering. Render a
glyph directly on first use. Only recurring glyphs of the same weight share
a template in the document. Each caller receives an independent SVG.
The bundler resolves those bindings before emitting source maps so that
generated line and column positions refer to the shipped JavaScript.
Every bundled shell, stylesheet, worker and lazy chunk links its Source Map v3
by relative basename `sha256-<64 lowercase hex digits>.map` in the same
directory. The name commits to the final, unmodified map bytes, including
the source text. The authenticated workbench route serves the map.
The [asset provider](../../../crates/rsi/web-assets/README.md) verifies those
bytes on demand. The development profile exposes
individual source modules for browser inspection. Both builds resolve the QR
encoder locally: the development build serves the pinned ESM distribution
beside the workbench modules and the release build emits a lazy ESM chunk
loaded only when rendering a pairing invitation QR canvas.
A blank document and single lines of plain prose need no Markdown parser.
On the first formatted message or Markdown preview, the browser loads
one shared parser module with the local Marked GFM lexer and CJK emphasis.
Streamed replies, settled replies and Markdown files share the
[strikethrough rule](presentation.md#conversation-evidence). A plain line
with single tildes needs no parser. Apply the CJK extension to
asterisk runs of two or more. Keep the standard tokenizer for other emphasis.
Each parse owns its lexer and tokens. The loaded module holds no previous
document. After block parsing, a plain line can become a single text token
under the same rule used for plain messages. Possible formatting, links,
raw HTML, escapes and line breaks go through the full inline grammar.
It decodes character references consistently from the first render. Append
plain text as strings. Extending a rendered run preserves its text node and
the reader’s selection in the existing prefix, including when closing a
Markdown delimiter changes the suffix. Only
a complete formula in settled content imports the separate KaTeX module.
The Markdown parser chunk carries the host names for site glyphs, and
only a matching HTTP or HTTPS anchor starts the shared artwork load.
The match uses the anchor's resolved hostname. Missing artwork leaves
the link label intact. Browser documents
lazily import the multi-gradient code-file artwork table on first code-file
icon render. Each code icon starts with a complete built-in glyph. The
same SVG receives its language artwork when available. A failed optional
import leaves the built-in glyph visible for the page lifetime.
There is no formula preload, stylesheet, font download or network fallback.
The browser renders MathML. Untrusted Markdown and TeX never supply HTML,
script, CSS or navigation authority. Local links enter the selected
workspace's existing file preview route on activation.

`node apps/web/build.mjs ABSOLUTE_EMPTY_DIRECTORY [--dev]` builds an independent
zero-WASM static Web bundle. The [asset provider](../../../crates/rsi/web-assets/README.md)
discovers the launcher document (`index.html`, `app.js`, `launcher.css`,
`logo.svg`) at the root of the build directory. The workbench compiles from
`apps/web/src/` into `document/`. The package builder exposes this directory
as the `workbench` `web_assets` export. It does not build a native core, spawn a Dedicated Worker, or
require `wasm-bindgen`. The package manifest declares the exact Host wire
versions addressed by the launcher and shipped workbench. Installed products
check these versions during package admission. The build checks the root document against the owning
[Desktop bridge](../../../crates/rsi/desktop-bridge/README.md) declaration.
The launcher reads that document's meta tag. The workbench imports the
same wire declaration at build time.

The workbench bundles only the Montserrat weight used by the
[sidebar brand](presentation.md), with the font license and third-party notices.
Both notices are available as plain text beside the document assets. The
launcher document (`index.html`, `app.js`) localizes its status, recovery, and
device-receipt login copy across `en` and `zh-CN` from browser language
preferences. Its stand-alone stylesheet provides light and dark login and
recovery states with 44 CSS pixel minimum form control heights, including
before a workbench theme exists. After authentication the same page imports the workbench
and reports connection and initial module activation in place, detaching the
launcher shell once activation completes. On Desktop the launcher listens
for native close before requesting one greeting. Mounting hands close
handling to the workbench, which uses the same reply for the running
release without blocking startup. A workbench mounted without the launcher
requests its own greeting. A failed import, initialization or required
module transition returns close handling to the launcher and leaves a
localized diagnostic and Reload
action. It releases the partial mount, keeps access receipts out of errors
and does not replay a launch ticket or module transition. The login panel shows the [device registration command](../../../crates/rsi/docs/subsystems/applications-and-sessions.md)
once, alongside the localized instruction to run it on the Host. An invalid link
can also mean the device was revoked. The [recovery steps](../../../docs/user/daily-use.md)
explain when a Host restart is needed.

The Web package declares the [UI API](../../../crates/rsi/ui-api/README.md)
for Service extensions. The session-scoped catalog and one selected standard
view use the authenticated mux. No observation runs while browsing the list.
The application nonce, current snapshot and single-use input ticket live only
with the selected view. A replacement invalidates its predecessor's handlers.
A mutation belongs to the selected observation across model revisions.
Leaving a selection discards its outstanding replies, even if the user reopens
the same entry before a reply arrives. Transport failure never replays an action.

At launch, `GET /` serves the single-document shell with `/launcher.css`.
After a successful bootstrap the launcher loads
`/document/assets/workbench.js` and `/document/assets/workbench.css` in parallel
with opening the mux. If the selected profile language (otherwise the browser
language) is Chinese, it also starts the authenticated dictionary module
(`assets/kernel/i18n-zh.js`). The workbench uses that same module for its
first render and later language changes. English starts leave it unloaded.
Dictionary failure still opens the workbench in English with a warning.
Keep sign-in controls in a template until the launcher needs to offer
login or recovery. Mount, translate and bind them once, retaining the same
fields through failed attempts. Workbench entry removes the form and
cancels outstanding pairing work before loading the authenticated assets.
The root and the authenticated document use one workbench
tree for scripts, styles, workers, source maps and lazy chunks. The public
launcher has no copy of that tree. Mounting waits for both files. A failed
stylesheet or script load offers the same Reload action. Login and ticket
recovery do not request either asset.
The launcher passes the pending socket directly to the document's mux.
Only a connecting or open socket requested for the admitted device and Host
epoch can be adopted. An already open connection starts workspace, session and
model reads alongside mounting. A pending handshake does not delay mounting.
Disposal before the handshake settles cancels startup without starting fallback
reads. A failed preload closes the socket. Reconnects open
their own socket. After mounting, the document releases the launch form,
its handlers and bootstrap data.

`app.js` immediately strips any one-use `#rsi-launch=` fragment from the URL via
`history.replaceState`. An explicit `#rsi-launch=` ticket always takes precedence
over any server-inlined authenticated bootstrap: on loopback HTTP it exchanges
the ticket on `POST /api/v2/browser-bootstrap` (`x-rsi-csrf: 1`,
`x-rsi-launch-ticket`) to receive both the `HttpOnly; SameSite=Strict` cookie
and `{ endpoint_id, device_id, host_epoch, profile_preferences, boot_manifest }`,
seeding `MuxClient` and mounting the workbench in place inside `#root` without
a second page navigation or pre-mux `connection/describe` and `connection/caller`
POSTs. A rejected launch ticket never opens an existing session automatically.
On a 401, the launcher explains how to get a fresh link. An authenticated root
already carries the session, so the launcher focuses one explicit Continue
action, visually separated from the invitation form.
With a public root, Reconnect checks for a cookie only when requested, including
one acquired in another tab. Desktop's recovery page makes the same
request via Reopen. A cross-site navigation from its local document may
omit the Strict cookie from the initial GET. The [native greeting](../../../crates/rsi/desktop-bridge/README.md)
then asks the admitted launcher to reconnect from its own origin.
A rejected cookie ends that attempt. The mux
authenticates the current cookie independently on connection.
When no `#rsi-launch=` ticket is present and `GET /` delivered an authenticated inline
`<script id="rsi-authenticated-bootstrap" type="application/json">` payload,
`app.js` adopts it directly and opens `/api/v2/mux` with zero pre-mux POSTs.
The workbench reads this preference snapshot directly in memory. Standalone
`/document/` carries its own snapshot in the document attribute. Neither
entry path serializes a second copy in the DOM.
Unauthenticated visits (including HTTPS) reveal the device-receipt login form;
`POST /api/v2/login` returns the same bootstrap payload for in-place mounting at
`/`. Local launch tickets are exchanged only on the HTTP loopback listener. A
configured development HTTP listener without ticket bootstrap also accepts device
receipts.

The anonymous launcher also accepts an owner-issued six-digit invitation.
The QR image and Copy invitation link action share the same
[waiting invitation](../../../crates/rsi-api/device-api/README.md#owner-approved-browsers).
Copy address always copies the listener origin alone. The launcher removes the fragment immediately,
prefills the code and waits for a deliberate request. This also applies
when following a QR link on an already open login page. A pending claim
keeps its current identity and ignores a second invitation. A launch ticket or
an already authenticated page takes precedence. The claimant creates a
fresh private key in memory and uses the
[browser exchange](../../../crates/rsi-api/http/README.md) until cancellation,
expiry or receipt of the device cookie. A successful exchange reloads the
authenticated root. Neither the invitation nor its key is stored.

Receipt login reads the `id` and `token` issued by the [Devices
application](../../terminal/README.md) and supplies the receipt ID as
`X-Rsi-Expected-Device`. A raw token carries no expected identity. A
malformed receipt stays in the form for correction. Display receipt and
Reconnect errors beside the receipt field and return focus there, keeping
the message and field together in short windows. When a launch link fails,
focus the recovery action if available, otherwise the explanation above
the sign-in choices.
Receipt login and Reconnect each use the same browser session as pairing.
While either request is pending, its status stays visible and the launcher
disables the other sign-in actions. Failure restores the controls and
focus for retry. Entering the workbench retires any invitation listeners,
timer and in-flight pairing request.
While a request is pending the browser shows the comparison number and
offers cancellation. Only a visible, pending page polls. A lost response
leaves a manual status check with the same private key. Receipt login
remains available before a request or after cancellation.

Sign Out checks the current and parked composers only when invoked. Text,
attachments, uploads, quotes, references and pending or uncertain submissions need
confirmation because the page owns them. Preset selection and errors alone
do not. No draft copies are written for recovery.
Sign Out returns to the unauthenticated launcher shell at `/` after the listener
confirms logout (`X-Rsi-Expected-Device` pinned). A failed request leaves the
workbench and its drafts open and lets the user retry.

Inside `/` (and the authenticated `/document/` alias), the workbench connects directly to
[Serve](../../serve/README.md) over native `/api/v2/*` HTTP operations and
multiplexed `rsi-mux-v2` WebSocket frames (`/api/v2/mux`). HTTP reads refresh
`x-rsi-host-epoch` and retry once only on pre-admission `409 epoch_stale`.
Frames above 64 KiB use a declared-length BeginCall, bounded CallData and
CallFinish. A mutation can switch transports only before sending OpenCall,
CallFinish or the HTTP body. Once sent, the client reconciles lost replies,
surfacing `500 outcome_unknown` without replaying mutations. The document keeps the
credential device from authenticated boot, or the first device returned by
`connection/caller` if boot supplied none. The mux handshake reuses this
device and the last Host epoch. A rejected handshake invalidates the attempted
epoch so the next attempt refreshes it with `connection/describe`. Fallback
calls, epoch refresh, file publication and Sign Out pin the same device
through the [HTTP listener](../../../crates/rsi-api/http/README.md).
A replacement cookie in another tab cannot rebind this workbench. When
identity or epoch negotiation returns 401 the workbench stops automatic
reconnects and tells the user to save unsent text before reloading.
A new document can use the new login.

While waiting to reconnect, a browser `online` event starts the pending
attempt immediately and resets the retry delay. An `offline` report
cannot determine whether a local Host is reachable. Both automatic and
manual retries remain available. Connecting or closing the mux cancels
the pending timer and network listener together. Closing also cancels the
outstanding identity request or socket handshake. Callers waiting for that
attempt are released. The next connection starts independently.

When the socket becomes usable after an interruption, reattach the live
Workspace and Navigation inventories even if the first handshake failed
and the initial reads used HTTP. A superseded HTTP listing cannot overwrite
a live inventory. Resume an incomplete first-use check only until a
listing supplies a workspace, the operator makes a choice or a default
workspace request is sent. Reconnection never repeats that mutation.

Use the startup model reads on reconnect to refresh configuration access,
the shared catalog and Agent defaults. An open Models editor that already
owns these reads keeps them. Reconnection alone never reads providers or
credential badges.

The mux exposes the start of its current authenticated connection while
that socket is open. For a preconnected socket this starts at adoption
by the workbench. Replacing the socket replaces that time. The browser
keeps no history of earlier connections or sign-ins.

`/api/v2/mux` carries JSON envelopes as WebSocket Text frames (zero browser
`TextEncoder`/`TextDecoder` overhead) and raw binary attachments as bounded
`<= 64 KiB` Binary chunks. Calls and subscriptions receive the attachment
as a byte view. A single chunk shares its WebSocket buffer and starts after
the five-byte header. Multiple chunks assemble into one file-sized buffer.
Consumers use the view's range. Only whole buffers may be handed off as
raw file contents. Server replies always start with Text, including replies
with no body. The [13-byte header](../../../crates/rsi-api/protocol/README.md)
belongs to binary requests only.

A dispatched call or subscription owns its partial reply on the active
socket. A synchronous failure to encode or send creates no outstanding
operation. Cancellation releases the partial reply. Settlement removes the
abort listener even if the caller reuses the signal. The client ignores
later chunks for an absent operation. Closing or replacing a socket
settles its pending reads as disconnected and its dispatched mutations as
outcome unknown. A late frame or close event from that socket cannot
deliver to or cancel operations on its successor.

A subscription delivers the decoded item and the attachment view.
Synchronous handlers run inline. Only a pending asynchronous handler
queues later frames. A sink failure or unsubscribe discards queued data.
Receiving a terminal frame immediately stops credit grants while earlier
items finish in order. The [credit window](../../../crates/rsi-api/http/README.md)
counts completed items. End-handler failures reach the error handler once.
Calls, subscriptions and raw file replies parse their JSON text once.
HTTP JSON responses use Fetch's text decoder, including error details.
Only binary attachments and outbound binary requests need byte views.

The HTTP transport supplies serialized JSON directly to Fetch. For a caller
that supplies encoded bytes, it snapshots the selected byte range once so a
pre-admission epoch retry sends the original request.

Live model pages and settled attempts share the [packed JSON stream format](../../../crates/rsi-agent/session-protocol/README.md).
Live model updates travel as pure JSON `ModelLivePage` envelopes (`records`, no binary
attachments) over `rsi-mux-v2` WebSocket Text frames, eliminating browser `TextDecoder`,
Base64, and varint parsing while appending UTF-8 text and reasoning directly
to indexed blocks. A named streaming tool keeps only a compact preview of
its top-level display fields. Scan string boundaries as fragments arrive.
Decode the selected label when publishing a complete revision. An ordinary
label may show a prefix. File paths and URLs wait for a closing quote
and valid escapes. The transcript text never includes argument fragments.
Nested data, program source and write bodies stay out of the preview.
Keep unchanged preparation rows through further deltas. A recorded
intent replaces preparation metadata and its recorded
start enables the running view. Only an open, visible running command
subscribes to [`session/job-output/2`](../../../crates/rsi/session-api/README.md) for its exact Turn and effect.
The same subscription serves an expanded background job by job and origin.
Keep raw bytes for each visible stream so a character or escape sequence
split across appends displays correctly. An unchanged channel retains its
text and selection. Hiding or closing the row releases the observation and
both byte windows. At stream end only the rendered result stays in the row. Streaming, settlement and history replay derive the same reply ID
`assistant-<turn_id>/<effect_id>`. The separator is outside the Agent
identity alphabet. A [history row](../../../crates/rsi/session-protocol/README.md)
for a user, Tool or imported reply uses `user-`, `tool-` or `imported-`
followed by its Fact sequence.
The latest conversation settlement sequence retires stale prefixes by
comparison with the publisher's accepted Fact head. Each visible preview
remains until its own settlement or abandonment arrives. The streaming flag controls which actions are available. A settled
attempt outside the transcript
needs only its usage record. Oversized structural events arrive as contiguous
`event_part` records. Only their complete JSON text is parsed and admitted at
the original event boundary. Initial conversation opens request the latest 32-row tail window from the
server-derived [`session/conversation-history/16/read`](../../../crates/rsi/session-api/README.md)
projection, while earlier-page loads request 128-row continuation pages. Selecting a Session starts its history read before publishing
the pending view, including when opened by keyboard. The selected view
publishes loaded history only after the reply. Browsing the directory,
moving focus or cancelling a pointer gesture starts no history request.
Changing the selection aborts the read and discards late replies.
Display converts each row directly to an entry, using the human message ID only
to reconcile the corresponding optimistic send. Unmounting that local echo
releases its article. An abandoned live reply also leaves the Chat row
cache, including when the reader has switched to Trajectory. A live reply
and its matching settlement still share one article and disclosure state.
A fork lookup that needs only the terminal Turn and pagination cursor
creates no display entries.
The local transcript publishes immutable snapshots. Beyond 128 rows, appends
reuse completed pages and replace only the tail. Loading older history and
editing a rating or optimistic row preserve unaffected pages. Chat can skip an
identical page prefix when assembling Turns. A mounted flow renderer still
receives read-only arrays. Loading an earlier page or leaving Chat can require
a new projection, without modifying any snapshot still held by a reader.

The selected attachment merges Turn usage at the same cut as its transcript. Earlier pages can complete a partial Turn. Live settlements
extend the same counts without a second history read. The controller's
monotonic `usageVersion` advances with changes to that window. Detailed
usage, folding and available Turn controls belong to the projection key.
With no manual disclosure, reuse frozen rows up to the first changed Turn
or fold boundary. Never reuse counts across usage revisions.
Live terminal Facts
supply the same fields as historical Turn evidence. The Chat model discards
diagnostic messages and partial output bodies when recording a failure.
Service extensions and historical cards share the standard view renderer.
Reading a historical card cannot start live plugin code. The workbench
loads the surface coordinator and executable sandbox on demand for the
first live surface or mounted workspace plugin. A delayed import uses only
the current snapshot. If the need disappears, it cannot mount controls
or report an obsolete failure.

The workbench consumes [live surface](../../../crates/rsi/session-surfaces-api/README.md)
and [workspace plugin](../../../crates/rsi/workspace-plugins-api/README.md)
snapshots directly. Only the current attachment or workspace can publish its
matching snapshot. A missing list or unsupported plugin location supplies
no live controls. Stream end, failure and disconnect retire its controls.
A new finite inventory can restore workspace plugins when observation is
unavailable. An unavailable or obsolete read cannot restore the previous
approval. A workspace identity supplied for a text read travels unchanged
to the Host. Approval failures belong to the initiating workspace. A save
failure belongs to the Session that supplied the live surface.

Saving a live surface uses its lowercase name, replacing a leading run
of punctuation with `p_`, then truncating to 64 ASCII bytes and stripping
trailing dots. A confirmed replacement names the exact plugin shown to the
operator. Both requests use the displayed surface revision. The direct
[save receipt](../../../crates/rsi/workspace-plugins-api/README.md)
must identify that plugin and its resolved workspace. A missing or mismatched
receipt leaves the outcome unconfirmed. Check the workspace inventory before
retrying.

Session switches
are fenced by a monotonic attachment generation and `AbortController` so stale
in-flight replies from superseded sessions are aborted and discarded. In browser
runtimes, each primary or embedded view follows history, model and pending
interactions through one [`surface-observe/11`](../../../crates/rsi/session-api/README.md)
subscription in Chat mode. A live reply stays available through its commit
marker. A matching `model_settled` history frame promotes that exact reply
and applies the recorded timing, retry, failure and usage together.
A token reading with an inexact JavaScript total is unavailable in both
Chat and Trajectory, including when loading a history page.
Only history advances the durable cursor. The subscription starts after
first paint at the snapshot's exact `(durable_seq, durable_control_seq)`
watermarks. A stopped interaction source falls back to the interaction snapshot. A stopped model source leaves history and interactions attached.
A separate records-mode subscription carries projections and, for published Sessions,
background jobs and Agent terminals. Both subscriptions check the Session
target before applying an update or a stop notice. A mismatch ends only
the affected subscription.
`session-surfaces/observe` remains independent for plugin-owned surfaces. The latest page seeds
the Human inbox at this same cut. The Host supplies each item's target and
optional Turn binding. `InboxDisplay` reconciles local sends with acceptance,
replacement, promotion, claim and discard by message ID. An idle local send
appears in Chat immediately. Once the Host accepts it, its actual target
controls placement, even if another client started a Turn while this client
was sending. Acceptance alone does not claim the input. Keep the queue slot
through replacement. A promotion moves a steering item into the next Turn
queue and releases its binding. A claim ahead of the Fact cursor starts the
running indication and shows an admitting row until the matching Fact supplies
the transcript entry. Seeing the Fact first also retires the pending row.
A late control cannot revive it or restart a settled Turn.

A fresh page replaces the durable inbox on open and reconnect. Admitting rows
are transient, with no queue journal or new subscription. A rejected idle send
removes its local echo immediately. Retry requires no unsettled input.
Read a missing message body only on demand. Replacement and withdrawal compare the operation, slot,
expected message and independently computed request fingerprint against
the receipt, including a receipt recovered by status lookup. Pagination follows the server's `next_before_seq` even
across a fully filtered page. A tool intent can precede
that cut or a backward page boundary. Its name, display fields and historical surface summary
follow the matching Turn and effect into its result. Earlier pages can
complete an unpaired result. Settled results keep their original intent.
Terminal Turns retain no pending intents in the live attachment. No tool argument
buffer is needed to join these events. The resumable streams cover events
that arrive between taking the snapshot and subscribing.

The inspector Start page uses the registered tabs without reading files,
opening terminals or observing jobs. Only the chosen tool starts its work.
The inspector restores a document from its owning Session. Switching
documents retires the preceding viewer and cancels its current read.
Window-level browser checkpoints convey no workspace or Session authority.

Command cards and background output render recorded text through the
terminal's rendition and palette rules. Lines containing carriage returns,
backspaces, or ANSI erase-in-line (`CSI K`) replay cursor movement against a
line-local virtual column buffer supporting `8`-column tab stops, zero-width
combining marks, and two-column wide glyphs before SGR emission; plain lines
stream without column allocation. Consume ANSI parameters within the
terminal's fixed parameter count, discarding non-rendition controls and
application strings while retaining decoder state across fragments.
Replay each sampled stream independently. A control sequence on standard
output cannot consume or style text on standard error. Keep the unchanged
stream mounted when the other changes, including across settlement.

The current checklist uses the existing Session projection stream. Compare
a recorded list with the preceding successful list in the same loaded
history on disclosure. Missing earlier pages leave the comparison unknown.
Do not read or persist a second copy of the list.

Boot and live observation use the same [system notice](../../../crates/rsi/session-protocol/README.md)
coordinates. Expanding a context, prompt, summary or raw Trajectory record
uses one `session/history/12/read` with limit one and the exclusive cursor
immediately after the indicated Fact. The result stays with the mounted
detail. A Session change or a different record invalidates a pending read.

The editable composer projects DOM text and atomic path and skill spans
onto draft offsets in UTF-16 code units. The original spelling supplies the
offsets and clipboard text. A committed edit shares one projection of text
and caret across the draft, chip decorations and suggestions. Only text
containing mention markers needs decoration. Plain edits without an active
trigger need no suggestion task. A command, staged session or selected quote
adds no characters to the editable body. The editor adds no durable state.
The mounted editor owns text undo and redo across the browser's atomic
chip replacements. Each step keeps the removed text and the offset and
length of the inserted span. Replaying it creates the opposite step.
Replacing the draft discards both stacks even when the same text recurs.

While the slash or unquoted mention menu is open, the composer reads
`rsi.workspace-skills` with one `session/resource/1/read` List request
for the attached Session. It displays only the returned human catalog.
Closing the trigger cancels unfinished work and releases the catalog.
A command remains usable while discovery is pending or unavailable.
A source can request a later update through `request.refreshAfter(delayMs)`.
Schedule once after the source settles. Replacing a query or closing the
menu cancels its lookups and timers. Sources without this request do no
polling.

Answer feedback belongs to the Session view that supplied the settled Fact.
The first hover, focus or activation reads that Session's saved rating and
version. A submission or explicit retraction uses the same target, Fact and
observed version even when another conversation is selected in the main
pane. A closed view cancels pending reads and releases its editor.
Inherited or imported records have no rating in the receiving Session.
Session feedback uses
one append to the [Session plugin records](../../../crates/rsi/session-api/README.md)
for producer `rsi.feedback` at the latest observed Fact. No read or
checkpoint is needed. Explicitly retrying an unchanged submission uses
the same request and ID. Session feedback never submits conversation
text, attachments or references. Switching the main Session closes its
feedback dialog.

A session reference belongs to the originating composer draft from the
moment it is selected. Pending and captured sources share the message limit
of four distinct sessions. Capture preserves selection order, regardless of
response order. Only a native suffix for the requested source and target can
replace its pending entry. Removing that entry cancels the read. Late replies
cannot restore it or change a different draft. Reference contents stay in
memory until submission as a `{kind: "reference", reference}` content part.
If a submission fails while the user selects new sources, the newer selection
for each source wins. The draft retains each distinct choice. Sending resumes
once the selection fits the message limit.

A transcript quote belongs to the same in-memory composer as the text
beside it. Selecting another Session or workspace swaps the draft without
copying quotes into the new composer. The submitted message carries one
Markdown rendering. If delivery fails, the originating draft recovers its
quotes ahead of any newer selections, even when it is no longer visible.

The workbench keeps inactive composers in this tab. At 64 inactive drafts,
switching composers releases empty drafts left by completed background work
and offers to reopen the oldest remaining draft. This is a reminder. A full
list cannot discard text, quotes, uploads, attachments, captured or pending
references, pending choices or retry identities, or block navigation. The
independent 64-image [preview cache](persistence.md) may revoke old object
URLs without removing the underlying published attachment.

Prompt submission and cancellation remain available after first paint.
After an uncertain submission, retrying unchanged text, attachments and frozen
references reuses the original request, including delivery and model options.
Replacing or removing a reference creates a fresh input.

A published history page supplies the durable command predecessor. The
control stream advances it. When opening that page starts a usage read, the
first [metrics reply](../../../crates/rsi/session-protocol/README.md) supplies
the current model and availability even if usage reduction is incomplete.
Only the same selection and model edit may accept the result. Drafts, a
missing predecessor, an absent meter or a failed initial read use the
dedicated model-selection read. Model changes still read back a fresh
selection and predecessor. When the active Session receives a Turn completion,
start its usage read immediately. Refresh the activity roster and tools only
if the panel is open. The existing [attention feed](../../../crates/rsi/navigation-api/README.md)
also reports changes to the number of running descendants. A closed
panel uses that count without reading the subtree. An open native
panel refreshes the roster on a count change to resolve the rows.
Unrelated attention updates leave the roster alone.

A visible, writable side conversation issues one bounded metrics read for
its own loaded history and again after a later Turn settles. Its footer
uses only complete Session totals. An incomplete reply may still identify
the current model. The side view never follows a partial scan, requests a
second model read, changes the primary selection or shares the primary
meter. Hiding the pane cancels the pending read. Ordinary renders, older
history pages and reopening a settled pane reuse its current reading.

Model observation accepts only the selected Session in both the reply target
and the page. It displays conversation output only. A single header tracks
page order and the last complete revision under the
[Turn stream contract](../../../crates/rsi-agent/turn-protocol/README.md).
The decoder checks the declared prefix bound and event offset before publishing
a complete snapshot. The decoder owns mutable block state. A snapshot
exposes only the immutable text and reasoning in block index order, using
the same projection as a settled attempt. The decoder gives each text
and reasoning tail its own cursor. It reuses that object only for contiguous
growth in the same block. A renderer can therefore consume several appends
in one frame, starting at its own last rendered length. Changing blocks,
replacing a block or snapshot, inserting earlier text or reconnecting
invalidates that identity. A live reply and its settlement share a row by
Turn and model effect. Two effects in the same Turn cannot share a row,
even if their answers are identical. A settled answer can extend its
visible tail only when its text contains the exact rendered prefix. Otherwise reparse
from the beginning. Reference definitions can invalidate even earlier
blocks. Cursors never cross the wire.
The first observation establishes a running reply immediately. Keep
its row mounted for lookup and contributions. While it has no content,
it adds no space between the transcript and the running indicator.
The first visible text or reasoning, new tool rows and removals are
immediate too.
Publish subsequent cumulative text at most once per animation frame.
While a side pane is hidden, keep decoding but defer further growth of
an existing reply. Cancel any queued paint and publish the latest content
on reveal before rendering. New rows, removals and settlement stay immediate.
An isolated update leaves no empty frame scheduled. Timing, usage and
argument fragments that do not change the visible content advance only
the decoder. A Turn terminal or stream error cannot lose a complete
revision. A store write that already includes all live messages consumes
the pending frame, retiring any matching settled preview at the same time. A malformed page or incomplete EOF
ends only that stream. Durable settlement remains available through Session
observation.

The mux retires an export subscription on completion, disconnect or handler
failure. The export consumer owns cleanup of its file sink or native reservation.
Desktop lifecycle and clipboard operations use the top-document bridge injected
by the carrier. Copy resolves after the native or browser clipboard accepts
the write. A missing browser clipboard rejects the request just like a
denied write.

Session exports (`session/export/2`) check the source, contiguous UTF-8 byte
offsets, final length and EOF before closing the sink or releasing a download.
The UTF-8 byte length of each encoded chunk feeds the offset and browser
limit checks. The same bytes go to the sink. JSON envelope lengths include
escaping and framing and cannot measure the exported payload.
The export action opens the browser's available `showSaveFilePicker` on the
user's click and saves the conversation selected at that click, including
when the user changes conversations while choosing a file. Each chunk
respects the selected file's write backpressure. An operation that opens a
writer and then loses its Host connection aborts that writer.
The `Blob` download fallback buffers up to 32 MiB and consumes frames
synchronously. A framing, offset or length error aborts the sink. A successful
export returns its filename and byte count directly to the caller. Dismissing
the save picker leaves the workbench as it was. A failure to open or write the
selected file reports an error. The
[Desktop adapter](../../desktop/README.md) checks the native reservation
once on acquisition and forwards frames through
the [Desktop bridge](../../../crates/rsi/desktop-bridge/README.md) and coordinates
native close attempts. The document acknowledges an attempt after its close
hooks settle. A failing hook vetoes that attempt and leaves the window open
for a subsequent user request.

Chat and Trajectory display the selected fork prefix before local messages, with one inherited-history divider. Opening a fork reads its latest page. Earlier messages load on request. Parent entries support copying and retain their source identity.

The workbench uses the navigation owner's archive capability for sidebar actions
and the archive shortcut. In the standard workbench, Navigation and Session
use the same [managed browser slot](../../../crates/rsi-api/auth/README.md).
A navigation reply supplies the connection's owner indication for Session
controls. Disconnect clears both indications. Reconnection refreshes the recent
list and its archive capability. If no navigation reply is available, the first
owner-only control requests the indication from Session. This result is shared
across conversations until disconnect and cannot enable navigation actions.
Each command still checks authority on the Host.

The connected sidebar follows the [Workspace inventory](../../../crates/rsi-workspace/api/README.md).
Its first complete inventory serves as the startup read. It also replaces
the previous inventory after reconnect. Local mutations apply their receipts
without another list call. A newer directory publication takes precedence
over delayed edit and reorder receipts. Track the last complete publication
only in the controller. An SSH caption change or an edit to another row
leaves pending commands intact. If a register reply arrives after a
publication, use the published row. Never restore a removed registration
from an older reply. For a new id absent from both views, resolve that
exact id with one caller-scoped `workspace/get/7` before selecting it.
A newer publication supersedes that lookup too. If the record is gone or
access was withdrawn, keep the picker open and prompt the operator to
choose again. In HTTP-only mode a finite listing supplies the same
initial data. A pending listing keeps local additions, removals, edits
and the complete manual order accepted during that read. SSH captions
cannot replace the name or folder set in the reply. Within one connection,
workspace rows sharing a target reuse its display name. On reconnect,
retire previous captions and pending lookups. If the new inventory includes
SSH workspaces, share the fresh target lookup with the directory picker.
Show the target ID while names are unavailable. Losing a registration
removes the group while preserving its
conversations and any draft for the selected conversation.

The sidebar uses the [attention feed](../../../crates/rsi/navigation-api/README.md)
to distinguish approvals from questions and show visible running subagents.
Session and workspace confirmations name the scheduled tasks that will pause.
When scheduled tasks are the only activity, the confirmation explains the
pause and warns that work running at confirmation will stop. Existing running
work requires Stop and archive. Cancelling leaves both the Session and its
schedules active. Restoring the Session resumes future deliveries. The
`workspace.toast` outlet shows the committed Workspace archive count under
`workspaceSessionsArchived`. This notice replaces the previous archive notice.
Only a single-conversation archive offers Undo.

The first archive request names a Session. If work is running,
the operator can review what would stop and confirm that same Session. Archiving
the selected conversation returns to its workspace. Archived conversations are
available in history search, where an authorized operator can restore them.
Opening one keeps the transcript, forks and drafts available. While the
selected Session is known to be archived, the composer explains why sending
and resuming a paused queue are unavailable. The Host owner can unarchive
it in place. This replaces Undo for the same Session. Queue edits and
withdrawals remain available. Restoring neither
submits a draft nor resumes the queue.

The recent directory supplies archive state for its visible Sessions. When
a metadata revision changes, check the selected conversation and open side
chats omitted by the first active page through Navigation's authorized
summaries. One batch can resolve 64 distinct identities. A delegated child
shares the status of the root that opened it. A missing page row alone does
not imply archival. Only the current views can receive their own results.
The Host decides whether work can run at execution.

Submitting a message search discovers sources and reads the first page in one
request. Loading more matches uses the result cursor. Continuing an incomplete
index uses the discovery cursor from the displayed page. The displayed progress
comes from the same reply as its matches.

A published conversation's sidebar row supports pinning and unpinning by mouse,
keyboard or touch. A pinned row keeps its pin control visible. The navigation
owner supplies the pin order and preserves both custom and first-prompt titles.
One navigation subscription supplies pins and recent rows on connection and
after reconnect. First-Turn and access changes replace the visible page even
at an unchanged metadata revision. A replacement supersedes any older read
or continuation. Additional pages add ordinary rows only. Finite queries
serve pagination, explicit refresh and clients without a live transport.
The sidebar ties cached archives and open search results to the current
authorized first-page publication. Refresh the current search when this
page changes, preserving the input, scope and any ongoing IME composition.
The Host directory omits unpublished drafts. Show an unpublished SSH draft
in search while its exact workspace is in the authorized inventory.
Removing it from results preserves the draft for an authorized return.
For open conversations outside that page, only an explicit null in the
authorized exact lookup confirms that the target was removed or became
inaccessible. Close that conversation and its panels, keeping unsent
drafts in memory for an explicit authorized return. Explain that the
conversation is unavailable and point to the workspace chooser for a
new conversation. A failed lookup or disconnect alone leaves the
selection intact.

The keyboard Stop gesture uses the same Session cancellation and queue
pause as the visible Stop button. The Host requires its owner for this
cancellation of a published Session. When the shared owner indication
identifies a paired participant, Stop stays visible and focusable with its
reason, and neither activation nor Escape invokes cancellation. The
participant can still withdraw a pending message. Only the current occurrence of a running
conversation can complete the gesture. No pending key survives a Session
switch, a Turn boundary, a modal interaction or loss of focus.

The header observes running and stopping background jobs when the active
Session publishes and reconnects the roster when its transport returns.
Opening that control focuses the job list in Tasks. The header, Session panel
and Tasks share one roster subscription and at most one mounted list. Moving
between the two hosts preserves the open job and output stream. Visible live
rows share a one-second timer. Settlement, hiding the page or closing the
last view stops it. Opening an individual job observes its output until
the row closes or leaves the view. The Host owner can request a stop for a
running job with a current execution origin. Job status comes from the roster.
Job output tails and native clipboard images use the same canonical padded
Base64 decoder at their binary input boundary. In the main editor and each
writable side editor, the browser hands pasted files directly to that
editor's draft. A paste without files or plain text can request the native
image once. Picker and native clipboard results start uploads only while
their original editor is available with the same draft. Switching tabs,
closing the editor or answering a question in its place cannot redirect
the result. An upload already in progress finishes against its original draft.

The composer's session-scoped Plan outlet shows the active Session's projected
mode. The Host owner can leave Plan mode at the displayed revision. Disable
repeat exits for that projection until refusal or replacement. A new active
revision makes the action available even when the stream coalesced the
intervening inactive state. A revision change alone keeps the control and
its labels in place. When the focused action disappears, return focus to the
composer.

Drafts observe projections alone. Observed projection cursors and accepted command
receipts advance the active Session's command revision alongside durable control
sequences so subsequent commands (such as model or preset selection) use the
current predecessor. The first durable Fact, from a history read or
a live update, ends the draft in both the header and the sidebar. A pending
submission alone does not. Older blank rows from Navigation cannot override
the selected Session's Fact cursor. The projection stream then carries the job
roster without waiting for Turn completion. A changed or disconnected Session
releases its observations.

The session input dock shows the objective and phase of an unfinished Goal.
The projected Goal and its command revision come from the active Session.
The dock observes live activation while a Goal is visible. A disarmed active
Goal can be resumed. Pausing lets admitted work settle. Edits use the revision
at which the editor opened. Changing the Goal or Session releases its editor.
A lost response keeps the original logical request until its receipt is
resolved. The Host owns authorization and round allocation.

The reminders workspace uses the managed owner indication from navigation
to offer manual authoring in the standard workbench. The Host checks the
caller on every [Schedule command](../../../crates/rsi-agent/schedule/README.md).
The live Session's `rsi.schedule.next` projection updates the sidebar
clock with the Host's next linked reminder. A null mark removes a linked
clock. An earlier Workspace deadline keeps its place. On equal deadlines
the linked reminder takes precedence. Opening the schedule manager loads
the full authorized catalog.
For an existing destination, retry a Session command with its original
request ID to recover the receipt. For a new destination, the
[Workspace schedule API](../../../crates/rsi/schedule/README.md) allocates
the task ID and reserves identity without opening another Session.
If the create acknowledgement is lost, retain the draft and let the operator
check All tasks before submitting again. Never replay that create automatically.
Edits submit the observed revision or original Session rule and changed fields.
The corresponding catalog stream owns the saved result.
A pending independent delivery remains visible through recovery.
History loads only for the selected task and does not
subscribe to each receiving conversation. Clearing completed tasks submits
the observed IDs grouped by conversation. After a failed or interrupted
clear, refresh the catalog because some groups may already have committed.

The Review pane opens the most recently accepted comparison in the active
conversation. A pending comparison resumes its requested file when the attached
Session announces changes for the same Turn, including during the summary read.
The pending summary retains the authorized scope for this read. Another Turn,
a completed request or a discarded selection cannot trigger a read.
A capture with no recorded changes has no such announcement. Refresh remains
available to check its outcome or recover from a missed announcement.
The pane shows omissions alongside partial file lists. A finished comparison
with complete coverage can confirm zero text changes. An unavailable or expired
comparison, including a non-Git workspace, has its own status. A changed file
without textual hunks can still be a rename or a mode change.
At the end of a conversation Turn with recorded tool activity, Compare workspace
opens the comparison for that Turn. Selecting it reads the authorized Turn on
demand. A missing or evicted comparison leaves the Turn's result unavailable.
The Turn reuses the currently displayed comparison's summary. A returning
virtual row picks up any changes made while it was outside the visible window.
Mounting or scrolling the transcript never issues comparison requests.
Hovering a changed file for 500 ms or focusing it with the keyboard
previews the recorded comparison. Reuse the selected file's parsed patch
when available. Otherwise one `workspace_review/preview/1` read supplies
the file totals and the start of its patch. This does not select a review
pane. Leaving the row or changing Session releases the preview. Starting a new
comparison clears the previous capture before awaiting the Host. A failed read
keeps the requested Turn selected for retry and cannot show another Turn's
files or patch.
The changed-file picker and its page controls retain the selected comparison.
While a replacement page or patch loads, remove the previous file's actions
and patch from view. Canceling that selection keeps the last complete page
and its cursor. A stale response cannot replace it.
Opening a file from a session action resolves the current comparison, including
when that file also appeared in an earlier one. An explicit reopen always
asks the Host for the authorized latest summary. If the same completed
comparison is still selected, it reuses the loaded first page and the
selected file's parsed patch when applicable. A different file needs its
own patch. Failed, expired and pending reads carry no reusable content.
Leaving the native comparison cancels unfinished reads and stops automatic
follow-up of a pending capture. A synchronous remount such as a language
change keeps the read. A completed selection can still serve its Turn card
and explicit reopen after the pane closes.
When a focused control disappears, focus follows the loading status and
returns to the file picker when results arrive. The close control remains
reachable through refreshes.
An empty comparison describes the captured changes in that interval.

Large text comparisons can be browsed a page at a time, including a jump to
any page. Each page retains the original hunk header, line order and text.
The streaming parser assigns source and destination line numbers once,
including the positions consumed by truncated lines. Unified and split
views read the selected page's lines directly. Paging and switching views
do not renumber the hunk or fetch the file again.
Widening an open drawer keeps its displayed page and keyboard focus.

Multi-tab live terminals address `session/terminal-shells/1/read`,
`session/terminal/5/mutation`, `session/terminal-input/2/mutation`, and
`session/terminal-output/6/stream` under the [Session API](../../../crates/rsi/session-api/README.md).
Input uses the Session API's raw binary format, one write at a time per
terminal. Only an acknowledged prefix advances the cursor. Reconnecting
follows the current output cursor and leaves uncertain input unsent.
The mux requests the [binary page format](../../../crates/rsi/session-api/README.md)
and feeds the attachment directly to the [VT100 screen](renderers.md).
A terminal updates only its own title and palette from the optional
appearance snapshot. An explicit rename takes precedence over a shell title.
A metadata-only event consumes no terminal byte cursor.
The controller keeps the keyboard target as a reference to an attached
shell. Switching focus between panes does not publish a workbench update.
A keyed operation still addresses its own attachment.
Only the attachment holding the matching controller epoch answers live
cursor position queries. It uses the shell's own serialized input path,
including when another tab is selected. A page waits for its batched
reply before returning stream credit. Read-only and reset pages produce
no writes. A change of controller invalidates queued replies.
The Start shell chooser reads `session/workspace-shells/1/read` for the
selected Workspace before a Session exists. It never creates or selects a
Session. A selected Session supplies its own shell choices from the
terminal catalog. Closing a chooser releases its pending Workspace read.
Opening a terminal from a workspace draft shares the draft's pending
Session creation with the composer. Preserve its text, attachments,
references and preset on promotion. Changing selection during creation
abandons that terminal request. The first open uses one catalog read for
shell choices and live bindings.
The terminal renderer loads on demand. Creating or attaching a shell
requires a loaded renderer and the same Session that requested it.
A load failure gives reload guidance without acquiring an attachment.
Concurrent requests to open the initial shell share the creation request.
Explicit new tabs receive independent creation keys.
Existing bindings attach by Host terminal ID and follow their new snapshot
and cursor. A failed catalog read or attach never implies an empty Session.
Leaving a Session detaches the renderer and releases observation. Returning
to an in-memory layout mounts its visible terminals from one shared catalog
read. A failed read offers **Reconnect**. Restoration can attach existing
shells but cannot create one or take control. Closing a shell retires its
creation key. Terminal identities, controller epochs,
input and output stay out of browser storage.
When a document leaves without entering the back/forward cache, it sends
detach for each live attachment while the connection is still available.
An interrupted transport can still lose that request. The [PTY owner](../../../crates/rsi-pty/README.md)
handles abandoned followers. A temporary disconnect retains the current
screen and cursor for reconnection.
One VT100 screen owns the grid, styles and cursor of each attached tab.
A [terminal output page](../../../crates/rsi-pty/protocol/README.md)
supplies the grid for its bytes. Resizing an existing terminal preserves
its stream epoch and retained rows. A fresh snapshot replaces the grid
only on attachment or recovery from expired output. Older queued pages
still render at their own dimensions. The controller uses attachment,
takeover and resize receipts to decide whether another resize is needed.
Only adjacent unsent sizes can coalesce. A write or transfer preserves
the preceding size, and dragging back while a resize is in flight still
applies the final requested grid. A refused resize leaves the last confirmed
grid in place unless a newer request is pending.
Output invalidates only the viewport for that terminal key. Selecting or
splitting a tab reuses its screen. An open terminal receives its own Dockkit
identity. A displayed published Session opts into Agent terminal notices on
its existing Session surface. It attaches unseen keys without creating a
shell, discovering shell options or granting input. A failed attachment can
be retried by opening the catalog. Only changes to tab metadata update the workbench model.
Close uses the Host's idempotent creation key. A failed or missing
receipt keeps the original attachment and reports the error. A late
reply cannot remove a new attachment for the same key.

The workbench publishes the selected Session and its execution coordinates
in one update, including first submission before history loads. Workspace
membership uses a separate registration ID. A Session's execution location
and path come from its Header or the matching Session projection. The
creation directory is only a label. Changing selection discards the previous
Session's coordinates. Delayed replies cannot redirect actions in another
Session. File and review actions use these same coordinates.

The workspace picker requests `directory-picker/list/2/read` only for
navigation. Its two displayed listings belong to one location and one
dialog. The selected folder is the physical path returned by the Host.
Creating one folder sends `directory-picker/create/2/mutation` for the
current location, physical parent and single name. On an uncertain result
show the Host error and let the user reread the parent. Never replay
creation automatically. A dismissed form cannot adopt a late result.

`Open in` is local only. Selecting a Session does not enumerate applications.
The first local menu, Open locally shortcut or visible file control starts
one shared `directory/open-targets/2/read`. Menus remain usable during
discovery. An available submenu appears without changing keyboard focus.
When the Host reports that a selected app is unavailable, reread this
catalog once for all open controls. Identify the failed choice so a user
can check the current selection before retrying. Keep the preference and let
the next explicit gesture select an available app. Neither a launch
failure nor an uncertain outcome retries the handoff.
Only the launch mutation carries a path. Opening a file menu never probes
a path on the Host. The first Settings dialog checks `settings-document/1/read` without
enumerating apps. Both reads are shared within the workbench. These reads
and the `open-app/1`, `reveal/1` and `open-settings/1` mutations
share [Directory Picker v11](../../../crates/rsi/directory-picker-api/README.md).
A Settings handoff sends null, never a client path, and shares the pending
desktop action with workspace launches. It does not change the saved launcher.
Workspace file browsing, mutations (`files/{create,write,rename,delete}/2/mutation`),
and live change streams (`files/watch/2/stream`) address `rsi-session-files`.
Visible user messages group path candidates
in a `files/presence/1` read under the same Session's workspace authority.
Files name search sends its workspace filters with `files/complete-reference/2`.
The composer omits those filters. See the [query contract](../../../crates/rsi/session-files/README.md) for visibility and ranking.
Each Files pane binds its requests and subscriptions to the Session it
mounted with. Each operation returns its receipt or rejects with the original
failure. The pane presents that result locally, without an error handoff
through shared conversation state. File content is encoded directly from
the byte array for upload. The client
checks the returned Session and operation-specific file identities against
the submitted change. A lost or mismatched receipt leaves the outcome unknown
without an automatic retry. Each create, rename or delete prompt owns the
submitted path and accepts one pending request. Closing or replacing the
prompt releases its controls. An accepted mutation may still settle and
invalidate the affected directory. Its result cannot dismiss a newer
prompt or overwrite the newer prompt's status. An unknown outcome ends
the prompt and requests a fresh listing of affected directories.
Live `files/watch/2/stream`
subscriptions return workspace-relative text paths. The tree, file body and preview
use exact byte-path locators. Image selections in Files use the workspace-relative
image read with the same content and size checks as transcript images. Rename, creation, deletion and native opening use
the decoded UTF-8 path. Files with non-UTF-8 names retain byte-based browsing and
preview. Actions whose native operation requires a text path are unavailable for
such a selection. Each expanded directory and cached or active preview observes
its own entry. Changes and `rescan_required` invalidate just that observation.
Opening a file from an existing navigator starts its read during the
selection event. Start `files/read-lines/1` or `files/read-bytes/1` alongside
the new entry observation. Compare the read version with `Ready`. On mismatch
repeat the read at most twice. Use the latest body when its version
matches the opening stamp or two consecutive reads return the same
non-null version. If the file keeps changing, show the last successful
body and a localized notice, leave it out of the cache and wait for changes.
Subsequent invalidations never reuse the opening stamp.
Show a missing-file failure immediately and keep the tab's entry
observation. If pending readiness then reports the file exists, apply the
same invalidation as for recreation. A missing entry at readiness needs no
retry. Listings and images wait for readiness. Unwatchable and unavailable
paths support direct reads. When a file stream ends, the pane drops its cached
bytes immediately, including bytes held by the viewer. The displayed
document stays visible. A later selection, drag or download cannot reuse
that snapshot. Losing an observation alone never starts a retry loop.
An invalidation during a directory read schedules one
follow-up. Collapsing or unmounting a directory releases its subtree.
Reconnecting the same Session restores ended observations and refreshes
the affected views. Closing the panel or switching Session stops all reads
and streams and retires its controls. Queued events from the old navigator
cannot launch a local app, restart a search or recreate directory watches.

For local documents the pane resolves relative asset paths against the
selected file's directory. Use the Session's confined workspace reads.
Ignore malformed escapes, absolute paths, URL schemes and attempts to
leave the workspace. Markdown Source reads no images and needs no parse
of the article. Only Rendered activates the pane's resolver for that
revision. Resolve images from the rendered Markdown tree using the
workspace image reader. Changing to Source, replacing the revision or
retiring the viewer cancels pending image reads. Reuse completed images
only within that document. Direct HTML dependencies are limited to local stylesheets and
classic JavaScript sources. Check the relation, script type and matching
file extension before deduplicating references. An ineligible element
cannot suppress a later valid one. A base URL disables collection.
Static Safe needs no dependency tree or linked file reads. Without an
attribute assignment delimiter, only the isolated viewer decodes the HTML.
The pane keeps the revision's text and gives the opaque renderer one activation
port only if the source from the first possible `script` or `link` tag
could contain a `script[src]` or `link[href]`.
Selecting Preview or Source activates discovery and reads once. The pane
identifies eligible targets in an inert template from that original source.
No message data contributes a path. Replacing the document cancels pending
reads and retires the port. Neither nested child receives it. Each document
can reference 64 distinct local assets, with a 32 MiB combined limit and
at most 4 MiB per text asset. Resolve duplicate paths once. For HTML send
the bytes and all aliases for each path together. Transfer the backing
buffer when the read owns it. The combined limit covers the document and
the raw assets sent to the renderer, including any it cannot decode.
A missing asset leaves the document usable. Do not cache a bundle against
a watch of only its main file.

A line target is presentation state on the selected file, never part of
its identity or read. A new target while the file is loading replaces the
pending target. Consume it once on delivery. The loaded viewer reveals
another line in place without rebuilding the tab strip or reassigning
pane labels. A watched revision of inline source keeps the current wrap
setting and scroll offsets, clamped to the revised content. Keep that
position only within the mounted file pane. Restore keyboard focus to
source only if the reader held it and no other control took it during
the refresh. A new line request takes precedence. An HTML revision
defaults to Static Safe and never resumes script execution. If a watched
replacement removes the focused HTML content, put focus on the active
mode. If the frame must be hidden for loading or an error, move focus
back to the file toolbar. Prefer the navigator toggle and use File
actions if the browser has already selected that toggle without
focusing it. Show a visible focus indicator at both destinations.
Leave focus elsewhere untouched.
Find runs directly inside the active viewer container (or inside the opaque
sandboxed frame when previewing HTML).

Browser downloads use a [pinned Session file URL](../../../crates/rsi-api/http/README.md).
Save As shares the browser picker with Session export and streams the response
to the selected writable. Picker cancellation reads nothing. A failed or
interrupted response aborts the destination. Desktop handles both actions
and outbound native drags via its [file bridge](../../../crates/rsi/desktop-bridge/README.md).
The pane requests a clipboard write during activation,
supplying a promised PNG. It reads uncached images through the workspace
image endpoint with its byte, pixel and type checks. Existing PNG data
passes through. Other supported raster images are decoded and converted
only for copying. A lost pane cancels outstanding reads and releases
temporary resources.

Cross-pane file and session drags share one active gesture. A sidebar
session drop uses the same opaque transfer token and invokes capture
only on the target composer. It cannot capture the active Session,
drafts, archived sessions or an already staged source. For `file-drag`,
the original workspace binding is required. Only the matching opaque
token dropped on the composer in the source Session inserts a workspace
mention. The Session and path stay in the workbench. A watched file
with bytes retained by its own document tab may also supply a `DownloadURL`
with its export name and original bytes.
Dragging starts no read. A new drag, drop, cancellation, Session switch,
pane disposal or `pagehide` retires the gesture and its temporary URL.

A picker, paste or external drop adds its ordered files to the owning draft
in one update. Files in one selection share the same Host and device
lookup. Each file keeps its own progress, receipt, retry and cancellation.
All views in the document share the [per-device upload limit](../../../crates/rsi-api/http/README.md).
When all slots are in use, later transfers wait in queue order.
Removing a file or disposing the workbench prevents a new transfer even
if the Host identity lookup or slot handoff has just completed. A second
document can still compete for the same slots. Report a capacity failure
and let the user retry.
A file over the 32 MiB publication limit gets a removable refusal in pick
order before identity lookup or transfer. The draft retains no bytes for
this refusal.
Browser file publication sends the original Blob via same-origin
XMLHttpRequest. Browser progress updates only the active upload control.
Unmounting the composer releases its progress callbacks. Reopening a draft
shows the last reported byte count without starting another transfer.
Completion and failure update the owning draft even after a Session switch.
Cancelling an upload does not retract a Host publication that already completed.

The right-dock Browser validates [saved addresses](persistence.md) when
enabled. Each saved page waits for **Restore** or **Reload** before framing
its target. Opening a new tab always starts with an empty address.
The inspector tab host owns its browser and any address or focus request
during loading. Finishing the load cannot take focus from a newer
selection or send it to a hidden tab. Closing, replacing, or unmounting
the tab cancels delivery to that pane. If the view cannot
load, the tab shows localized reload guidance.
A language change updates a mounted Browser’s controls, warnings and
restore prompt in place. Keep its guest, unsent address, page history
and sandbox choice. A language change neither navigates nor writes an
address checkpoint. Once a page opens, the tab releases the start or
restore prompt.
A Web tab keeps its bounded address history in memory. Reuse a settled frame
unless the sandbox changes or the requested address includes a fragment.
Fragment navigation in a live frame can skip both the load event and the
document refresh on Reload. A fresh frame also separates a pending request
from its replacement so late events cannot settle the new load. A URL change
with the same tab title updates the checkpoint without re-laying out the dock.
Desktop creates a [native guest](../../desktop/README.md) on the first
navigation. The [bridge](../../../crates/rsi/desktop-bridge/README.md) receives
placement and shortcut settings then, on changes and on an explicit retry
after failure. Later addresses reuse the configured guest. If a native
navigation fails, withdraw the guest until navigation succeeds. The
previous page must not remain interactive under a failed address.
Keep Reload available with localized retry guidance. If the withdrawn
viewport had focus, place it on Reload. Preserve focus elsewhere.
Withdraw a guest before hiding its tab. Stop tracking its placement
until the tab is visible again. A replacement guest waits for the
outgoing withdrawal or close so it can use the vacated slot. The
other visible pane keeps its guest. A dock move, dialog or popover
also withdraws a guest temporarily. Revealing a tab or removing an
overlay directly restores the guest if its viewport is clear.
Ordinary disclosure toggles do not request a guest layout. At most two
child views can remain live. Each one is bound to the current workspace. A native
popup suggestion must still belong to a visible guest before it can open
another tab. Web cannot inspect a cross-origin redirect chain. The Host
refuses embedding through its framing policy. Closing the panel,
changing workspaces or leaving the document releases native guests.
Address checkpoints grant no access to the previous workspace's data.

The Team switch follows the current command revision. A revision change
alone leaves its labels, switch and model button intact. An unrelated
command leaves the Shared tasks panel in place when the totals and ordered
[task revisions and dependency flags](../../../crates/rsi-agent/team/README.md)
are unchanged. The activity panel requests [descriptions](../../../crates/rsi/session-api/README.md)
only for inspected Shared tasks. It batches up to 16 task revisions per
`session/team-tasks/2` request and fetches any suffix omitted from a bounded
page. Each answer belongs to the attached Session, task ID and revision.
Closing the row or panel, changing Sessions, hiding the board or replacing
that revision retires the read and its text. Unrelated activity does not
reload details. A failed read offers a retry.

Leaving Chat releases any pending activity inspection, Shared task
details and panel-only job output. A separate visible Tasks tab keeps
its own output. Returning to a docked panel restores the current Jobs
list without opening a stream. A view switch alone reuses the completed
activity inspection. If a Turn completed while hidden or the inspection
was interrupted, read the current roster once when the panel returns.
A roster without descendants supplies only the parent Turn state. It clears
any earlier agent rows and leaves unchanged task labels and folds alone.

## Independent conversation views

Each mounted conversation has a `SessionViewController` bound to one
`targetSessionId`. It owns the transcript, pending tools, live decoder,
Fact and Control cursors, command predecessor, interactions, usage and
in-flight reads for that view. Its draft owns its media queue, upload
destination, per-message model and retry identity. All views share the
document transport and Host capabilities. Only the primary view drives
navigation, workspace plugins, live surfaces and workspace review. Switching
the primary target never redirects, cancels or adopts an open side reply.
Closing a view tears down its reads, subscriptions and queued paint. An
unsent side draft stays with its target in memory.

Opening a descendant from the activity panel can use its inspected subtree
entry. Opening a saved descendant, refreshing or reconnecting repeats the
subtree check against the original parent. A dragged root must be a root
in its own history reply. Neither a saved key nor a label grants access.
[Session access and membership](../../../crates/rsi/session-api/README.md)
are always enforced by the Host. Reads, live replies and uploads must belong
to the view's target. Continuation is available only to roots and activation
children. Stop in an embedded view addresses the observed Turn ID and uses
the same Host owner indication as the main Stop. Restoring a root from a
side pane leaves the primary selection and both drafts intact.

An interaction stream is attached to a target but can include approvals
owned by descendants. Keep the owning Session ID and approval ID together
through display, hold, decision and removal. Remembered rules use the
owner's command predecessor. Questions belong to the attached root,
including a root open in a side pane. A stale answer can settle its original
request but cannot clear a replacement card or update another view.

## Sidebar preference

The browser keeps a non-default expanded navigation width in
`rsi.sidebar.width` as an integer number of CSS pixels within the
[divider range](presentation.md). Ignore invalid values. If local storage
is unavailable, resizing still works for the current window.

A sidebar fork resolves the latest terminal turn from its own row. Only the
selected Session can use the observed tail. Other rows read their own history
without attaching streams, loading inherited messages or changing selection.
A later navigation cancels the handoff. The Host validates the parent and
workspace when creating the draft.

## Shared reading positions

The conversation host owns the scroll element marked `data-conversation-scroll`.
Chat, its virtual rows, quote selection and Trajectory use this element for
position and viewport geometry. The tabpanel holds content only. A shared
resize observer compares the transcript, composer and scrollport block sizes.
Read the current landing before applying new reading width and Session
panel styles. For both fully mounted and virtualized Chat, follow growth of a mounted
reply after layout while the reader stays at the end. A pending scroll
event from the last landing must not cancel following when more text
arrives. If the reader moves away before that event, respect their
[reading position](presentation.md) even when more text arrives in the
same frame. When only text or reasoning on existing live Chat rows
changes, update those rows in place, including data for offscreen rows.
This requires no synchronous scroll measurement. Trajectory updates a
live assistant record in place while its identity and search membership
stay the same. Loading earlier history preserves the open live record
and its focus. Keep its preview current while the disclosure is closed.
Render the latest text and reasoning on reopening. Update a visible
reasoning block only when its source changes. Follow an open reply after
layout. A fully mounted table can read its original end once for
a burst. Virtual rows already observe their own sizes. Explicit session landings,
history anchors and virtual window changes still position the requested rows.
Each new landing, including a virtual row insertion, replaces the previous
one before the next text or settlement update. When pinning
would leave less than one 44-pixel target visible above it, the composer
scrolls in normal flow without reserving a sticky inset. Detached views and hidden sessions
cannot mark a position as read.

One connected workbench follows the [Host attention page](../../../crates/rsi/navigation-api/README.md)
with `attention/follow` and a JSON null request. The initial frame and every
replacement belong to the connected Host. Only that page supplies reminders
and busy indicators. A truncated page cannot prove an omitted row is idle.
Keep the page in memory and abort its subscription on successful sign out,
connection loss, page exit or disposal. The server ends it with the socket.
Reconnect starts a fresh observation.

Send `attention/mark` with exactly `{action, host_epoch, position}`.
A position retains the conversation kind and ID and its decimal epoch and
sequence. Explicit `unread` sets the shared manual reminder without moving
the read position. An idle native row without a completion in the page can
use epoch and sequence zero for this action. Explicit `read` clears the
manual reminder through the displayed position. Automatic `acknowledge`
advances only through a completion included in the rendered transcript and
preserves the manual reminder. Check for an unseen completion on the next
rendering frame of the focused document. Recheck the displayed Session,
position and [visibility conditions](presentation.md) in that frame.

The Host rejects stale generations, replaced sources and future positions.
A lost mutation reply or an acknowledgement for a different conversation,
epoch or earlier position is an unknown outcome. Do not replay it. Reconcile
from the live page or a fresh `attention/read` without applying speculative
state. A mark receipt identifies a position and cannot replace the page.
Restoring the same conversation on reconnect preserves an undismissed
mutation warning.

## Local diagnostics

Each workbench connection starts with diagnostics off. While enabled, the
client keeps the last 100 WebSocket connection changes, rejected calls and
stream failures in memory. Each entry has only the local timestamp and a
fixed event category. Addresses, request and session identifiers, payloads,
error details and credentials are never part of this log. There is no upload
or storage write. Disabling diagnostics, closing the workbench or reloading
discards the entries. Reconnecting the same client keeps the log.

## MCP server files

The owner starts a Host-side [connector scan](../../../crates/rsi/configuration-api/README.md#connector-management)
from Import servers. The browser holds the returned candidate list in memory
for review. Leaving the dialog discards the list. Import saves only the selected
rows at the observed version. A connection probe is an explicit, separate action.
The editor never persists local drafts, credentials or scan results. A dropped
save reply triggers a read of the current settings and status before another edit.
Use that revision with an open editor only if the registration, caller access
and saved server definition still match. The list controls the enable flag
independently. Retiring a definition also cancels its probe and account actions.

## Settings writes

The Web Settings editors use the
[Settings API](../../../crates/rsi-settings/api/README.md) for field
assignments, resets and complete sections. Confirm a write only when the
reply carries the submitted registration identity, the next exact revision
and a resolved object for the edited section. A missing or mismatched
receipt leaves the outcome unknown. Reconcile by reading the current
settings before another edit. Never replay a mutation to check its outcome.

Agent defaults follow the current Settings registration. Within that
registration only newer revisions can advance the displayed state.
A late read or a confirmed write from a retired registration cannot
replace the defaults of its successor.

## Auxiliary models

Auxiliary model pages share the configured model catalog and its descriptions
with the composer. Each page reads `rsi.auxiliary-models` once on mount. It
uses the overridden fields from that description to replace the sparse section
under the corresponding scope and revision. Removing the final override clears
the section. No preference write is needed for a preview, a missing model or
a menu opened without an edit. The Host owns the [routing and sharing rules](../../../crates/rsi/auxiliary-models/README.md).

## DeepSeek chat archives

[General settings](presentation.md) exposes chat import to the current
Host owner. The import dialog contains file drops so they do not reach
the composer. Selecting a ZIP requests the [Session API](../../../crates/rsi/session-api/README.md)
limits once for the mounted row. Replacements share the pending read or its
successful result. Closing the dialog cancels a pending read and drops
the file. Losing ownership releases the selection and stops further
imports. Each mutation still checks ownership at the Host. On confirmation
a dedicated, same-origin worker reads the selected ZIP (up to 5 GiB) by range. The ZIP directory and
each uncompressed entry must fit 256 MiB. Duplicate entry names, unreadable
metadata and formats other than export version 3 stop the import. Only
manifest, chat index and indexed conversation JSON enter conversion.

Use the first index row per ID. Prefer the most recent update, then creation,
then ascending ID. Follow parents from the current message or the greatest
message ID. Pair each question with its immediately following assistant message.
Omit withdrawn pairs, ignore orphan replies and keep unrecognized fragments
out of the transcript. Display attachment names and sizes and source links as
text. Keep finished answer text separate from reasoning. Preserve the disposition
of unfinished, empty and template answers without admitting them to model context.
Clamp exchange times in order and shorten the title on a UTF-8 boundary.

The worker serializes a single normalized conversation into an immutable
`application/json` Blob, checks its actual size against the advertised
request ceiling and submits it through HTTP to avoid the smaller WebSocket
frame limit. The HTTP client preserves that JSON media type without reading
or re-encoding the Blob. Byte arrays and untyped Blobs use binary transport.
The worker proceeds on acknowledgment, substituting older conversations for
malformed or missing ones until the Host limit or end of index. Stop on lost
authority, missing workspace, unknown outcome or incomplete enrollment. Do
not retry an uncertain write. Stopping prevents the next submission and lets
an in-flight write settle. Refresh recent Sessions once after the run.

## Remote device settings

While Remote connection is open, one authenticated [pairing observation](../../../crates/rsi-api/device-api/README.md#owner-approved-browsers)
owns the live view. The browser advances the visible invitation countdown
locally from the supplied remaining duration. Only the Host admits claims
and decides expiry. Keep the subscription through ordinary updates.
A failed stream retires its controls. A refresh or reopening subscribes
once for current state without replaying a write. Closing the section
releases the subscription. A copy started by the owner can finish after
closing Settings. The workbench keeps its dismissible outcome visible across
that close, with no invitation data or extra subscription. The owner can
select the link manually when clipboard access fails. The panel warns about
sharing an invitation and about HTTP on non-loopback addresses.

### Sidebar history search

Navigation titles come from the current in-memory directory and authorized
metadata reads. [Message search](../../../crates/rsi/history-api/README.md)
retains one subscription while its query is current. Edits, selecting a result
and closing the sidebar cancel the subscription. Later callbacks for an older
query are discarded. A revoked stream clears the affected results. Neither
queries nor highlights are persisted by the document.

Conversation rows read their clock mark from the authorized navigation
entry. Hovering or focusing a row never starts a task catalog scan. The
reminders workspace applies observed task changes to loaded rows and
reconciles tool-created tasks on the ordinary Session update. Combine
and order task references when a catalog changes. Use that same order
for filtering, row times and clock marks without copying instruction bodies
or resorting for each keystroke. Both updates
follow the Host's clock order. The earliest eligible delivery wins, including
its delivery interval. At equal deadlines the Session's own task takes
precedence over one reusing the Session from a Workspace. A task link includes
its owning conversation identity for Session-local request IDs.

The in-memory editor registry belongs to one workbench controller. It keys
documents by execution target, workspace and normalized path. At most eight
dirty buffers and eight editing watches survive tab disposal. Clean unmounted
documents give way first at 64 MiB of retained data, then undo histories on
other clean editors. A mounted editor keeps its text. Undo history trims oldest
patches at 8 MiB per document. Oversized edits can clear history. No document
or composer expansion state is written to browser storage. Saves use the
version from the same complete file read as the original bytes. A save
keeps its dirty slot until it settles, even if Undo restores the previous
disk revision. Only the saved revision becomes clean. A retired owner
can no longer write.

A pending deletion hides the selected row. Resolve a lost reply through status with the original operation and Session. Restore a still-live row on NotAdmitted or ConfirmedRefusal. Retirement in another window invalidates the same Session.
