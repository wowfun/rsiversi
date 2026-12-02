---
name: Open runtime composition and internal ceremony removal
comment: Removes internal build-family pairing, runtime package re-hashing, two-pass serialization, and reload-only module locks while keeping OS and network boundaries
---

## Problem

Earlier iterations accumulated internal hashing, custom container packing, multi-pass
counting serialization, and static build-pairing checks that had no counterpart in
reference agentic harnesses (`deepseek-harness` and `cordis`) and actively obstructed
live runtime capability and UI extension:

1. **Cargo-coupled Web builds and `RSITREE1` document archives**: [`rsi-build-info`](../../../../crates/rsi/build-info/README.md)
   hashed tracked monorepo sources into `RSI_BUILD_FAMILY_SHA256`, while
   [`apps/web`](../../../../apps/web/README.md) invoked `cargo run -p rsi-web-assets --example check_bundle`
   during `build.mjs`, emitted `rsi-build.json` pairing receipts, packed `/document/`
   assets into a custom `RSITREE1` (`workbench.tree`) container, rejected bundles
   above fixed `4.0 MiB` / `1.2 MiB` build gates, and set `reload_required = true`
   whenever an active `web_module` changed or was disabled.
2. **Startup and runtime disk re-hashing**: [`PackageStore::acquire`](../../../../crates/rsi/packages/README.md)
   walked and SHA-256 hashed every expanded file of every leased package across
   seven worker threads on every launch (forcing a 5-minute readiness deadline in
   [`apps/serve`](../../../../apps/serve/README.md)), [`rsi-installation`](../../../../crates/rsi/installation/README.md)
   hashed the entire `rsi` executable on CLI startup, and [`rsi-meta-profile`](../../../../crates/rsi-meta/profile/README.md)
   polled `stat` every `100 ms` while re-reading and SHA-256 hashing idle profile
   files every `5 seconds`.
3. **Avoidable per-call CPU and allocation overhead**: [`rsi-api-protocol`](../../../../crates/rsi-api/protocol/README.md)
   serialized JSON responses twice (`Counter` pass + `Encoder` pass),
   [`rsi-api-http`](../../../../crates/rsi-api/http/README.md) banned `Content-Encoding`,
   [`rsi-tools-protocol`](../../../../crates/rsi-tools/protocol/README.md) allocated
   heap `Vec<u8>` buffers during `validate_json`, [`rsi-ai`](../../../../crates/rsi-ai/README.md)
   cloned and recursively key-sorted entire `LanguageRequest` payloads to compute
   `request_sha256` on every step, and `apps/web` ran a pure-JS bitwise `Sha256Hasher`
   on the main browser thread.

## Decision

Apply a strict trust-boundary Occam's Razor across the stack, partially superseding
the static `workbench.tree` build-gate and `reload_required` clauses of
[Owned Web workbench and shared external plugin host](../architecture/2026-11-30-owned-web-workbench-and-shared-plugin-host.md):

- **Enforce security strictly at genuine external boundaries**: Retain OS sandboxes
  (`bwrap` and Windows Low-IL SIDs), process-group isolation, HTTP Origin/CSRF/cookie
  fences, `0600` zeroized credential storage, OpenSSH host-key verification, cold
  `.jsonl.zst` segment digests, `rsi-media` CAS digests, and durable SQLite unit
  accounting headers.
- **Decouple Web builds from Cargo and `RSITREE1`**: Remove `build_family.rs` from
  `rsi-build-info`, drop `check_bundle`, `rsi-build.json`, `workbench.tree`, and
  arbitrary bundle byte gates from `apps/web/build.mjs`, emit plain ES modules
  directly into `<output>/document/` in `~100 ms`, serve open directories through
  `WorkbenchSource::Directory` in [`rsi-web-assets`](../../../../crates/rsi/web-assets/README.md),
  admit up to `4,096` static/plugin asset files across standard web/image/font/map
  extensions, and allow same-Origin query parameters and SPA routes in
  [`apps/desktop`](../../../../apps/desktop/README.md) while keeping preview routes
  isolated from `admits_root`.
- **Verify once on install, acquire in `O(1)` at runtime**: Keep full SHA-256
  content verification during `PackageStore::install` and candidate staging, switch
  runtime `PackageStore::acquire` and `acquire_exact` to `O(1)` manifest and
  payload-root metadata validation, raise package store ceilings to `4,096` packages
  and `8,192` objects, drop `apps/serve` package listener readiness from `5 minutes`
  to `30 seconds`, and check installed executable provenance via `O(1)` layout and
  file metadata.
- **Single-pass serialization, event-driven watching, and native WebCrypto**:
  Encode `ByteBudget` / `ByteReservation` JSON in one bounded pass, count tool
  output JSON bytes on the stack without `Vec<u8>` allocation, hash `LanguageRequest`
  directly through `serde_json::to_writer` into `Sha256` without cloning or key-sorting,
  remove the 5-second idle full-file SHA-256 audit from `rsi-meta-profile`, and
  replace the pure-JS `Sha256Hasher` in `apps/web` with native WebCrypto
  `crypto.subtle.digest("SHA-256", ...)`.

## Alternatives considered

Keeping `RSI_BUILD_FAMILY_SHA256`, `rsi-build.json`, and `RSITREE1` exclusively for
release builds while bypassing them in development would split production and
development asset paths and still block runtime UI extension without Cargo.
Skipping `PackageStore` verification during `install` as well was rejected because
package installation is a genuine external input boundary where corrupt or tampered
archives must be caught once before publication.

## Consequences

`apps/web/build.mjs` completes in `~0.1 s` using Node.js alone without invoking
Cargo or Rust HTML/CSS parsers, allowing live frontend and plugin iteration against
an already-compiled `rsi` binary. Runtime package acquisition and CLI startup avoid
hundreds of megabytes of redundant disk hashing, per-step model dispatch avoids
multi-megabyte request clones, and Web module additions, updates, and removals
hot-swap in place (`reload_required = false`) unless document CSP policy changes.
