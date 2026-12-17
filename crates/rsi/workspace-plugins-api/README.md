# rsi-workspace-plugins-api

Portable `v2` wire contract (`rsi-workspace-plugins-api`) for `.rsi/plugins/<plugin_id>/`
discovery, delivery-verified loading, owner-only content approval, and two-phase
graduation of live [`rsi-session-surfaces`](../session-surfaces/README.md) surfaces:

- `workspace-plugins/list/1` (`OperationAccess::Authenticated`, `Data`, `Read`):
  inert bounded scan of `<workspace>/.rsi/plugins/` on `ExecutionLocation::Local`
  workspaces (`<= 32` plugins, `<= 256` visited dentries with explicit `truncated`
  flag, `<= 8` flat depth-1 regular files per plugin, `plugin.json <= 128 KiB`,
  `<= 4 MiB` total bytes per scan, ignoring dot-prefixed entries such as `.tmp-stage-*`
  and `.backup-*`), returning verified inline `loaded` payloads for `Approved`
  entries in a single read pass.
- `workspace-plugins/observe/1` (`OperationAccess::Authenticated`, `Subscription`, `Read`):
  delivers an initial `WorkspacePluginsListReply` for `workspace_id`. Further
  snapshots follow committed changes to the `rsi.workspace-plugins` Settings
  namespace, including approvals and graduations from other tabs and devices.
  A remote workspace reports its unsupported location once and ends the stream.
- `workspace-plugins/load/1` (`OperationAccess::Authenticated`, `Data`, `Read`):
  delivery-time single-read closure verification. `ContentSha256` covers
  `(format_version = 1, raw_plugin_json, kind, sorted [(rel_path, exact_bytes)])`.
  Only an exact match of the directory ID, file set and every byte permits
  reuse of a verified digest. Each delivery checks the current
  `(WorkspaceId, ExecutionLocation::Local, PluginId)` approval in Settings.
  Inline and direct results share the same immutable payload in process.
  The wire carries the complete payload in either reply.
- `workspace-plugins/set-approval/1` (`OperationAccess::Credential`, `Control`, `Mutation`):
  owner-only (`CallOrigin::Local` or granted owner device retaining its
  `ConfigurationLease` across execution; `403 Unauthorized` on paired non-owner
  devices) content-hash approval, enablement toggle, or record removal (`remove: true`).
- `workspace-plugins/graduate/1` (`OperationAccess::Credential`, `Data`, `Mutation`):
  owner-only two-phase graduation (`expected_revision` fence, `.tmp-stage-<nonce>`
  pre-validated directory staging, crash-recoverable `.backup-<plugin_id>`
  replacement, `sync_all` durability, + Settings CAS) of a live Session surface
  into `.rsi/plugins/<plugin_id>/`. Admission validates the destination ID
  before Session access. The manifest borrows actions and props for output
  and owns both when decoding untrusted files.
