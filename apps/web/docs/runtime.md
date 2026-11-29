# Web document runtime

`node apps/web/build.mjs ABSOLUTE_EMPTY_DIRECTORY [--dev]` builds an independent
zero-WASM static Web bundle (`index.html`, `app.js`, `logo.svg`) with a verified
closed set of file hashes (`rsi-build.json`) admitted via
`check_bundle --application-document`. It does not build a native core, spawn a
Dedicated Worker, or require `wasm-bindgen`. The package manifest declares the
`rsi.api` and `rsi.web.assets.api` wire interfaces needed from the Host, and
embeds the [Desktop bridge](../../../crates/rsi/desktop-bridge/README.md)
descriptor from its owning wire declaration.

At launch, `app.js` strips any one-use `#rsi-launch=` fragment from the URL via
`history.replaceState`, exchanges it on `POST /api/v2/browser-bootstrap` with
`x-rsi-csrf: 1` to establish the same-origin HttpOnly device session cookie, and
navigates via `location.replace` to `/document/` (preserving `?brand=original`
when requested).

Inside `/document/`, the workbench connects directly to the native
[Serve Web gateway](../../serve/README.md) over persistent loopback HTTP/1.1
Keep-Alive (`POST /api/*`) and multiplexed WebSocket streams (`/api/remote.mux`)
without an intermediate Rust WebAssembly Worker. When running inside the
[Desktop adapter](../../desktop/README.md), the injected Desktop bridge script
announces `hello` under `rsi.desktop.bridge` and acknowledges `rsi-native-close`
attempts cleanly without blocking on browser draft persistence.
