# Renderer hosting

The `/document/` shell boots and hot-swaps client modules through
[`WebModuleGraph`](../../../crates/rsi/web-assets/README.md) (`rsi-web-assets-api`
v4) using the non-executing JSON manifest injected into
`<script id="rsi-web-boot" type="application/json">` on initial load and live
manifest transitions thereafter.

Only `HostProfileDocument`-enabled `web_module` exports enter the leased module
graph under immutable `/document/modules/<revision>/<package>/<file>` URLs
(`abi: "rsi-esm-v1"` or synchronous `abi: "rsi-cjs-v1"` with 3-argument CommonJS
`factory(require, module, module.exports)` support). Activated modules receive a
live `PluginClientContext` (`slots`, `controller`, `mux`, `bridge`) to mount UI
into `SlotRegistry` outlets (`conversation.composer.toolbar`, `sidebar.right.tab`,
and transcript/dock extensions). Adding, updating, or disabling `web_module`
entries disposes module cleanup hooks and `<link rel="stylesheet">` tags in place
without forcing a page reload; `reload_required: true` is reserved for document
CSP (`trusted_inline_styles`) transitions.
