# rsi-session-surfaces

Live, in-memory Session-scoped generative surfaces (`ui_mount` and `ui_unmount`)
shared across attached workbench clients over [`rsi-session-surfaces-api`](../session-surfaces-api/README.md).

`SessionSurfaces` owns an `8 MiB` Host-wide `ByteBudget` reserved **before**
materializing or publishing any surface, bounded to at most `8` active surfaces
per `SessionId` and `32` active surfaces across the Host. Excess mounts fail
upfront with `Capacity` while preserving all existing surfaces.

The Host validates each mount before taking the publication lock. The
[accepted size](../session-surfaces-api/README.md), replay decision and
revision belong to one publication. The lock covers the replay lookup,
reservation and state update. A replay takes no second reservation.
Readers and late observers share the latest immutable snapshot. Publishing
a change shares every unchanged surface with the preceding snapshot.
The budget covers active surfaces. A reader can still hold an earlier
snapshot while encoding its response.

Each subscription reads the current snapshot and then coalesced changes.
The watch channel owns the live observer count. Its read guard never escapes
the snapshot lookup. The [API registry](../../rsi-api/README.md) bounds
concurrent subscriptions and reserves a delivery slot before encoding an
item against the shared byte pool. A Session read fence invalidates queued
snapshots on tentative close without retaining a Session activity lease.

Declarative surfaces reuse [`rsi-ui-protocol`](../ui-protocol/README.md)'s
closed `UiView` (`<= 128 KiB` complete envelope, `<= 256` elements, `<= 32`
actions, `<= 64 KiB` action bindings) with closed Host actions (`prefill_prompt`,
`open_diff`, `copy_text`)—introducing no second declarative dialect.

Executable `sandbox_esm` surfaces (`rsi-sandbox-v1`) execute inside the opaque-origin
`/plugin-sandbox.html` frame (`DocumentPolicy::SandboxLocal`, `<iframe sandbox="allow-scripts" referrerpolicy="no-referrer">`),
charging `module_js` (`<= 256 KiB`), optional `style_css` (`<= 64 KiB`), `props`
(`<= 64 KiB`), and envelope (`<= 448 KiB` total) to the same `8 MiB` `ByteBudget`
before publication. Sandbox frames provide **authority isolation, not CPU-thread
availability isolation** (same-tab synchronous infinite loops share the browser
renderer thread): each tab caps active `sandbox_esm` frames at `<= 4`, enforces a
`15 s` async initialization budget (`Retry Mount` / `Close`), renders outer
Host-owned `Close` chrome, terminates the frame on any post-bootstrap navigation
`load` event or `> 64 KiB` / `> 32 msg/s` `MessagePort` violation, never
auto-resurrects historical frames on reload, remains runtime-disabled on Desktop,
and gates confined `session-surfaces/read-workspace-text/1` (`<= 64 KiB` no-follow
UTF-8 under the `SessionHeader` workspace lease) behind a one-time per-mount
operator confirmation on non-graduated surfaces. Before opening a file the
Host checks the requested [workspace identity](../session-surfaces-api/README.md)
by comparing the registered location and canonical path with the Session's
coordinates, then admits the local read as one execution operation. The worker retains both
the operation permit and the Session lease until the read settles. A retiring
Session cannot start a queued read or publish its result.

`SessionSurfaceToolsFactory` registers `ui_mount` and `ui_unmount` in Agent
scope (excluded from Plan-mode `DEFAULT_ALLOWED_TOOLS`):
- `ui_mount` returns `{ surface_id, revision, published: true, attached_observers }`,
  explicitly distinguishing Host memory publication (`published: true`) from
  client DOM attachment (`attached_observers`). Exact `(SessionId, EffectId)`
  replays are checked before `ByteBudget` reservation and return the cached
  receipt without incrementing `revision`; subsequent mounts allocate a strictly
  monotonic Host-wide `revision` (never resetting on unmount or idle pruning) and
  update `watch` snapshots via `send_replace` even with zero active observers.
- `ui_unmount` accepts an optional `expected_revision`; a mismatch fails with
  `stale_surface_revision` and retains the newer surface.
- Confirmed Session retirement/purge (`SessionRetirementCleanup`) drops all
  surfaces for that `SessionId` and releases its `ByteBudget` reservation
  immediately (tentative close exits active observer streams with `Unavailable`
  without destroying retained state in case close is aborted); Session forks
  start empty; client detach/reattach re-observes live Host surfaces; cold
  history reopen and Host restarts never populate live `SessionSurfaces`.
