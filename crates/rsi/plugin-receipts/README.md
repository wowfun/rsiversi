# rsi-plugin-receipts

Neutral, standing cold tool-receipt storage and recovery crate (`rsi.plugin.receipts`).

## Ownership & Isolation

- **Runtime isolation**. Storage uses the Kernel receipt contract, the Session
  and Tool protocols and the no-follow filesystem boundary.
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
  using [Native Files](../../rsi-files/native-fs/README.md) throughout. A host ID
  must name one normal directory component. Creation follows no aliases and
  syncs each newly created parent entry. Publication syncs the private file
  before replacement and the host directory after replacement on Unix.
  Staging names are process-wide. An occupied name belongs to another write or a prior process with a reused PID.
  Publication selects another name without touching that file.

## On-Disk Contract

- The version 1 envelope rejects unknown fields. Encoding and decoding
  enforce `MAXIMUM_COLD_RECEIPT_BYTES` (4.5 MiB) for the whole envelope.
  The [ToolResult decoder](../../rsi-tools/protocol/README.md) validates
  the result while reading the envelope.
- Read verification requires exact equality of `version == 1`, `host_id` matching
  the containing directory name, `session_id`, `effect_id`, `identity`, and
  `registration`. Corrupt, oversized, or mismatched receipts never authorize
  side-effect replay.
- **Multi-host isolation & safe GC**: receipts are partitioned per `<host_id>`.
  Normal tool settlement (`ToolRuntime::commit`), short-circuit settlement
  (`ColdToolReceiptSink::release`), and Kernel crash recovery
  delete the matched receipt once its `ToolResult` is durably committed
  to the Store. Recovery carries a one-shot release for the matching host
  and filename. A different host can have the same Session and effect
  coordinates. Its receipts remain untouched. On startup,
  `PluginReceiptsFactory::activate` sweeps crash-orphaned `.tmp-<pid>-*` staging
  files from other PIDs under the exclusive Service owner lease.
  `ColdReceiptReader::prune_settled` considers only
  receipt names of the form `<64 lowercase hex digits>.json` and leaves unrelated
  files alone. It removes confirmed-settled receipts oldest first, retaining the
  newest `retain_settled_per_host` per host by the modification time of the file
  it read. With zero retention, it removes settled entries as they are found
  without reading modification times. It also sweeps stale staging files.
