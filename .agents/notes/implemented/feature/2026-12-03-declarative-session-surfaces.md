---
name: Host-owned declarative SessionSurfaces and ui_mount tools
comment: Adds bounded non-durable SessionSurfaces (8 MiB ByteBudget, <= 8 per Session, <= 32 across Host) reusing rsi-ui-protocol UiView directly
---

## Problem

Phase 1 of the malleable generative workbench requires agent turns to publish rich interactive inspection and workflow cards (`ui_mount` and `ui_unmount`) scoped to a `SessionId` and shared across attached tabs without introducing a second ad-hoc declarative UI schema, leaking stale surfaces across session switches or cold history reopens, or exhausting Host memory.

## Decision

Introduce [`rsi-session-surfaces`](../../../../crates/rsi/session-surfaces/README.md) and [`rsi-session-surfaces-api`](../../../../crates/rsi/session-surfaces-api/README.md) (`v1`) as the Host-owned in-memory surface owner:

1. **Direct `rsi-ui-protocol` Reuse & Upfront `ByteBudget` Reservation**: Declarative surfaces reuse [`rsi-ui-protocol`](../../../../crates/rsi/ui-protocol/README.md)'s closed `UiView` (`<= 128 KiB` complete envelope, `<= 256` elements, `<= 32` actions, `<= 64 KiB` action bindings) paired with closed Host actions (`prefill_prompt`, `open_diff`, `copy_text`). `SessionSurfaces` reserves exact encoded bytes from a shared `8 MiB` Host-wide `ByteBudget` **before** materializing or mutating state, bounded to `<= 8` surfaces per `SessionId` and `<= 32` surfaces across the Host.
2. **Plan-Mode Exclusion & Explicit Publication Receipt**: `SessionSurfaceToolsFactory` registers `ui_mount` and `ui_unmount` in Agent scope while keeping both excluded from Plan-mode `DEFAULT_ALLOWED_TOOLS` in [`rsi-agent-plan-policy`](../../../../crates/rsi-agent/plan-policy/README.md). `ui_mount` returns `{ surface_id, revision, published: true, attached_observers }` (caching `(SessionId, EffectId)` replays and incrementing `revision` on in-place replacements), while `ui_unmount` enforces optional `expected_revision` optimistic concurrency (`stale_surface_revision`).
3. **Strict Non-Durable Lifecycle & Cold-History Inertness**: `SessionRetirementCleanup` releases retired Sessions' surfaces and `ByteBudget` reservations immediately; Session forks start empty; [`apps/web`](../../../../apps/web/README.md) observes live snapshots through the [Session surfaces subscription](../../../../crates/rsi/session-surfaces-api/README.md) and clears live surfaces on session switches and disconnects. Cold history reopen never populates live surfaces—trajectory history renders past declarative `ui_mount` calls as read-only snapshots and `sandbox_esm` records as inert placeholders.

## Alternatives considered

- **Inventing a bespoke JSON widget tree for `ui_mount`**: Rejected because `rsi-ui-protocol::UiView` already enforces flat, bounded, XSS-free presentation primitives (`text`, `code`, `field`, `input`, `button`) and `128 KiB` wire validation.
- **Rehydrating live `SessionSurfaces` from durable Session `Fact` history on reopen**: Rejected because replaying historical surfaces on cold reopen resurrects stale UI state and creates an availability trap once executable sandbox frames are enabled; durable persistence belongs exclusively to explicit workspace graduation (`.rsi/plugins/`).

## Consequences

- Multi-tab clients attached to an active `SessionId` converge on the same bounded `SessionSurfacesSnapshot` while each tab retains independent local dismissal and dock focus controls.
- `32 * 128 KiB = 4 MiB` worst-case declarative occupancy leaves `4 MiB+` guaranteed headroom inside the `8 MiB` Host `ByteBudget` for opaque-origin `sandbox_esm` surfaces without wire contract churn.
