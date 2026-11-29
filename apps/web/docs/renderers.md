# Renderer hosting

The `/document/` shell boots client modules through `window.__ModuleLoader__`
and the precomputed `WebBootGraph` injected into `globalThis.__DSH_BOOT__`.

Bootstrap and application client bundles are concatenated into immutable
`/plugins/??...&rev=...` combo scripts bounded to at most 3,072 URL bytes per
batch, accompanied by offset-adjusted v3 index source maps. Pre-plugin theme
CSS variables and font-family rules are injected synchronously into `<head>` and
`<body>` before module activation so light/dark palettes render without a flash
of unstyled content.

Live `pluginEvents/follow` streams deliver updated `WebBootGraph` revisions
whenever synced UI settings change or when third-party Cordis client bundles are
enabled or disabled through the on-demand plugin sidecar.
