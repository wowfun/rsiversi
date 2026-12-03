---
name: Leased two-predecessor WebModuleGraph v5 live delivery and serialized client loader
comment: Ships live /document/ module-graph offers, two-predecessor lease retention, pure content digests, and atomic client rollback
---

## Problem

[`WebModuleGraph`](../../../../crates/rsi/web-assets/README.md) previously injected `<script id="rsi-web-boot" type="application/json">` only on initial `/document/` HTML loads without a leased `/api/v2/mux` subscription for already open tabs, stamped `entry_sha256` from `fs::metadata` modification timestamps rather than file bytes, retained only a single retiring generation (causing overlapping fast and paused tabs to hit `Capacity` on back-to-back refreshes), and compared revision-embedded `entry_url` strings in [`module-loader.ts`](../../../../apps/web/src/kernel/module-loader.ts) so every unchanged module unmounted and re-imported on each unrelated publication while partial `SlotRegistry` registrations leaked if `activate` threw.

## Decision

1. Bump [`rsi-web-assets-api`](../../../../crates/rsi/web-assets-api/README.md) from `v4` to `v5` with `web-assets/observe-modules/1` and `web-assets/commit-modules/1`, capped at `16` concurrent listener-scoped observations and backed by `displayed` plus `pending` `ModuleGraphLease`s. Legacy `v4` web packages fail admission before HTTP listener readiness, and legacy mux callers receive `ProtocolMismatch`.
2. Replace `fs::metadata` timestamps in [`module_graph.rs`](../../../../crates/rsi/web-assets/src/module_graph.rs) with pure content SHA-256 digests (`entry_sha256`, `module_digest` over ABI, ordered asset paths, exact bytes, and canonical `config`, plus `core_sha256` over `trusted_inline_styles` and `workbench_files`), build `WebBootManifest` from a single immutable `Arc<ModuleGraphGeneration>` snapshot, and retain `1 current + up to 2 leased retiring + 1 candidate` generations (`MAX_RETIRING_GENERATIONS = 2`) within the `64 MiB` `ByteBudget`. Excess publications while `2` retiring generations remain leased return `AssetError::Capacity` without invalidating displayed assets, while [`workbench.rs`](../../../../apps/serve/src/workbench.rs) queues and auto-retries pending refreshes on `lease_released`; reconnecting tabs holding unretained `displayed_revision`s immediately receive `reload_required = true`.
3. Serialize `applyBootManifest` in [`module-loader.ts`](../../../../apps/web/src/kernel/module-loader.ts) via a FIFO queue, preserve mounted modules whose `abi` and `module_digest` are unchanged across revisions, and tag candidate activations with a fresh `pluginGenerationId` in [`slots.ts`](../../../../apps/web/src/kernel/slots.ts) so any `register-then-throw` failure calls `slots.discardGeneration`, removes candidate `<link>` tags, preserves displayed modules, and settles `commit-modules(accept: false)`.

## Alternatives considered

- **Polling `/document/` HTML on a timer**: Rejected because unleased HTML polling can race module chunk fetches against `PackageStore` garbage collection and adds steady-state background traffic.
- **Unbounded retiring generations**: Rejected because adversarial or stuck tabs could pin unbounded `PackageLease`s and exhaust memory; capping retiring slots at `2` within the `64 MiB` `ByteBudget` handles fast and paused tabs cleanly while bounding worst-case retention.

## Consequences

- Open browser tabs hot-mount, hot-update, and hot-dispose `HostProfile` `web_module` packages in place without reloading `/document/` or tearing down unchanged sibling modules.
- Failed candidate module activations roll back cleanly without leaking orphaned UI contributions or stylesheets, and stale reconnecting tabs reconcile deterministically via `reload_required`.
