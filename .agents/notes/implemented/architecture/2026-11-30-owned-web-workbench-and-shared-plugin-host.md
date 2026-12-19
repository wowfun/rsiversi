---
name: Owned Web workbench and shared external plugin host
comment: Decouples RSIversi from DSH bundles and gateways while hosting DSH plugins through rsiversi-dsh
---

## Problem

Shipping the browser and Desktop user interface by unpacking a vendored 37.9 MiB
prebuilt DeepSeek Harness (`dsh`) client tree (`apps/web/vendor/dsh/workbench.tree.gz`)
and serving `window.__DSH_BOOT__` module graphs and Typert `/api/remote.mux`
controllers from a gateway inside [`apps/serve`](../../../../apps/serve/README.md),
alongside an application bridge and `CordisPluginSidecar`,
created three structural liabilities:

1. Main-repository builds, tests, and documentation depended directly on upstream
   `@deepseek-ai/dsh-*` bundle layouts, Typert wire conventions, and Cordis
   profile manifests instead of RSIversi's own versioned [`rsi-api`](../../../../crates/rsi-api/README.md)
   and domain owners.
2. External plugin supervision lived inside `apps/serve` and opened separate
   stdio, loopback HTTP, and per-call loopback WebSocket channels, rather than
   operating as a shared Service-level plugin host over a single
   [`rsi-extension`](../../../../crates/rsi-extension/core/README.md) duplex
   transport usable across CLI, TUI, Headless, native ACP, Web, Desktop, and
   authenticated Serve entrypoints.
3. Single-subscription loopback-only WebSockets in `rsi-api-http` could not
   carry multiplexed browser traffic on production TLS listeners, pushing the
   earlier Web gateway to bypass `rsi-api` dispatch and maintain parallel
   session, workspace-file, upload, and feedback projections.

## Decision

Establish a strict one-way boundary where RSIversi owns its complete Web/Desktop
workbench source, multiplexed API transport, and generic external plugin host
with zero DSH package, protocol, or runtime coupling, while the companion
`rsiversi-dsh` repository maintains installable RSIversi plugin packages
(`@rsiversi/dsh-host` and `@rsiversi/dsh-web`) that let RSIversi users install
and run unmodified third-party DSH plugins.

### Multiplexed API and authoritative domain owners

[`rsi-api-protocol`](../../../../crates/rsi-api/protocol/README.md) (v6) and
[`rsi-api-http`](../../../../crates/rsi-api/http/README.md) expose `/api/v2/mux`
over both loopback `ws://` and production TLS `wss://`, preserving `ApiContext`
(`origin`, `credential_id`, and retirement/revocation tokens), exact JSON number
bytes (`ApiMessage` raw UTF-8 framing without intermediate JS re-serialization),
pull-credit stream backpressure, priority `Control` frame flushing, and
`ApiError::OutcomeUnknown` post-dispatch mutation semantics. Host-wide `Control`
concurrency remains at 16 slots (`16 * 128 KiB` within the 2 MiB Control
`ByteBudget`), with 32 `Data` slots and 64 `Subscription` slots backed by their
64 MiB budgets.

Domain capabilities live exclusively on their authoritative owners:

- [`rsi-media`](../../../../crates/rsi-media/core/README.md) (`rsi-media-api` v4)
  owns both canonical image import (`media/import/2`) and single-pass streaming
  verbatim file publication (`media/publish-file/1` under `{data}/attachments/files/`,
  bounded to 32 MiB per file, 2 GiB / 4,096 objects globally, and 8 Host / 2
  per-device concurrent staging streams).
- [`rsi-session-files`](../../../../crates/rsi/session-files/README.md) (v7)
  owns `ExecutionLease`-gated `.gitignore` directory trees (compiled into
  72-byte NFA bitset rules), streaming text search, and target/generation-scoped
  `@file` reference completion.
- [`rsi-navigation`](../../../../crates/rsi/navigation/README.md) owns shared
  `attention` read/unread state; native `MessageFeedback`
  (`session/change-message-feedback/1`) owns message ratings;
  [`rsi-workspace-review-api`](../../../../crates/rsi/workspace-review-api/README.md)
  owns ephemeral scratch-backed diffs with `Expired` reporting and a
  256 KiB-bounded cross-page unified diff hunk parser; and `session/model-observe/2`
  (`ModelLivePage`) supplies live model attempt previews.
- [`rsi-agent-session-protocol`](../../../../crates/rsi-agent/session-protocol/README.md)
  (Session format 50, `rsi-session-api` v43) provides `rsi.plugin-records` v1, a
  per-producer (`<= 16` producers, `16 MiB` per producer / `64 MiB` total CAS
  segments) domain integrated with `ReferenceCollector`, idle out-of-turn CAS
  appends, and `fact_anchor`-bounded fork retention for plugin-owned records.

### Shared Service plugin host and two-phase Agent hooks

[`NodeRuntimeContract`](../../../../crates/rsi-agent/program/README.md)
(`rsi.node.runtime`, Node `>= 22.18.0`) supplies one validated absolute Node
executable and explicit environment allowlist shared by `rsi.agent.program.runtime`
and [`rsi-plugin-host`](../../../../crates/rsi/plugin-host/README.md)
(`rsi.plugin.host` v1), configured through `ProfileCatalog` (`HostProfileDocument`).

[`rsi-extension`](../../../../crates/rsi-extension/core/README.md)
(`rsi.extension.transport` v3) partitions each direction's single-FIFO slot
space into 64 business slots, 16 finite `Body-Transfer` slots, and 2 control
slots (`ping` and `close`, 246 queued frames total) so 64 concurrent
large-payload calls never deadlock waiting on paged body reads.

`crates/rsi/plugin-host` supervises external plugin hosts with a six-counter
quiescence gate (`enabled_bundles`, `active_calls`, `active_streams_and_upgrades`,
`captured_step_views`, `unresolved_operations`, and `pending_view_releases`),
fencing new captures before draining, holding the complete `Arc<PackageLease>`
closure until process settlement, writing bounded cold-recovery tool receipts
under `{state}/plugin-receipts/`, separating `RequestScopedHandle`,
`BackgroundOwnerHandle`, and `ScopedReaderHandle` reverse-call authorities, and
forwarding explicitly configured `/plugins-http` routes and
`DeepSeekFieldSourceContract` HTTP-2xx field receipts.

[`rsi-agent-executor`](../../../../crates/rsi-agent/executor/README.md) separates
pre-intent `ToolPolicyHook` decisions (`Deny` without `ToolStarted`,
`request_sha256`-bound `AskApproval`, durable `ShortCircuit`, and `Proceed`)
from single-consumption post-start `ToolAround`, records per-contributor
`NamedPromptSection` digests on `StepPrepared`, and awaits bounded serial
`turn_stopping` callbacks before ending a Turn so steered inputs enter the same
Turn.

### Owned Web workbench and companion bridge

[`apps/web`](../../../../apps/web/README.md) builds from repository-owned
TypeScript source (`<= 4.0 MiB` uncompressed `workbench.tree`, `<= 1.2 MiB`
gzipped) over [`WebModuleGraph`](../../../../crates/rsi/web-assets/README.md)
(`rsi-web-assets-api` v4) and `rsi.desktop.bridge` v6 (`rsi.web.control` v5
pre-ready fence). Only `HostProfileDocument`-enabled `web_module` exports enter
the leased graph, pre-rendering `<script id="rsi-web-boot" type="application/json">`
once per published generation, and disabling an executed main-realm script
triggers a clean `reload_required` document reload. Companion `@rsiversi/dsh-web`
implements `window.__ModuleLoader__` as a synchronous adapter shim over
`WebModuleGraph` entries (`abi: "rsi-cjs-v1"`), while
[`rsi-sandbox-local`](../../../../crates/rsi-sandbox/local/README.md) preserves
the Windows `%TEMP%\dsh-acl-locks` cross-process DACL lock invariant.

## Alternatives considered

Retaining `dsh_gateway` and `vendor/dsh/workbench.tree.gz` inside `rsiversi`
would keep a 37.9 MiB binary frontend blob and third-party wire schemas in the
core repository. Inventing separate upload, rating, attention, or `rsi.plugins`
stores would duplicate existing `rsi-media`, `MessageFeedback`, `rsi-navigation`,
and `ProfileCatalog` owners. Renaming Windows `%TEMP%\dsh-acl-locks` would lose
DACL serialization with concurrent external `dsh` processes on the same workspace.

## Consequences

Default Web, Desktop, Serve, CLI, TUI, Headless, and ACP runs execute against one
native Rust service stack with zero `node` child processes when no external
plugin is enabled, zero browser WASM linear memory, and zero IndexedDB draft
storage. `cargo xtask verify-architecture` enforces zero DSH or Cordis coupling
within the [source and bundle boundaries](../../../../crates/tools/rsi-xtask/README.md).
Native CI exercises the real plugin transport with the product. External
packages own their release and compatibility testing.
