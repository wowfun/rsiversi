# Web document runtime

`node apps/web/build.mjs ABSOLUTE_EMPTY_DIRECTORY [--dev]` builds an independent
zero-WASM static Web bundle: the launcher document (`index.html`, `app.js`,
`logo.svg`) with a verified closed set of file hashes (`rsi-build.json`)
admitted via `check_bundle --application-document`, alongside the verified
prebuilt DSH client workbench assets under `dsh/` (packaged as the `workbench`
`payload_tree` export in `build.mjs web`). It does not build a native core, spawn a
Dedicated Worker, or require `wasm-bindgen`. The package manifest declares the
`rsi.api` and `rsi.web.assets.api` wire interfaces needed from the Host, and
embeds the [Desktop bridge](../../../crates/rsi/desktop-bridge/README.md)
descriptor from its owning wire declaration.

At launch, `app.js` strips any one-use `#rsi-launch=` fragment from the URL via
`history.replaceState` and exchanges it on `POST /api/v2/browser-bootstrap` with
`x-rsi-csrf: 1` to establish the same-origin HttpOnly device session cookie,
navigating via `location.replace` to `/document/` (preserving `?brand=original`
when requested). If a local launch ticket is expired or already redeemed, the
launcher presents actionable guidance to obtain a fresh link with `rsi web` or
continue with an existing session. On configured `rsi serve --assets` listeners
without loopback ticket bootstrap, the launcher verifies an existing device
cookie or accepts a device registration receipt via `POST /api/v2/login` before
entering `/document/`.

Inside `/document/`, the workbench connects directly to the native
[Serve Web gateway](../../serve/README.md) over persistent loopback HTTP/1.1
Keep-Alive (`POST /api/*`) and multiplexed WebSocket streams (`/api/remote.mux`)
without an intermediate Rust WebAssembly Worker. When running inside the
[Desktop adapter](../../desktop/README.md), the injected Desktop bridge script
announces `hello` under `rsi.desktop.bridge` and acknowledges `rsi-native-close`
attempts cleanly without blocking on browser draft persistence.
