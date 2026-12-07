# Web document runtime

`npm ci --ignore-scripts --prefix apps/web` installs the pinned release bundler.
The release document loads one minified JavaScript shell and one stylesheet.
Source Map v3 files accompany both assets. The development profile exposes
individual source modules for browser inspection.

`node apps/web/build.mjs ABSOLUTE_EMPTY_DIRECTORY [--dev]` builds an independent
zero-WASM static Web bundle: the launcher document (`index.html`, `app.js`,
`logo.svg`) admitted via `check_bundle --application-document` (`rsi-build.json`),
alongside the repository-owned workbench bundle compiled from `apps/web/src/`
into `document/` (and packaged as the `workbench` `web_assets` export in
`build.mjs web`). It does not build a native core, spawn a Dedicated Worker, or
require `wasm-bindgen`. The package manifest declares the exact Host wire
versions addressed by the launcher and shipped workbench. Installed products
check these versions during package admission. The launcher embeds the
[Desktop bridge](../../../crates/rsi/desktop-bridge/README.md) v9 descriptor
from its owning wire declaration.

The workbench bundles the Montserrat font license and third-party notices.
Both notices are available as plain text beside the document assets.

At launch, `app.js` strips any one-use `#rsi-launch=` fragment from the URL via
`history.replaceState` and exchanges it on `POST /api/v2/browser-bootstrap` with
`x-rsi-csrf: 1` to establish the same-origin HttpOnly device session cookie,
navigating via `location.replace` to `/document/`. If a local launch ticket is
expired or already redeemed, the launcher presents actionable guidance to obtain
a fresh link with `rsi web` or continue with an existing session. On HTTPS
the launcher checks the device cookie directly with `HEAD /document/` or
accepts a device registration receipt via `POST /api/v2/login`. Local launch
tickets are exchanged only on the HTTP loopback listener. A configured
development HTTP listener without ticket bootstrap also accepts device receipts.

Sign Out returns to the launcher after the listener confirms logout. A failed
request leaves the workbench and its drafts open and lets the user retry.

Inside `/document/`, the workbench connects directly to
[Serve](../../serve/README.md) over native `/api/v2/*` HTTP operations and
multiplexed binary WebSocket frames (`/api/v2/mux`). HTTP calls refresh
`x-rsi-host-epoch` and retry once only on pre-admission `409 epoch_stale`,
surfacing `500 outcome_unknown` without replaying mutations. Binary `/api/v2/mux`
subscriptions execute synchronous handlers inline and defer `GrantCredit`
replenishment until their asynchronous sinks finish each four-item batch.
Receiving a terminal frame stops credit grants while previously received
items finish in order.

The HTTP transport supplies serialized JSON directly to Fetch. For a caller
that supplies encoded bytes, it snapshots the selected byte range once so a
pre-admission epoch retry sends the original request.

Live model pages and settled prefixes share the [compact event format](../../../crates/rsi-agent/session-protocol/README.md).
The renderer appends UTF-8 text, reasoning and tool arguments to their indexed
blocks directly. Chat reads text and reasoning in block-index order for both
live updates and settled history. The decoder admits each live page against
the declared encoded prefix size and uses that same length to check the final
page. Live snapshots own their blocks. A settled
history read consumes its decoded blocks once. Settled Base64 chunks use the
browser's byte-array decoder where available. All carriers require canonical
padding and reject whitespace and nonzero unused bits. Tag zero carries other events as JSON. The renderer accepts
minimal unsigned varints within JavaScript's exact integer range.

The mux retires an export subscription on completion, disconnect or handler
failure. The export consumer owns cleanup of its file sink or native reservation.
Aborting a pending mux call cancels that call. Settlement releases its abort
listener, including when the caller keeps its signal for subsequent reads.
Desktop lifecycle and clipboard operations use the top-document bridge injected
by the carrier.

Session exports (`session/export/2`) check the source, contiguous UTF-8 byte
offsets, final length and EOF before closing the sink or releasing a download.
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
[Desktop adapter](../../desktop/README.md) forwards frames through
`rsi.desktop.bridge` v9 (`export_open`, `export_write`, `export_finish`,
`export_cancel` scoped to each request's acquired token) and coordinates
native close attempts. The document acknowledges an attempt after its close
hooks settle. A failing hook vetoes that attempt and leaves the window open
for a subsequent user request.

Chat and Trajectory display the selected fork prefix before local messages, with one inherited-history divider. Opening a fork reads its latest page. Earlier messages load on request. Parent entries support copying and retain their source identity.

The workbench uses the navigation owner's archive capability for sidebar actions
and the archive shortcut. The first request names a Session. If work is running,
the operator can review what would stop and confirm that same Session. Archiving
the selected conversation returns to its workspace. Archived conversations are
available in history search, where an authorized operator can restore them.

A published conversation's sidebar row supports pinning and unpinning by mouse,
keyboard or touch. A pinned row keeps its pin control visible. The navigation
owner supplies the pin order and preserves both custom and first-prompt titles.

The Review pane opens the most recently accepted comparison in the active
conversation. A pending capture shows its status until the user refreshes.
The changed-file picker and its page controls retain the selected comparison.
Opening a file from a session action resolves the current comparison, including
when that file also appeared in an earlier one.
When the focused page control disappears, focus returns to the picker.
An empty comparison describes the captured changes in that interval.

Large text comparisons can be browsed a page at a time, including a jump to
any page. Each page retains the original hunk header, line order and text.
Changing the displayed lines of an already loaded file is local to the pane.
Widening an open drawer keeps its displayed page and keyboard focus.
