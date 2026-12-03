# Renderer hosting

The `/document/` shell boots and hot-swaps client modules through
[`WebModuleGraph`](../../../crates/rsi/web-assets/README.md) (`rsi-web-assets-api`
v5) using the non-executing JSON manifest injected into
`<script id="rsi-web-boot" type="application/json">` on initial load and live
leased `web-assets/observe-modules/1` / `web-assets/commit-modules/1` offers
over `/api/v2/mux` thereafter.

Only `HostProfileDocument`-enabled `web_module` exports enter the leased module
graph under immutable `/document/modules/<revision>/<package>/<file>` URLs
(`abi: "rsi-esm-v1"` or synchronous `abi: "rsi-cjs-v1"` with 3-argument CommonJS
`factory(require, module, module.exports)` support). `GovernedModuleLoader`
serializes `applyBootManifest` transitions in a FIFO queue, preserves already
mounted modules whose `abi` and content `module_digest` are unchanged across
generation revisions, and tags each candidate module activation with a fresh
`pluginGenerationId` so any `register-then-throw` failure rolls back partial
`SlotRegistry` contributions (`slots.discardGeneration`) and candidate
`<link rel="stylesheet">` tags before sending `commit-modules(accept: false)`.
`SlotRegistry` keys contributions by `(pluginGenerationId, contributionId)` and
tracks `activeSessionId` from one central workbench store subscription across
initial load, session creation, workspace switches, forks, and manual selection
so stale action callbacks become inert immediately on unmount or session change.
Reconnecting observers send their `displayed_revision` and
`displayed_core_sha256`; unretained stale revisions or `core_sha256` transitions
(`trusted_inline_styles` or core workbench changes) trigger a clean reload.
