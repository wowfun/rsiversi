# rsi-web-assets-api

Authenticated renderer and workbench module-graph generations over the ordinary
API registry (`rsi-web-assets-api` v5).

`web-assets/observe/1` and `web-assets/commit/1` own one `WebAssetControl`
renderer observation, keyed by the trusted caller and a fresh 32-character
lowercase hexadecimal application nonce. `web-assets/observe-modules/1` and
`web-assets/commit-modules/1` apply the same two-lease (`displayed` + `pending`)
discipline to [`WebModuleGraph`](../web-assets/README.md#governed-webmodulegraph)
for `/document/` tabs: at most 16 concurrent observations exist per pool on a
listener, excess observers fail with `ApiError::Capacity` without disturbing
active tabs, and listeners without an active `/document/` `WebModuleGraph`
return `ApiError::Unavailable`.

`ObserveModules` supplies the tab's `application` nonce plus its
`displayed_revision` and `displayed_core_sha256` from initial HTML boot or the
last accepted offer, pinning `displayed_revision` immediately when still
retained. If `displayed_revision` is no longer retained or
`displayed_core_sha256` differs from the offered generation's `core_sha256`, the
first `ModuleGraphOffer` sets `reload_required = true`. Otherwise each stream
item leases and offers one complete `WebBootManifest` (`<= 256 KiB` inside a
`<= 512 KiB` `ModuleGraphOffer` response envelope preflighted before generation
publication) before any module or stylesheet fetch, coalescing intermediate
publications while an offer is pending until `CommitModules` (`<= 1 KiB`)
accepts (`displayed = pending`) or rejects (dropping `pending` while keeping
`displayed` leased). No model field selects executable URLs.

Dropping observation, device revocation, registration retirement and owner
closure cancel the producer and release both leases immediately. Commit requests
are never automatically replayed; unknown commit outcomes require closing and
explicitly reconnecting the observer. Wire contract `rsi-web-assets-api` v5
rejects legacy v3/v4 web bundles at package admission before HTTP listener
readiness and returns `ProtocolMismatch` to legacy mux callers.
