# rsi-desktop-bridge

One bounded JSON request envelope contains its generated protocol descriptor and
one explicit operation. This protocol has no Session execution, arbitrary
filesystem write path, generic IPC forwarding, clipboard text read, or process capability.
The native owner checks Tauri's remote Origin capability and the current main
window/root document. Mandatory HTTP sandbox CSP gives preview and sandbox frames an opaque
Origin and prevents them from accessing the main document or native IPC before decoding a request of at most 16 MiB.

Export open accepts the Session export Start event with Session ID, source cut, options and suggested filename. Closing its chooser
rejects the open with `Export cancelled` before a token is issued. Write accepts one
existing event; finish declares transport EOF after verified Complete. Native
tokens are opaque and scoped to a single active save operation. The owner
retains the task until persistence or cancellation finishes. Close acknowledgments
carry a monotonically increasing attempt number, so a stale document response
cannot close a later document. The first `hello` after the user reopens
a failed renderer returns `reopen: true`. The launcher may then check
the existing cookie once. Subsequent greetings return `reopen: false`.
The same reply carries `desktop.version` and either `desktop.package`
with the running package's name and immutable manifest digest, or
`null` for a direct build. These values come from the native executable
or its existing lease. The greeting does no repository or filesystem
lookup and grants no installation capability.

`pick_directory` opens one OS folder chooser owned by the main window (accepting no
caller path, rejecting concurrent folder choosers, and releasing waiters on shutdown)
and resolves to `{ "path": "<utf8-dir>" }` or `{ "path": null }` on cancel.
`read_clipboard_image` reads bounded RGBA clipboard image data on a dedicated non-main
blocking thread (never reading arbitrary clipboard text), validates dimensions
(`<= 8192×8192`) and pixel size (`<= 64 MiB`), encodes standard `image/png` (`<= 16 MiB`),
and returns `{ "media_type": "image/png", "base64": "...", "width": w, "height": h }` or
`null` when the clipboard holds no image.
`start_window_drag` and `toggle_maximize` initiate native main-window dragging or
maximize toggling strictly for top-frame non-interactive titlebar regions.

`menu` opens the main window's native `application`, `edit` or `terminal`
menu on Linux and Windows. Application chooses New Session, Settings,
Keyboard Shortcuts or Quit. Terminal offers Copy, Paste and Select All
without synthesizing control characters. Only a native Terminal Paste
choice returns clipboard text and the client applies normal terminal
paste framing and write authority. Select All stays within the viewport.
The anchor uses physical client pixels (`x`, `y` as unsigned 16-bit coordinates).
Native menus support `en`, `zh-CN`, `ja`, `es`, `fr`, `de`, `ru` and `pt`. Only a user choosing a native item can activate
Undo, Redo, Cut, Copy, Paste, Delete or Select All. On Linux, GTK dispatches the
chosen command directly to the invoking WebKit view. The document supplies
no command, clipboard value or selection. The request completes when the
popup closes. Other platforms reject the operation.

Web and native builds read the owner's explicit wire-contract.json declaration (`rsi.desktop.bridge` v15) and top-frame documents declare `<meta name="rsi-desktop-bridge" content="rsi.desktop.bridge/15">`, invoked exclusively through the native host's top-frame CSPRNG token closure (`window.__RSI_DESKTOP_INVOKE__`).
Before window creation and listener readiness, Host Web control and Desktop check the descriptor retained with the actual
Web bundle or reported by its supervised frontend and reject incompatible bundles or clients with an explicit reinstall diagnostic. Each call also checks both the token and protocol version.
The shared conformance corpus exercises JavaScript encoding and Rust decoding.
The request envelope crosses IPC once as raw UTF-8 bytes. The closure
supplies the 256-bit token in the `x-rsi-bridge` IPC header. The command
admits only raw bodies from the main view's launcher and workbench routes. The top frame alone holds the
native invocation function. Remote browsers and paired devices have
no corresponding HTTP or Session operation.

Desktop can synchronize its tray and theme, act on its own window, report
platform information and show application or terminal menus. Browser
operations address a workspace and the visible panel's client rectangle.
The `browser` operation identifies a tab in the current document. Every
`open` requires the tab's workspace identity and a permitted HTTP(S) URL.
Creation and recovery also supply `setup` with the current shortcut settings
and `bounds` in physical client pixels or null for a hidden view. Later
addresses use `setup: null` and require the same live or initializing guest.
While the guest initializes, only the last requested URL is loaded.
`layout` updates the rectangle or hides a covered view.
`back`, `forward` and `reload` use native history. Only `external` asks the
system browser to open a validated destination. `close` and main document
replacement release the child. Navigation events carry tab, address, busy,
error and history availability to the main document. A page can change
its history without a load. An omitted address leaves the current target
intact, including on failure. When opening another guest would exceed
the two-view limit, a hidden guest's `released` event
returns its tab to the checkpoint Restore screen. External pages never
receive the main document's invocation function. A denied native popup may
emit a validated `rsi-browser-open-requested` event for its source tab. The
[Desktop policy](../../../apps/desktop/README.md) governs every URL and
partition.

`setup.shortcuts` carries the active application shortcuts as physical key bindings.
`shortcuts` replaces those bindings when the user edits them. Both carry
`recording`, which suppresses forwarding while a shortcut editor is active. A focused
guest sends only a matched binding and its tab number to the workbench.
Hiding, losing focus, opening another address or changing the bindings clears held keys. The
workbench resolves the binding again before calling a handler. Guest and
sandbox frame chords can invoke only `find.open`, `sidebar.left.toggle`,
`sidebar.right.toggle`, `pane.split`, `pane.fullscreen.toggle` and
`escape.focus`. Frame messages must come from the mounted frame window.
Only a physical chord crosses this boundary. No frame supplies a command or
arguments.

The main document sends `file_save` and `file_drag_out` a suggested name
and a Session file selector pinned to the current device. Native code obtains
the source bytes directly from the [authenticated file route](../../rsi-api/http/README.md).
Neither operation accepts a source URL, local input path or bytes. Save
uses the Downloads directory and an unused name. Save As uses only the
system dialog selection. The result is `{status:"saved",path}` or
`{status:"cancelled",path:null}`. Drag offers only a private staged copy.
Drag returns `false` and releases staging on cancellation or rejection.
A successful handoff returns `true` and retains the copy up to one minute
or Desktop exit so the receiver can open it.
`pick_local_files` returns selected files as native drop entries, or an empty
list on cancellation. The native owner chooses all filesystem destinations.
`device_info` returns named local platform fields separated by `; ` on request.
