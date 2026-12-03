# rsi-session-surfaces

Live, in-memory Session-scoped generative surfaces (`ui_mount` and `ui_unmount`)
shared across attached workbench clients over [`rsi-session-surfaces-api`](../session-surfaces-api/README.md).

`SessionSurfaces` owns an `8 MiB` Host-wide `ByteBudget` reserved **before**
materializing or publishing any surface, bounded to at most `8` active surfaces
per `SessionId` and `32` active surfaces across the Host. Excess mounts fail
upfront with `Capacity` while preserving all existing surfaces.

Declarative surfaces reuse [`rsi-ui-protocol`](../ui-protocol/README.md)'s
closed `UiView` (`<= 128 KiB` complete envelope, `<= 256` elements, `<= 32`
actions, `<= 64 KiB` action bindings) with closed Host actions (`prefill_prompt`,
`open_diff`, `copy_text`)—introducing no second declarative dialect.

`SessionSurfaceToolsFactory` registers `ui_mount` and `ui_unmount` in Agent
scope (excluded from Plan-mode `DEFAULT_ALLOWED_TOOLS`):
- `ui_mount` returns `{ surface_id, revision, published: true, attached_observers }`,
  explicitly distinguishing Host memory publication (`published: true`) from
  client DOM attachment (`attached_observers`). Exact `(SessionId, EffectId)`
  replays return the cached receipt without incrementing `revision`; subsequent
  mounts on the same `surface_id` replace in place and increment `revision`.
- `ui_unmount` accepts an optional `expected_revision`; a mismatch fails with
  `stale_surface_revision` and retains the newer surface.
- Session retirement/purge drops all surfaces for that `SessionId` and releases
  its `ByteBudget` reservation immediately; Session forks start empty; client
  detach/reattach re-observes live Host surfaces; cold history reopen and Host
  restarts never populate live `SessionSurfaces`.
