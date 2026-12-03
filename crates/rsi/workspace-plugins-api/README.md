# rsi-workspace-plugins-api

Portable `v1` wire contract (`rsi-workspace-plugins-api`) for `.rsi/plugins/<plugin_id>/`
discovery, delivery-verified loading, owner-only content approval, and two-phase
graduation of live [`rsi-session-surfaces`](../session-surfaces/README.md) surfaces:

- `workspace-plugins/list/1` (`OperationAccess::Authenticated`, `Data`, `Read`):
  inert bounded scan of `<workspace>/.rsi/plugins/` on `ExecutionLocation::Local`
  workspaces (`<= 32` plugins, `<= 8` flat depth-1 regular files per plugin,
  `<= 4 MiB` total bytes per scan, ignoring dot-prefixed entries such as `.stage-*`).
- `workspace-plugins/load/1` (`OperationAccess::Authenticated`, `Data`, `Read`):
  delivery-time single-read closure verification computing `ContentSha256` over
  `(format_version = 1, raw_plugin_json, kind, sorted [(rel_path, exact_bytes)])`,
  verifying `(WorkspaceId, ExecutionLocation::Local, PluginId)` approval in Settings,
  and returning those exact in-memory buffers without re-reading disk.
- `workspace-plugins/set-approval/1` (`OperationAccess::Credential`, `Control`, `Mutation`):
  owner-only (`CallOrigin::Local` or granted owner device; `403 Unauthorized` on
  paired non-owner devices) content-hash approval and enablement toggle.
- `workspace-plugins/graduate/1` (`OperationAccess::Credential`, `Data`, `Mutation`):
  owner-only two-phase graduation (`.stage-<nonce>` atomic directory publish +
  Settings CAS) of a live Session surface into `.rsi/plugins/<plugin_id>/`.
