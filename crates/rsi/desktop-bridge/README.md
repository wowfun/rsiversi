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
a failed renderer returns `{reopen: true}`. The launcher may then check
the existing cookie once. Subsequent greetings return `{reopen: false}`.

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
The locale is `en` or `zh-CN`. Only a user choosing a native item can activate
Undo, Redo, Cut, Copy, Paste, Delete or Select All. On Linux, GTK dispatches the
chosen command directly to the invoking WebKit view. The document supplies
no command, clipboard value or selection. The request completes when the
popup closes. Other platforms reject the operation.

Web and native builds read the owner's explicit wire-contract.json declaration (`rsi.desktop.bridge` v12) and top-frame documents declare `<meta name="rsi-desktop-bridge" content="rsi.desktop.bridge/12">`, invoked exclusively through the native host's top-frame CSPRNG token closure (`window.__RSI_DESKTOP_INVOKE__`).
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
The `browser` operation identifies a tab in the current document. `open`
takes a workspace identity, HTTP(S) URL and optional rectangle in physical
client pixels. `layout` updates the rectangle or hides a covered view.
`back`, `forward` and `reload` use native history. Only `external` asks the
system browser to open a validated destination. `close` and main document
replacement release the child. Navigation events carry tab, address, busy,
error and history availability to the main document. External pages never
receive the main document's invocation function.

`open` carries the active application shortcuts as physical key bindings.
`shortcuts` replaces those bindings when the user edits them. A focused
guest sends only a matched binding and its tab number to the workbench.
Hiding, losing focus or changing the bindings clears held keys. The
workbench resolves the binding again before calling a handler.

`file_save` and `file_drag_out` operate only on bytes the document has
already obtained through its normal file authority. Rust owns the Downloads
destination or system Save As selection. A download reserves a fresh name
without overwriting an existing file. A file drag offers a private staged
file to the native drag service. Neither operation accepts a local path
from the document. With a file attachment, `x-rsi-head-bytes` splits the
bounded JSON envelope from at most one [whole file](../../rsi-files/protocol/README.md)
of raw bytes. No attachment and a zero-byte file have distinct meanings.

`file_save` in `download` mode takes the file name and bytes. In `save_as`
mode it accepts the suggested name alone and returns either null or an
opaque single-use selection. Only the current selection can receive
`file_save_finish`. Finishing without an attachment releases it.
`file_drag_out` takes the name and bytes. The staging area holds at most
64 MiB across drags. A successful handoff keeps the staged copy available
for up to one minute or Desktop exit, whichever comes first.
`device_info` returns a short local platform description on request.
