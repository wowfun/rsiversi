# rsi-workspace-plugins

Owner of workspace-local `.rsi/plugins/<plugin_id>/` discovery, content-hashed
Settings approval (`rsi.workspace-plugins`), delivery-time single-read closure
verification, and two-phase graduation over [`rsi-workspace-plugins-api`](../workspace-plugins-api/README.md).

## Security & Durability Contract

1. **Inert Bounded Discovery (`ExecutionLocation::Local` only)**:
   - Opens `<workspace>/.rsi/plugins` via [`rsi-files-native-fs`](../../rsi-files/native-fs/README.md)
     no-follow directory handles, ignoring dot-prefixed entries (`.stage-<nonce>`, `.git`),
     rejecting symlinks, Windows reparse points, subdirectories, and undeclared files.
   - Bounds each scan to `<= 32` plugins, `<= 8` flat depth-1 files per plugin,
     `plugin.json <= 64 KiB` validated *before* reading `view.json` (`<= 128 KiB`),
     `index.js` (`<= 256 KiB`), or `style.css` (`<= 64 KiB`), and `<= 4 MiB`
     aggregate bytes per scan. Unapproved workspace files never execute during scan.
2. **Canonical Closure Digest & Delivery-Time Single-Read Verification**:
   - `ContentSha256` hashes `(format_version = 1, raw_plugin_json, kind, sorted [(rel_path, exact_bytes)])`
     across every regular file in `<workspace>/.rsi/plugins/<plugin_id>/`.
   - Every `load/1` opens `<plugin_id>` no-follow, reads bounded file bytes into
     memory once, computes `ContentSha256`, verifies `(WorkspaceId, ExecutionLocation::Local, PluginId) -> (ApprovedContentSha256, ApprovedCapabilities, enabled = true)`
     in [`rsi-settings`](../../rsi-settings/README.md) (`rsi.workspace-plugins`),
     and serves those exact in-memory buffers without re-reading disk. Any content
     or capability drift—even a same-size edit with restored `mtime` loaded without
     `Rescan`—fails closed with `approval_required`.
3. **Owner-Only Approval & Two-Phase Graduation**:
   - Both `set-approval/1` and `graduate/1` enforce [`ConfigurationAccess`](../configuration-access/README.md)
     on `ApiContext::credential_origin()` (`CallOrigin::Local` or granted owner
     device; paired non-owner devices receive `403 Unauthorized`).
   - Graduation serializes per-workspace writes, reclaims stale `.stage-*` trees,
     writes and `sync_all`s private files inside `.rsi/plugins/.stage-<nonce>`,
     atomically renames `.stage-<nonce>` into `<plugin_id>`, and then commits the
     approval record via Settings CAS. Interruption before rename leaves an ignored
     `.stage-<nonce>` reclaimed on the next graduation; interruption after rename
     leaves an intact `ApprovalRequired` plugin directory without deleting user files.
