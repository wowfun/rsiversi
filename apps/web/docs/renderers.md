# Renderer hosting

The `/document/` shell boots client modules through
[`WebModuleGraph`](../../../crates/rsi/web-assets/README.md) (`rsi-web-assets-api`
v4) using the non-executing JSON manifest injected into
`<script id="rsi-web-boot" type="application/json">`.

Only `HostProfileDocument`-enabled `web_module` exports enter the leased module
graph under immutable `/document/modules/<revision>/<package>/<file>` URLs
(`abi: "rsi-esm-v1"` or synchronous `abi: "rsi-cjs-v1"`). Pre-boot theme CSS
tokens apply synchronously so light and dark palettes render without a flash of
unstyled content. Disabling an already-executed main-realm module sets
`reload_required: true` so active documents perform a clean page reload.
