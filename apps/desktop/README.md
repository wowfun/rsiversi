# rsi-desktop

Desktop is an optional executable package. `rsi desktop` starts or attaches to
the selected product Host, pins the installed executable and launches it in the
caller’s display environment. Desktop bounds its Tokio multi-thread runtime to
at most two worker threads by default when `TOKIO_WORKER_THREADS` is unset
(matching `apps/cli`), and does not compose a Service, open an Agent
Store, run a native GUI model, or locate a companion executable.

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
window releases that listener and leaves the shared Host running.
An installed executable also retains its own package lease. Its launcher's
control input closes when that Application attachment retires or disappears;
Desktop then uses the same document close path as a window close.

The window loads the static Web workbench bundle using a one-use launch
ticket and connects directly to the Host's native Serve gateway. Its private WebView data lives beneath the selected state home.
The Host's [Desktop listener contract](../serve/README.md#resident-product-listeners)
preserves its Origin across restarts so that saved [shortcuts](../web/docs/persistence.md)
remain accessible. Unsubmitted composer input belongs to the current document.
Windows requires the Microsoft Edge WebView2 Runtime. Linux uses WebKitGTK 4.1
(2.42 or later) and enables origin-private file storage and writable streams on
the workbench WebView. WebKit uses its document viewer cache model for
the local workbench while retaining origin-private files in the WebView
profile. The Linux workbench enables inline preedit in WebKit's input
method context. The input method owns candidate selection and cancellation.
The focused editor displays the pending text without submitting a turn.
The headless core does not depend on either runtime.

The [Desktop bridge](../../crates/rsi/desktop-bridge/README.md) is independent of
the application transport. Tauri grants only its single product command, to the main
window and the loopback Origin chosen for this attachment. Main-frame navigation
remains strictly pinned to `admits_navigation(&origin, &url)` (same-Origin application
paths and query parameters without embedded URL credentials) on every platform, while
named right-dock Browser child frames (`name="rsi-sidebar-browser-*"`) admit
non-application-origin `http:` and `https:` targets without embedded credentials
(`admits_sidebar_browser_navigation`). On Linux `WebKitGTK`, a two-layer safe
`connect_decide_policy` gate enforces `NavigationPolicyDecisionExt::frame_name` on
`NavigationAction` and verifies `ResponsePolicyDecisionExt::is_main_frame_main_resource`
on `Response` so renaming the top-level window can never bypass main-frame Origin
pinning. Tauri
capabilities apply to the Origin, not a document path, and `withGlobalTauri` is
disabled (`false`). Desktop injects a per-document 256-bit CSPRNG `bridge_token`
closure strictly inside `if (window === window.top)` (`window.__RSI_DESKTOP_INVOKE__`)
and verifies that token in `native_bridge::rsi_bridge` before decoding `payload`, so
neither preview/sandbox frames nor right-dock Browser child frames receive bridge or
Tauri capability access.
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
Dialog and clipboard plugins grant no document-accessible plugin commands.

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

A close requested before the document registers its listener is retained and
delivered when its authenticated bridge Hello arrives, under the original
watchdog deadline.
Window-manager close, Host listener loss, and the document’s Close action settle
active workbench requests, then acknowledge native close. A failed document can acknowledge once cleanup settles; an unresponsive
document reports a timeout and drains native work before exit.
Clipboard text authority is write-only, with a 16 MiB UTF-8 bound matching the native bridge request limit.
The [Desktop bridge](../../crates/rsi/desktop-bridge/README.md) confines
native operations to the admitted top frame. The folder picker, window commands
and Edit menu target the window hosting that same WebView. Linux and Windows retain
system window controls. Their workbench menus open the
[native Edit menu](../../crates/rsi/desktop-bridge/README.md) on the main thread. The document receives no clipboard content or
menu selection from this operation. Quit uses the same draft-draining
request as closing the window. The window plugin remains unavailable to
the document.
Native OS file drag-and-drop events (`tauri::WindowEvent::DragDrop` on `"main"`) are verified against `admits_root` and forwarded only to the top-level document as bounded `rsi-native-file-drop` `CustomEvent` metadata (`<= 64` entries, `{ phase, position, entries }`) without reading file bytes or exposing child `iframe`s.

The native build embeds `icons/icon.ico`; `icons/icon.png` contains the same
artwork. The [Web logo](../web/public/logo.svg) is the artwork source. To
regenerate the icons, run `python icons/generate.py` with Pillow and resvg 0.45.1,
optionally specifying `--resvg /absolute/path/to/resvg`. Icon generation does
not run during normal builds.

Use the package’s unit tests for origin, option and cleanup boundaries, and
verify a built Desktop against the same admitted Web bundle used by browser
checks. Native macOS runtime verification requires a native macOS environment.
