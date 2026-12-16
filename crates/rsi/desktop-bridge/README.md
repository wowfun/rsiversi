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
cannot close a later document.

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

`edit_menu` opens the main window's native editing menu on Linux and Windows.
The anchor uses physical client pixels (`x`, `y` as unsigned 16-bit coordinates).
The locale is `en` or `zh-CN`. Only a user choosing a native item can activate
Undo, Redo, Cut, Copy, Paste or Select All. On Linux, GTK dispatches the
chosen command directly to the invoking WebKit view. The document supplies
no command, clipboard value or selection. The request completes when the
popup closes. Other platforms reject the operation.

Web and native builds read the owner's explicit wire-contract.json declaration (`rsi.desktop.bridge` v11) and top-frame documents declare `<meta name="rsi-desktop-bridge" content="rsi.desktop.bridge/11">`, invoked exclusively through the native host's top-frame CSPRNG token closure (`window.__RSI_DESKTOP_INVOKE__`).
Before window creation and listener readiness, Host Web control and Desktop check the descriptor retained with the actual
Web bundle or reported by its supervised frontend and reject incompatible bundles or clients with an explicit reinstall diagnostic. Each call also checks both the token and protocol version.
The shared conformance corpus exercises JavaScript encoding and Rust decoding.
