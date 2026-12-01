# Web document runtime

`node apps/web/build.mjs ABSOLUTE_EMPTY_DIRECTORY [--dev]` builds an independent
zero-WASM static Web bundle: the launcher document (`index.html`, `app.js`,
`logo.svg`) admitted via `check_bundle --application-document` (`rsi-build.json`),
alongside the repository-owned workbench bundle compiled from `apps/web/src/`
into `workbench.tree` (and packaged as the `workbench` `payload_tree` export in
`build.mjs web`). It does not build a native core, spawn a Dedicated Worker, or
require `wasm-bindgen`. The package manifest declares the `rsi-api-protocol` and
`rsi-web-assets-api` wire interfaces needed from the Host, and embeds the
[Desktop bridge](../../../crates/rsi/desktop-bridge/README.md) v6 descriptor
from its owning wire declaration.

At launch, `app.js` strips any one-use `#rsi-launch=` fragment from the URL via
`history.replaceState` and exchanges it on `POST /api/v2/browser-bootstrap` with
`x-rsi-csrf: 1` to establish the same-origin HttpOnly device session cookie,
navigating via `location.replace` to `/document/`. If a local launch ticket is
expired or already redeemed, the launcher presents actionable guidance to obtain
a fresh link with `rsi web` or continue with an existing session. On configured
`rsi serve --assets` listeners without loopback ticket bootstrap, the launcher
verifies an existing device cookie or accepts a device registration receipt via
`POST /api/v2/login` before entering `/document/`.

Inside `/document/`, the workbench connects directly to
[Serve](../../serve/README.md) over native `/api/v2/*` HTTP operations and
multiplexed binary WebSocket frames (`/api/v2/mux`). When running inside the
[Desktop adapter](../../desktop/README.md), the injected Desktop bridge script
announces `hello` under `rsi.desktop.bridge` v6 (`ready` handshake) and
coordinates `close_requested` lifecycle events cleanly without browser draft
persistence.
