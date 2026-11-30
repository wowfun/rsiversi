---
name: Native DSH Web gateway and on-demand Cordis plugin sidecar
---

## Problem

Maintaining two distinct Web compositions introduced avoidable memory, latency
and persistence overhead. The native Web track compiled a second `rsi-meta`,
Profile and `rsi-gui` runtime to WebAssembly inside a browser Dedicated Worker,
retaining a 32 MiB frame arena and executing three sequential IndexedDB draft
transactions (~430 KB across 45 turns) on every prompt submission. Meanwhile,
the companion `market` track spawned a permanent Node.js and Cordis WebServer
process (~150–220 MiB RSS) even when zero third-party plugins were enabled,
adding a loopback HTTP and IPC proxy hop to every live conversation turn.

## Decision

Converge Web and Desktop onto one native Rust gateway in
[`apps/serve`](../../../../apps/serve/README.md) serving a zero-WASM,
zero-IndexedDB-draft static DeepSeek Harness browser launcher and verified
`workbench` payload tree built by [`apps/web`](../../../../apps/web/README.md).
Retire the browser WebAssembly Worker (`apps/web-worker`), shared browser GUI
crate (`crates/rsi/gui`) and WASM transport client (`crates/rsi-api/browser-client`),
while keeping native TUI presentation intact in
[`apps/terminal`](../../../../apps/terminal/README.md) over
[`rsi-ui`](../../../../crates/rsi/ui/README.md) and
[`rsi-workbench-ui`](../../../../crates/rsi/workbench-ui/README.md).

`rsi-serve` natively serves the document, `window.__DSH_BOOT__` module graph,
prebuilt client bundles, `/api` unary Connection RPCs, `/api/remote.mux`
WebSocket streams, `$events` notifications/waterfalls, workspace file search,
inline `@file` reference candidates (`fileReferences/list`), attachments and
workspace-change diffs directly from `rsi.exe` on both loopback ticket listeners
(`rsi web` / `rsi desktop`) and configured authenticated Serve listeners
(`rsi serve --assets`). Listener readiness requires verified workbench boot
assets unless an explicit custom `rsi.web.application` owns `/document`; custom
applications execute their configured process unless `dsh_runtime` explicitly
opts into the hybrid DSH gateway. Native HTTP, WebSocket and sidecar forwarding
preserve the caller's actual authenticated device and revocation lifetime
separately from the shared Session principal. When no third-party Cordis
bundle is enabled and no Marketplace staging operation is running, zero
`node` processes exist.

When third-party Cordis plugins are enabled in the managed profile or a
Marketplace package mutation (`install`, `enable`, `update`, or registry
inspection) begins, `rsi-serve` lazily activates the isolated Node/Cordis
plugin sidecar (`rsiversi-dsh`), splices dynamic client module descriptors,
routes, Remote endpoints and Agent tool/hook bindings into the running gateway,
and terminates and reaps the `node` process back to zero once the last
third-party bundle is disabled or uninstalled and in-flight work settles. This
advances the browser and sidecar boundary proposed in
[native Standard plugins](../../proposed/architecture/2026-11-10-native-dsh-runtime.md).

## Alternatives considered

Retaining the WASM Worker with smaller buffer pools leaves duplicate Rust
session projection state and WASM linear-memory growth inside Chromium on
multi-turn transcripts. Keeping a resident Node WebServer with lower V8 heap
flags still pays ~120–150 MiB of idle runtime memory and a double loopback hop
for users running zero third-party plugins. Translating third-party Cordis
packages to custom Rust ABI shims would break binary compatibility with
unmodified published DSH plugins.

## Consequences

Default Web and Desktop runs execute with zero `node` processes, zero browser
WASM linear memory and zero per-turn IndexedDB draft writes. Browser memory and
per-turn visible latency match or beat the single-process reference while keeping
service RSS at native Rust levels (~25–42 MiB). Unmodified third-party DSH
plugins continue to install, activate, render client slots and execute Agent
tools on demand through the supervised Cordis sidecar.
