# rsi-desktop-bridge

One bounded JSON request envelope contains its generated protocol descriptor and
one explicit operation. This protocol has no Session execution, arbitrary
filesystem path, generic IPC forwarding, clipboard read or process capability.
The native owner checks Tauri's remote Origin capability and the current main
window/root document. Mandatory HTTP sandbox CSP gives preview frames an opaque
Origin and prevents them from accessing the main document or native IPC before decoding a request of at most 512 KiB.

Export open accepts the Session export Start event with Session ID, source cut, options and suggested filename. Closing its chooser
rejects the open with `Export cancelled` before a token is issued. Write accepts one
existing event; finish declares transport EOF after verified Complete. Native
tokens are opaque and scoped to a single active save operation. The owner
retains the task until persistence or cancellation finishes. Close acknowledgments
carry a monotonically increasing attempt number, so a stale document response
cannot close a later document.

Web and native builds read the owner's explicit wire-contract.json declaration (`rsi.desktop.bridge` v9) and top-frame documents declare `<meta name="rsi-desktop-bridge" content="rsi.desktop.bridge/9">`, invoked exclusively through the native host's top-frame CSPRNG token closure (`window.__RSI_DESKTOP_INVOKE__`).
Before window creation and listener readiness, Host Web control and Desktop check the descriptor retained with the actual
Web bundle or reported by its supervised frontend and reject incompatible bundles or clients with an explicit reinstall diagnostic. Each call also checks both the token and protocol version.
The shared conformance corpus exercises JavaScript encoding and Rust decoding.
