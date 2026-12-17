# rsi-workspace-plugins

Owner of workspace-local `.rsi/plugins/<plugin_id>/` discovery, content-hashed
Settings approval (`rsi.workspace-plugins`), delivery-time single-read closure
verification, and two-phase graduation over [`rsi-workspace-plugins-api`](../workspace-plugins-api/README.md).

## Security & Durability Contract

1. **Inert Bounded Discovery (`ExecutionLocation::Local` only)**:
   - Opens `<workspace>/.rsi/plugins` via [`rsi-files-native-fs`](../../rsi-files/native-fs/README.md)
     no-follow directory handles, ignoring dot-prefixed entries (`.tmp-stage-<nonce>`, `.backup-<id>`, `.git`),
     rejecting symlinks, Windows reparse points, subdirectories, and undeclared files.
   - Bounds each scan to `<= 256` visited dentries (`truncated: true` if exceeded or `> 32` plugins),
     `<= 32` plugins, `<= 8` flat depth-1 files per plugin,
     `plugin.json <= 128 KiB` validated *before* reading `view.json` (`<= 128 KiB`),
     `index.js` (`<= 256 KiB`), or `style.css` (`<= 64 KiB`), and `<= 4 MiB`
     aggregate bytes per scan. `list/1` and `observe/1` return verified inline
     `loaded` payloads directly for `Approved` plugins without extra round trips.
     Unapproved workspace files never execute during scan.
   - A direct load or approval opens only the requested plugin. If its directory
     is missing, it can recover that name from its own interrupted backup.
     Discovery finds pending backups during the same bounded directory walk as
     ordinary entries. A live directory takes precedence. Only graduation
     cleans up superseded backups and abandoned staging directories.
2. **Canonical Closure Digest & Delivery-Time Single-Read Verification**:
   - `ContentSha256` hashes `(format_version = 1, raw_plugin_json, kind, sorted [(rel_path, exact_bytes)])`
     across every regular file in `<workspace>/.rsi/plugins/<plugin_id>/`.
   - Every `list/1`, `observe/1`, and `load/1` opens `<plugin_id>` no-follow, reads bounded file bytes into
     memory once, computes `ContentSha256`, verifies `(WorkspaceId, ExecutionLocation::Local, PluginId) -> (ApprovedContentSha256, ApprovedCapabilities, enabled = true)`
     in [`rsi-settings`](../../rsi-settings/README.md) (`rsi.workspace-plugins`),
     and serves those exact verified in-memory buffers without re-reading disk.
     A bounded in-process verified closure cache (`<= 64` entries, `<= 4 MiB` total
     by source size) shares an immutable `SurfacePayload` between listings, observers
     and direct loads with the same `ContentSha256`. Each scan validates the manifest
     and checks the declared file set before opening payload files. A cache hit
     after hashing those files needs no payload parsing or copy. Approval still
     comes from live Settings. Any content or capability drift—even a same-size edit with
     restored `mtime` loaded without `Rescan`—produces a new `ContentSha256` and fails
     closed with `approval_required`.
   - The observation reads one approval snapshot per inventory. After the initial
     offer, each scan uses the snapshot that satisfied the Settings wait. Slow
     readers can skip intermediate revisions. The [API handoff](../../rsi-api/protocol/README.md)
     admits the next item before scanning. Replies and domain errors charge
     encoded bytes as they are written, up to the registered response limit.
     The [API registry](../../rsi-api/README.md) owns subscription admission
     and slot release. Remote workspaces finish after one unsupported inventory.
     On cancellation, a file read in progress can finish without publishing
     another item.
3. **Owner-Only Approval & Crash-Safe Two-Phase Graduation**:
   - Both `set-approval/1` and `graduate/1` acquire and retain [`ConfigurationAccess`](../configuration-access/README.md)
     `ConfigurationLease`s across the entire mutation on `ApiContext::credential_origin()`
     (`CallOrigin::Local` or granted owner device; paired non-owner devices receive `403 Unauthorized`).
   - Discovery and direct loads consult the matching approval in the validated
     Settings snapshot. Edits change only the addressed user record. Disabling
     retains the capabilities from that same revision. Identical edits leave
     the revision untouched. Forgetting the final approval clears the user
     section. Enabling still checks the current files before deciding whether
     an edit is necessary.
   - Graduation pins the live revision matching `expected_revision`. The writer
     borrows its payload through staging, including declarative actions and
     sandbox props. It serializes per-workspace writes, recovers any interrupted
     `.backup-<id>` directories and
     reclaims stale `.tmp-stage-*` trees and writes private files inside
     `.rsi/plugins/.tmp-stage-<nonce>`. Generated manifest and view JSON use
     the same compact encoding as the surface limits. Module and stylesheet
     bytes pass through unchanged. The writer syncs and reader-validates the
     staged files, then moves any existing `<plugin_id>` to
     `.backup-<plugin_id>`. Both this move and the publication of the staged
     directory use the retained plugins directory and require a vacant
     destination. A backup appearing after recovery aborts the move and
     remains untouched. The writer then `sync_all`s
     `.rsi/plugins`, removes `.backup-<plugin_id>`, and commits the approval record
     via Settings CAS.
