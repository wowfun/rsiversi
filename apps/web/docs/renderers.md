# Renderer hosting

The `/document/` shell boots and hot-swaps client modules through
[`WebModuleGraph`](../../../crates/rsi/web-assets/README.md) (`rsi-web-assets-api`
v5) using the non-executing JSON manifest injected into
`<script id="rsi-web-boot" type="application/json">` on initial load and live
leased `web-assets/observe-modules/1` / `web-assets/commit-modules/1` offers
over `/api/v2/mux` thereafter.

Only `HostProfileDocument`-enabled `web_module` exports enter the leased module
graph under immutable `/document/modules/<module_digest>/<package>/<file>` URLs
(`abi: "rsi-esm-v1"` or synchronous `abi: "rsi-cjs-v1"` with 3-argument CommonJS
`factory(require, module, module.exports)` support). Module IDs must be unique
within a boot or replacement manifest. The loader checks every ID and module
digest before loading a stylesheet or activating a candidate module.
`GovernedModuleLoader` serializes `applyBootManifest` transitions in a FIFO queue, preserves already
mounted modules whose `abi` and content `module_digest` are unchanged across
generation revisions, and tags each candidate module activation with a fresh
`pluginGenerationId` so any `register-then-throw` failure rolls back partial
`SlotRegistry` contributions (`slots.discardGeneration`) and candidate
`<link rel="stylesheet">` tags before sending `commit-modules(accept: false)`.
`SlotRegistry` keys contributions by `(pluginGenerationId, contributionId)`.
Registering the same key replaces its previous contribution. Each disposer
owns only its registration or mount. Calling it again leaves a replacement
intact. The registry tracks `activeSessionId` from the workbench store across
initial load, session creation, workspace switches, forks, and manual selection
so stale action callbacks become inert immediately on unmount or session change.
Each slot exposes an ordered snapshot and notifies its subscribers when its
entries change. Moving a contribution publishes both slot snapshots before
notifying either outlet. A composer contribution keeps its mounted controls,
draft and focus while peers change within the same Session.
The single root slot `sidebar.settings` shows the first ordered settings
launcher below the footer actions. It receives `{wide}` and remounts when the
sidebar switches between expanded and rail width. Closing the compact drawer
releases the launcher. The built-in Settings button returns when the last
contribution leaves. The Settings keyboard command remains available.

General Settings renders the ordered root list `settings.general.group`.
Each group supplies its visible heading and body. The Preferences group hosts
`settings.general.item`, with language at order 0, appearance at 10 and font
sizes at 11. The following groups accept rows at
`settings.general.group.<group>.item`. Chat experience (`display`, 20)
precedes Interaction and shortcuts (`interaction`, 30), Notifications
(`notifications`, 40), Data management (`data`, 50) and Version and updates
(`updates`, 60). Keyboard shortcuts use row order 20. Packaged clients show
their embedded Web release version at row order 101. Builds without a
version omit that row. Built-in headings and cards appear when a row
renders content and disappear when their last row becomes empty.
Contributions mount while General is visible. Adding or removing a peer
preserves the other controls, focus and unsaved input. Leaving General
releases its groups and rows.

While Settings is open, `settings.header` supplies the content of its heading
and `settings.close` supplies the accessible label of its close icon. Each uses the
first ordered root contribution. The heading names both the dialog and its
tab list. The button owns dismissal and keyboard focus. Contributions supply
accessible, non-interactive content. The localized defaults return when the
contributions leave, and closing Settings releases both mounts.

The ordered root list `settings.action` holds header controls before Close.
`settings.navigation.action` holds controls after the settings tabs for
navigating to other workbench pages. Both sets of actions stay mounted
across section changes. Each contribution owns its
accessible name and operation. Removing a focused action returns focus to
Close. Closing Settings releases the actions.

The root list slot `sidebar.footer.action` shows plugin actions above Settings.
Contributions receive `wide: true` in the expanded sidebar or mobile drawer
and `wide: false` in the rail. Switching between rail and expanded layouts
remounts the actions with the new props. Closing the drawer unmounts them.
Changing Sessions leaves visible root actions mounted. Each contribution owns
the accessible label and keyboard behavior of its control.

The root list slot `sidebar.panellist.actions` adds ordered actions to the
sidebar More menu after its built-in actions. It is mounted only while the
menu is open. Each contribution renders a named, focusable `role="menuitem"`
control. The menu provides arrow-key navigation. When a plugin removes a
focused action, focus moves to the first built-in menu action. Owner props expose the
customizable panel `entries` (`id`, localized `label`, `pinned`) and
`onOpen(id)`, `onPinnedChange(id, pinned)`, and `onDismiss()`. The scheduled
reminders panel has ID `tasks`. Opening a panel preserves its pin state.

The root list slot `shell.overlay` spans the workbench. Its contributions stay
mounted across Session, panel and viewport changes. Only their rendered
elements receive pointer input. Contributions own their dialog labels, focus
and dismissal, and their disposers run when the generation or workbench closes.
The single root slot `shell.bottom` displays the first ordered contribution in
a full-width row below the panes. Its content determines the row height. An
empty slot occupies no space. Changing Sessions or viewport size preserves the
mounted control. An open compact drawer makes the row inert until it closes.
Declarative cards keep their controls and focus through appearance changes.
Their published Session revision or approved workspace content digest identifies
the view and its action bindings. Color changes apply through the stylesheet.
Reconnecting observers send their `displayed_revision` and
`displayed_core_sha256`; unretained stale revisions or `core_sha256` transitions
(`trusted_inline_styles` or core workbench changes) trigger a clean reload.

## Opaque-origin `/plugin-sandbox.html` execution frames

Ephemeral `sandbox_esm` [`SessionSurfaces`](../../../crates/rsi/session-surfaces/README.md)
mount `<iframe sandbox="allow-scripts" referrerpolicy="no-referrer" src="/plugin-sandbox.html#instance=<id>&nonce=<128bit_hex>">`
under `DocumentPolicy::SandboxLocal` (`Origin === "null"`, `connect-src 'none'`,
`img-src data: blob:`). Because `window.parent.postMessage(..., exactOrigin)` into an
opaque-origin frame fails target-origin matching unless `"*"` is used, bootstrap uses
a child-first single-use `(instanceId, nonce)` handshake:
1. `/plugin-sandbox.html` derives `servedOrigin = new URL(window.location.href).origin`
   (`http:` or `https:`) and posts `rsi.sandbox.hello { version: 1, instanceId, nonce }`
   to `window.parent` with `targetOrigin = servedOrigin`.
2. The parent verifies `event.source === iframe.contentWindow`, exact `(instanceId, nonce)`,
   and single-use state before transferring `[port2]` via `rsi.sandbox.init`.
3. Each tab admits at most `4` active `sandbox_esm` frames (synchronous infinite
   loops share the renderer thread; frames enforce authority isolation rather than
   CPU-thread availability), enforces a `15 s` async initialization deadline
   (`Surface did not initialize` with manual `Retry Mount` / `Close`), destroys the
   frame immediately on any post-bootstrap `iframe` `load` navigation or `> 64 KiB`
   pre-`JSON.parse` / `> 32 msg/s` `MessagePort` violation, runs identically on
   Web and Desktop under opaque-origin `/plugin-sandbox.html` isolation, checks
   incoming/outgoing `MessagePort` byte bounds with a zero-allocation UTF-8 byte
   counter (zero `TextEncoder.encode` ceremony in parent or child frame), restores
   keyboard focus to the active dock tab or prompt composer when an active surface
   closes or unmounts, requires one-time per-mount operator confirmation before
   `workspace_read_text`, and never resurrects frames from historical Session
   facts on reload.
