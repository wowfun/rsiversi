# rsi-plugin-receipts

Neutral, standing cold tool-receipt storage and recovery crate (`rsi.plugin.receipts`).

## Ownership & Isolation

- **Zero runtime/host coupling**: depends only on `rsi-agent-kernel`,
  `rsi-tools-protocol`, `rsi-files-native-fs`, `rsi-meta`, `serde`, and `sha2`.
  It has no dependency on `rsi-plugin-host`, `node-runtime`, `rsi-process`,
  `rsi-sandbox`, `rsi-extension`, or API layers.
- **Always-on cold recovery**: `PluginReceiptsFactory` publishes
  `ColdReceiptReader` under `PluginToolReceiptReaderContract` in
  `StandardComposition` **before** `rsi-agent-kernel` and independently of
  `rsi.plugin.host`. Cold restart recovery of settled plugin tool outcomes works
  even when external plugins are disabled, host activation fails, or Node is
  absent.
- **Exclusive writer handle**: `ColdReceiptStore` produces scoped
  `ColdToolReceiptSink` handles (`registration_sink` / `unregistered_sink`)
  instantiated exclusively by an active plugin host under
  `{state}/plugin-receipts/<host_id>/<sha256(session_id, effect_id)>.json`
  using no-follow directory handles (`rsi_files_native_fs`) and atomic
  write-sync-rename publication.

## On-Disk Contract

- Envelope schema: `version: 1`, `#[serde(deny_unknown_fields)]`, bounded by
  `MAXIMUM_COLD_RECEIPT_BYTES` (`4.5 MiB` around `4 MiB` `ToolResult`).
- Read verification requires exact equality of `version == 1`, `host_id` matching
  the containing directory name, `session_id`, `effect_id`, `identity`, and
  `registration`. Corrupt, oversized, or mismatched receipts never authorize
  side-effect replay.
- **Multi-host isolation & safe GC**: receipts are partitioned per `<host_id>`.
  Normal tool settlement (`ToolRuntime::commit`), short-circuit settlement
  (`ColdToolReceiptSink::release`), and Kernel crash recovery
  (`PluginToolReceiptReader::release_settled`) delete each settled receipt once
  its `ToolResult` is durably committed to the Store. On startup,
  `PluginReceiptsFactory::activate` sweeps crash-orphaned `.tmp-<pid>-*` staging
  files from dead processes. `ColdReceiptReader::prune_settled` removes only
  confirmed-settled receipts in oldest-mtime-first order (retaining the newest
  `retain_settled_per_host` per host) and sweeps stale `.tmp-*` files while
  never deleting unsettled receipts.
