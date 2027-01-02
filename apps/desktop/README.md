# rsi-desktop

Desktop is an optional executable package. `rsi desktop` starts or attaches to
the selected product Host, pins the installed executable and launches it in the
caller’s display environment. Desktop bounds its Tokio multi-thread runtime to
at most two worker threads, and does not compose a Service, open an Agent
Store, run a native GUI model, or locate a companion executable. After
configuring the Linux workbench, Desktop schedules one [startup memory
release](../../crates/rsi/service-host/README.md) on the existing GTK idle
queue. Desktop does not poll process memory or CPU usage while idle.

With an explicit frontend source recipe, the invoking Application owns Vite and
its backend connection. It passes the admitted launch URL through one bounded
private stdin frame within thirty seconds, then retains that pipe as a lifetime lease. The managed
Desktop package validates this handoff before creating the main window and
uses the same exact-Origin native bridge checks. Ordinary installed Desktop
owns its own Host listener connection. A single lifecycle task watches for
interrupts and, only when Desktop owns that connection, its end. The task
waits for the close decision and drains native work before requesting exit.

The executable receives resolved `--config-home`, `--data-home`, `--state-home`,
`--cache-home` and `--tmp-home` directories from its launcher. `--assets` optionally selects an
explicit local Web bundle; otherwise the Host resolves the installed `web`
export. Direct invocation requires all five absolute roots and an existing
Host. The Host validates its native peer and Web control descriptor, then owns a
loopback listener for the lifetime of this Desktop connection. Closing the
application releases that listener and leaves the shared Host running.
Host stop, restart and core update report interrupted work through the
[active-work summary](../../crates/rsi/host-control/README.md). Closing only the
Desktop window requires no Host inspection.
A repeated launch through the same home and Host epoch restores and
focuses the first window over its [control connection](../../crates/rsi/web-control/README.md).
This also handles `rsi://open` and `rsi://open/`. No URI carries arguments,
paths, actions or authentication material. The supervised frontend keeps
its separate launch lease.
An installed executable also retains its own package lease. Its launcher's
control input closes when that Application attachment retires or disappears;
Desktop then uses the same document close path as a window close.

The window loads the static Web workbench bundle using a one-use launch
ticket and connects directly to the Host's native Serve gateway. Only a
launch that opens a window prepares its WebView profile beneath the
selected state home. On Unix the profile must be a directory owned by
the current user. Desktop rejects a symbolic link at the profile path,
creates a missing directory privately and repairs existing permissions
only when they differ from 0700.
The Host's [Desktop listener contract](../serve/README.md#resident-product-listeners)
preserves its Origin across restarts so that saved [shortcuts](../web/docs/persistence.md)
remain accessible. Unsubmitted composer input belongs to the current document.
Windows requires the Microsoft Edge WebView2 Runtime. Linux uses WebKitGTK 4.1
(2.42 or later) and enables origin-private file storage and writable streams on
the workbench WebView. WebKit uses its document viewer cache model for
the local workbench while retaining origin-private files in the WebView
profile, and disables GPU/DMA-BUF compositing layers (`HardwareAccelerationPolicy::Never`)
in favor of direct 2D rendering so software OpenGL shader compilers remain
unloaded. The Linux workbench enables inline preedit in WebKit's input
method context. The input method owns candidate selection and cancellation.
The focused editor displays the pending text without submitting a turn.
The headless core does not depend on either runtime.

The [Desktop bridge](../../crates/rsi/desktop-bridge/README.md) is independent of
the application transport. Tauri grants its single product command
to the main WebView at the attachment's loopback Origin. Workbench
navigation stays on that Origin and excludes URLs with credentials.
The top document receives `__RSI_DESKTOP_INVOKE__` in a private closure.
Rust checks the `main` WebView label, current root URL, 256-bit random
token and declared interface at every call. Tauri's global API is disabled.

Desktop keeps the running package's lease until shutdown, including when
an owner changes the selected generation through the
[package market](../../crates/rsi/configuration-api/README.md).
The [update channel](../web/docs/presentation.md#desktop-update-channel)
chooses among configured and saved signed repositories. Installation
uses the existing reviewed Host operation. A completed replacement takes
effect on the next Desktop launch. A direct build reports its own version
and remains under manual installation.

Browser tabs use dedicated WebKitGTK or WebView2 guest views with no Desktop
bridge. A window can keep at most two native guest views. A guest needs a
workspace identity. Its storage partition is keyed by that identity and
shared only with peers in that workspace. Closing the panel destroys the
view. The Web address parser and native policy apply the same rules to
initial URLs, guest navigations, redirects and popup suggestions. Admit
only HTTP(S) addresses without user information. The address field accepts
international hostnames, paths, queries and fragments. Limit trimmed input
to 16,384 UTF-16 code units before URL parsing and reject control characters.
The URL parser converts the hostname to ASCII and percent-encodes Unicode
text. The resulting address, including scheme, query and fragment, must
fit in 16 KiB of ASCII. The native guest boundary receives and checks only
this ASCII form and limits both input and serialized URL to 16 KiB.
Reject the Host origin, its loopback aliases, unspecified addresses and
link-local addresses. Loopback is reserved for explicit fixture destinations
on distinct non-Host ports. Popups never create engine-owned windows.
An accepted popup can only request a new tab in the same workspace.
The [browser presentation](../web/docs/presentation.md) belongs to the
workbench. Dialogs and menus hide the child without navigating it.
When the guest holds native keyboard focus, hiding or closing it returns
focus immediately to the workbench WebView. Layout updates for an
unfocused guest leave keyboard focus in place.
Both WebKitGTK and WebView2 report page edits to the address and history
without a document load, including fragments and new entries at an unchanged
URL. A superseded request must not replace the new address or show an error.
On WebView2, stopping a pending navigation leaves the active document
visible. A cancellation from the page itself is not a load failure.
When a permitted page fails to load, keep its address as the Reload target
even if the engine has returned to the previous document.
On Linux each guest viewport shares the window's content overlay with
the workbench. The page must reflow to its viewport as the pane shrinks
or expands, including in a split. Resizing leaves the document loaded
and a fixed floating viewport keeps its size as the window changes.
The workbench WebView must remain exactly two widget levels below the
GTK window for Tauri's borderless pointer and touch resizing.
WebKitGTK compiles the Host traffic blocklist once for a live workspace
profile, even when the first guest is evicted while a replacement
inherits the profile. Each guest receives its own content manager with
that immutable filter before first navigation. The temporary filter
store lasts only through compilation.
On Windows each guest has its own native child window above the
workbench. That window owns only the visible viewport and accepts pointer
input there. It stays hidden until layout, hides with the tab and is
destroyed after its controller closes.
Open tabs in one workspace share a private browsing context. Closing
its last tab releases that context. No cookies or browser profile from
the workbench are used. Permission prompts, downloads and popup windows
are disabled. The system browser opens only from a workbench action.

Preview and sandbox documents (`/preview-local.html`, `/preview-online.html`, and
`/plugin-sandbox.html`) have an opaque Origin enforced by their HTTP sandbox CSP
and are explicitly excluded from `admits_root` native bridge admission.
Executable `sandbox_esm` surfaces are enabled on Desktop inside opaque-origin
`/plugin-sandbox.html` `sandbox="allow-scripts"` frames and verified end-to-end
on packaged `WebView2` and `WebKitGTK` for child-frame bridge refusal,
lifecycle invalidation, focus restoration, and `.rsi/plugins/` tamper approval
revocation.
Each
request also checks the main window, current URL and generated descriptor.
At most eight native requests run concurrently; excess requests fail with a busy
diagnostic before admission, including export chunks.
The dialog plugin grants no document-accessible plugin commands.

Workspace Download and Save As use the [native file bridge](../../crates/rsi/desktop-bridge/README.md).
Rust streams the pinned Session file from the trusted application origin
with the current main WebView cookie. It accepts no redirect or client URL.
Both stage privately in the target directory and discard incomplete downloads.
Cancelling Save As opens no source. Pick Local Files uses the native chooser
and returns the same metadata as a native file drop. Download publishes without replacing
a name, adding a numeric suffix on collision. On a Linux desktop with
no configured Downloads location, it uses `Downloads` under the user's home.
Save As flushes the staged data before replacing only the chosen destination. Drag uses GTK or Windows OLE. Rust streams into an exclusive file in a private
temporary directory and offers it only after the complete copy is ready.
GTK's selected action can outlive Escape. A failed drag cancels the offer
even if the receiver had selected Copy.
The local device summary uses `; ` between its named fields. System details
can be added to a feedback note for review before submission.

Native export consumes bounded export chunks from the workbench bridge. Rust owns
the save dialog and destination; JavaScript never supplies an output path.
The shared [atomic sink](../../crates/rsi/session-export/README.md) verifies
offsets, byte count and stream completion before replacement. Only one
export is active; cancellation discards its temporary file. An admitted commit
is awaited even if its JavaScript waiter disappears. The platform chooser has no
portable dismissal operation, so ordinary export cancellation retains its slot
until the callback. The owner releases the slot before reporting a declined
selection or a finished write, so the next selection can start immediately.
Application shutdown releases the callback waiter before
destroying its owning window; a late selection is ignored and cannot start a write.

With the optional [tray preference](../../crates/rsi/client-preferences/README.md)
enabled, the window close button hides the main window after the tray
is available. Linux requires an AppIndicator runtime and a registered
StatusNotifier host. Window close checks for this process's visible entry
before hiding. Turning the tray off restores a hidden window. The tray
can show the window or quit Desktop. Linux probes the StatusNotifierWatcher
before hiding the window and minimizes instead when its host or item is
unavailable. Other platforms quit if no tray can be created. Quitting, losing the connection
and explicitly closing from the document always drain pending native work.
A close requested before the document registers its listener is retained and
delivered when its authenticated bridge Hello arrives, under the original
watchdog deadline.
Those exit paths settle
active workbench requests, then acknowledge native close. A failed document can acknowledge once cleanup settles; an unresponsive
document reports a timeout and drains native work before exit.

Desktop opens the system clipboard on the first authorized action. A single
handle remains available to serve selections until native work drains on
exit. Clipboard access uses the blocking pool. The document can write text
but can receive pasted text only through the terminal menu's native Paste
choice. Image reads release the clipboard before streaming the returned
pixels through PNG and Base64 encoding. The [Desktop bridge](../../crates/rsi/desktop-bridge/README.md)
defines the size limits and confines native operations to the admitted
top frame. The folder picker, window commands
and Edit menu target the window hosting that same WebView.
Linux and Windows use workbench title-bar controls and a synchronized
native theme. The document follows native fullscreen changes through
`<html data-fullscreen>`. Double-click on a non-interactive title bar toggles
maximize. Hand the gesture to native drag only on pointer movement with
the primary button held, so a click stays available for double-click.
WebView2 runs without extensions, page prerendering or
a back-forward page cache. Its HTTP cache target is 16 MiB. The
workbench uses a single document and keeps browser state in its own
workspace partitions.
The application, editing and terminal menus route commands to the focused
surface. Main-document shortcuts use the workbench registry. WebView2's
browser accelerators are disabled so they cannot preempt the workbench.
A focused external view gets native shortcut arbitration. Only matches
from the [UI-only shortcut allowlist](../../crates/rsi/desktop-bridge/README.md)
reach the main document. Recording a shortcut suspends forwarding. Ordinary
guest input, IME composition and editing stay in the guest. GTK may
redispatch an unhandled guest key after native focus moves. The main
WebView suppresses those earlier events by their original GDK timestamps. After a renderer failure, the native shell drops external guests
and loads a script-free, local recovery page. It has no bridge authority.
Reopen navigates to the ticket-free root and requests one check of the
existing session cookie. A missing or revoked cookie leaves the sign-in
screen available. Quit Desktop also works without a running renderer.
An outstanding quit completes even if the document can no longer reply.
The native shell stores neither a crash report nor a copy of the conversation.
The window plugin remains unavailable to the document.
Native OS file drag-and-drop events (`tauri::WindowEvent::DragDrop` on `"main"`) are verified against `admits_root` and forwarded only to the top-level document as bounded `rsi-native-file-drop` `CustomEvent` metadata (`<= 64` entries, `{ phase, position, entries }`) without reading file bytes or exposing child `iframe`s.

The native build embeds `icons/icon.ico`; `icons/icon.png` contains the same
artwork. The [Web logo](../web/public/logo.svg) is the artwork source. To
regenerate the icons, run `python icons/generate.py` with Pillow and resvg 0.45.1,
optionally specifying `--resvg /absolute/path/to/resvg`. Icon generation does
not run during normal builds.

Use the package’s unit tests for origin, option and cleanup boundaries, and
verify a built Desktop against the same admitted Web bundle used by browser
checks. Native macOS runtime verification requires a native macOS environment.

The [shared source editor](../web/docs/renderers.md#source-editing-and-conversation-images)
uses the workbench's file authority and save shortcut. Unsaved edits live
only in the current window.
