---
name: Opaque-origin /plugin-sandbox.html execution frame and Desktop bridge token fence
comment: Adds child-first nonce-handshaken SandboxLocal iframe host, watchdogs, workspace_read_text confirmation, and Desktop top-frame CSPRNG token fence
---

## Problem

Declarative `UiView` surfaces cover structured summaries, code blocks, and action forms, whereas custom visualizations and interactive inspectors require bounded ES module execution (`sandbox_esm`) without exposing parent DOM, `HttpOnly` or document cookies, `localStorage`, arbitrary network egress, or Desktop native bridge commands—and without leaving tabs stuck on hung initializers, rogue frame self-navigation, or unconfirmed workspace file reads.

## Decision

The [Desktop surface decision](2026-12-17-desktop-sandbox-surface-admission.md) supersedes only the runtime disable gate in item 2.

1. **Reuse `DocumentPolicy::SandboxLocal` for `/plugin-sandbox.html`**: Extend `SandboxLocal` in [`assets.rs`](../../../../crates/rsi-api/http/src/assets.rs) to admit inline `data:` and `blob:` images (`img-src data: blob:`) while preserving `sandbox allow-scripts`, `connect-src 'none'`, `worker-src 'none'`, `frame-src 'none'`, `base-uri 'none'`, `object-src 'none'`, and `form-action 'none'`. Admit `/plugin-sandbox.html` in [`rsi-web-assets`](../../../../crates/rsi/web-assets/README.md) under `SandboxLocal` and `frame_paths`, and charge `module_js` (`<= 256 KiB`), `style_css` (`<= 64 KiB`), `props` (`<= 64 KiB`), and envelope (`<= 448 KiB`) to the `8 MiB` [`SessionSurfaces`](../../../../crates/rsi/session-surfaces/README.md) `ByteBudget` before publication.
2. **Desktop Top-Frame CSPRNG Token Fence + Runtime Disable Gate**: Set `withGlobalTauri: false` in [`tauri.conf.json`](../../../../apps/desktop/tauri.conf.json), inject a 256-bit CSPRNG `bridge_token` closure strictly inside `if (window === window.top)` (`window.__RSI_DESKTOP_INVOKE__`) in [`apps/desktop`](../../../../apps/desktop/README.md), verify that token in constant time inside `native_bridge::rsi_bridge` before decoding `payload` while excluding `/plugin-sandbox.html` from `admits_root`, and keep `sandbox_esm` runtime-disabled whenever `bridge.isDesktop === true`.
3. **Child-First Single-Use Handshake, Watchdogs & Read Confirmation**: [`plugin-sandbox.html`](../../../../apps/web/plugin-sandbox.html) derives `servedOrigin` from `window.location.href` (`http:` / `https:`) and posts `rsi.sandbox.hello { version: 1, instanceId, nonce }` to `window.parent` with `targetOrigin = servedOrigin`; [`plugin-sandbox-host.ts`](../../../../apps/web/src/kernel/plugin-sandbox-host.ts) verifies `event.source === iframe.contentWindow`, `event.origin === "null"`, and single-use `(instanceId, nonce)` before transferring `[port2]` via `rsi.sandbox.init`. Each tab caps active `sandbox_esm` frames at `4`, enforces a `15 s` async initialization budget (`Retry Mount` / `Close`), destroys the frame on any post-bootstrap `iframe` `load` navigation or `> 64 KiB` pre-`JSON.parse` / `> 32 msg/s` / undeclared-capability `MessagePort` violation, never resurrects historical frames on reload, and requires one-time per-mount operator confirmation before confined `session-surfaces/read-workspace-text/1` (`<= 64 KiB` no-follow UTF-8).

## Alternatives considered

- **Parent-initiated `postMessage` handshake**: Rejected because `iframe.contentWindow.postMessage(..., exactOrigin)` into an opaque-origin (`"null"`) frame fails origin matching unless `"*"` is used blindly before verifying frame readiness; child-first `hello` lets the child specify `servedOrigin` and lets the parent verify `event.source === iframe.contentWindow` plus a single-use 128-bit `nonce` before transferring `[port2]`.
- **Adding a fourth `DocumentPolicy` variant for plugin sandboxes**: Rejected because `DocumentPolicy::SandboxLocal` with `img-src data: blob:` expresses the exact opaque-origin CSP contract for both local previews and `/plugin-sandbox.html` without duplicating policy plumbing.

## Consequences

- Browser `sandbox_esm` surfaces run in an `Origin === "null"` frame with verified `SecurityError` DOM/storage isolation, `TypeError` network fail-closed behavior, navigation watchdog termination, and operator-gated `<= 64 KiB` workspace text reads.
- Synchronous infinite loops inside same-tab iframes still share the browser renderer thread (documented explicitly as authority-not-availability isolation), mitigated by the `<= 4` per-tab frame ceiling, outer Host `Close` chrome, `15 s` async init timeout, and zero cold-history auto-resurrection.
