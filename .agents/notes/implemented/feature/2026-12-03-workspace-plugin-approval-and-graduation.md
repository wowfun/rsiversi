---
name: Delivery-hashed workspace plugins and two-phase surface graduation
comment: Adds inert .rsi/plugins discovery, delivery-time single-read ContentSha256 verification, owner-only Settings approval, and two-phase graduation
---

## Problem

Live `SessionSurfaces` (`ui_mount`) are intentionally non-durable in-memory state so cold session history never auto-resurrects stale or hung surfaces. Operators need an explicit way to graduate useful live surfaces into durable `<workspace>/.rsi/plugins/<plugin_id>/` packages without letting unapproved repository files execute on clone, allowing paired non-owner devices to write or approve workspace code, racing `mtime`-spoofed edits between discovery and delivery, or leaving half-written directories on crash.

## Decision

1. **Inert Bounded Discovery (`ExecutionLocation::Local` only)**: Introduce [`rsi-workspace-plugins`](../../../../crates/rsi/workspace-plugins/README.md) and [`rsi-workspace-plugins-api`](../../../../crates/rsi/workspace-plugins-api/README.md) (`v1`). `workspace-plugins/list/1` scans `<workspace>/.rsi/plugins/` via [`rsi-files-native-fs`](../../../../crates/rsi-files/native-fs/README.md) no-follow handles, ignoring dot-prefixed entries (`.stage-<nonce>`, `.git`), rejecting symlinks, reparse points, subdirectories, and undeclared files, validating `plugin.json` (`<= 64 KiB`) *before* reading `view.json` (`<= 128 KiB`), `index.js` (`<= 256 KiB`), or `style.css` (`<= 64 KiB`), and capping scans at `<= 32` plugins, `<= 8` files per plugin, and `<= 4 MiB` total bytes.
2. **Canonical Closure Digest & Delivery-Time Single-Read Verification**: `ContentSha256` hashes `(format_version = 1, raw_plugin_json, kind, sorted [(rel_path, exact_bytes)])`. Every `workspace-plugins/load/1` call opens `<plugin_id>` no-follow, reads all declared files into memory once, computes `ContentSha256`, verifies `(WorkspaceId, ExecutionLocation::Local, PluginId) -> (ApprovedContentSha256, ApprovedCapabilities, enabled = true)` in [`rsi-settings`](../../../../crates/rsi-settings/README.md) (`rsi.workspace-plugins`), and returns those exact in-memory buffers without re-reading disk. Same-size edits with restored `mtime` loaded without `Rescan` fail closed with `approval_required`.
3. **Owner-Only Approval, Two-Phase Graduation & Session-Less Mounting**: Both `set-approval/1` and `graduate/1` require `ConfigurationAccess` on `ApiContext::credential_origin()` (`403 Unauthorized` on paired non-owner devices). Graduation serializes per-workspace writes, reclaims stale `.stage-*` trees, `sync_all`s private files inside `.rsi/plugins/.stage-<nonce>`, atomically publishes `<plugin_id>`, and commits Settings CAS. Approved workspace plugins mount in [`apps/web`](../../../../apps/web/README.md) even when `activeSessionId === null` (`prefill_prompt` active; session-bound actions returning `no_active_session`), survive session switches within the same `WorkspaceId`, and unmount immediately across workspace switches, disablement, or hash drift.

## Alternatives considered

- **Caching discovered file digests by `(size, mtime)`**: Rejected because git checkouts, archive extraction, or deliberate edits can preserve file size and `mtime`, bypassing approval checks; reading bounded `<= 448 KiB` plugin files once at delivery time is sub-millisecond and eliminates TOCTOU races completely.
- **Allowing any authenticated paired device to graduate or approve `.rsi/plugins/`**: Rejected because graduating writes executable files into the local workspace and approving grants execution trust; both mutations require Host owner authority.

## Consequences

- Cloning an untrusted repository with `.rsi/plugins/` remains completely inert until the Host owner inspects and approves the exact `ContentSha256` and capability set in Settings.
- Crashes before atomic directory rename leave dot-prefixed `.stage-<nonce>` directories ignored by discovery and reclaimed automatically on the next graduation, while crashes after rename leave intact `ApprovalRequired` files without data loss.
