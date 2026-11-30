---
name: Owned Web workbench and shared external plugin host
comment: Decouples RSIversi from DSH bundles and gateways while hosting DSH plugins through rsiversi-dsh
---

## Problem

RSIversi currently ships its browser and Desktop user interface by unpacking a
vendored 37.9 MiB prebuilt DeepSeek Harness (`dsh`) client tree
(`apps/web/vendor/dsh/workbench.tree.gz`) and serving DSH `0.2.3-alpha.3`
`window.__DSH_BOOT__` module graphs and Typert `/api/remote.mux` controllers
from an 18.7k-line gateway inside [`apps/serve`](../../../../apps/serve/README.md),
alongside a 9.8k-line `application` bridge and `CordisPluginSidecar`.

That coupling creates three structural liabilities:

1. Main-repository builds, tests, and documentation depend directly on upstream
   `@deepseek-ai/dsh-*` bundle layouts, Typert wire conventions, and Cordis
   profile manifests instead of RSIversi's own versioned [`rsi-api`](../../../../crates/rsi-api/README.md)
   and domain owners.
2. External plugin supervision (`application` + `CordisPluginSidecar`) lives
   inside `apps/serve` and opens separate stdio, loopback HTTP, and per-call
   loopback WebSocket channels, rather than operating as a shared Service-level
   plugin host over a single [`rsi-extension`](../../../../crates/rsi-extension/README.md)
   duplex transport usable across CLI, TUI, Headless, native ACP, Web, Desktop,
   and authenticated Serve entrypoints.
3. Single-subscription loopback-only WebSockets in `rsi-api-http` cannot carry
   multiplexed browser traffic on production TLS listeners, which originally
   pushed the Web gateway to bypass `rsi-api` dispatch and recreate parallel
   session, workspace-file, upload, and feedback projections.

## Proposal

Establish a clean one-way boundary where RSIversi owns its complete Web/Desktop
workbench source, multiplexed API transport, and generic external plugin host
with zero DSH package, protocol, or runtime coupling, while the companion
`rsiversi-dsh` repository maintains installable RSIversi plugin packages
(`@rsiversi/dsh-host` and `@rsiversi/dsh-web`) that let RSIversi users install
and run unmodified third-party DSH plugins.

### Multiplexed API and authoritative domain owners

Extend [`rsi-api-protocol`](../../../../crates/rsi-api/protocol/README.md) (v6)
and [`rsi-api-http`](../../../../crates/rsi-api/http/README.md) with `/api/v2/mux`
over both loopback `ws://` and production TLS `wss://`, preserving
`ApiContext` (`origin`, `credential_id`, and retirement/revocation tokens),
exact JSON number bytes (`ApiMessage` raw UTF-8 framing without intermediate JS
re-serialization), pull-credit stream backpressure, priority `Control` frame
flushing, and `ApiError::OutcomeUnknown` post-dispatch mutation semantics. Keep
Host-wide `Control` concurrency at 16 slots so worst-case `16 * 128 KiB` calls
fit within the existing 2 MiB Control `ByteBudget`, with 32 `Data` slots and 64
`Subscription` slots backed by their existing 64 MiB budgets.

Consolidate domain capabilities on their single authoritative owners instead of
parallel gateway controllers:

- [`rsi-media`](../../../../crates/rsi-media/README.md) (`rsi-media-api` v4)
  owns both canonical image import (`media/import/2`) and streaming verbatim
  file publication (`media/publish-file/1` under `{data}/attachments/files/`,
  bounded to 32 MiB per file, 2 GiB / 4,096 objects globally, and 8 Host / 2
  per-device concurrent staging streams).
- [`rsi-session-files`](../../../../crates/rsi/session-files/README.md) (v7)
  owns `ExecutionLease`-gated `.gitignore` directory trees, streaming text
  search, and target/generation-scoped `@file` reference completion.
- [`rsi-navigation`](../../../../crates/rsi/navigation/README.md) retains sole
  ownership of shared `attention` read/unread state; native `MessageFeedback`
  (`session/change-message-feedback`) retains sole ownership of message ratings;
  [`rsi-workspace-review`](../../../../crates/rsi/workspace-review/README.md)
  retains ephemeral scratch-backed diffs with `Expired` reporting and a
  256 KiB-bounded cross-page unified diff hunk parser; and `session/model-observe`
  v2 (`ModelLivePage`) supplies live model attempt previews.
- [`rsi-agent-session-protocol`](../../../../crates/rsi-agent/session-protocol/README.md)
  (Session format 42, `rsi-session-api` v43) adds `rsi.plugin-records`, a
  per-producer (`<= 16` producers, `16 MiB` per producer / `64 MiB` total CAS
  segments) domain integrated with `ReferenceCollector`, idle out-of-turn CAS
  appends, and `fact_anchor`-bounded fork retention for genuinely plugin-owned
  records (`action-cards/decision`, `/feedback` remarks, hook logs, and delivery
  cursors).

### Shared Service plugin host and two-phase Agent hooks

Extract [`NodeRuntimeContract`](../../../../crates/rsi-agent/program/README.md)
so `rsi.agent.program.runtime` and `crates/rsi/plugin-host` (`rsi.plugin.host`
v1) share one validated absolute Node executable and explicit environment
allowlist, configured through `ProfileCatalog` (`HostProfileDocument`).

`rsi-extension` (`rsi.extension.transport` v3) partitions each direction's
single-FIFO slot space into 64 business slots, 16 finite `Body-Transfer` slots,
and 2 control slots (`ping` and `close`) so 64 concurrent large-payload calls
cannot deadlock waiting on paged body reads.

`crates/rsi/plugin-host` supervises external plugin hosts with a six-counter
quiescence gate (`enabled_bundles`, `active_calls`,
`active_streams_and_upgrades`, `captured_step_views`, `unresolved_operations`,
and `pending_view_releases`), fencing new captures before draining, holding the
complete `Arc<PackageLease>` closure until process settlement, writing bounded
cold-recovery tool receipts under `{state}/plugin-receipts/`, separating
`RequestScopedHandle`, `BackgroundOwnerHandle`, and `ScopedReaderHandle`
reverse-call authorities, and forwarding explicitly configured `/plugins-http`
routes and `DeepSeekFieldSourceContract` HTTP-2xx field receipts.

[`rsi-agent-executor`](../../../../crates/rsi-agent/executor/README.md) separates
pre-intent `ToolPolicyHook` decisions (`Deny` without `ToolStarted`,
`request_sha256`-bound `AskApproval`, durable `ShortCircuit`, and `Proceed`)
from post-start `ToolAround` (`ToolContinuation`), records per-contributor
prompt digests on `StepPrepared` (`StepPrompt::Assembled`), and awaits serial
`turn-stopping` callbacks before ending a Turn so steered inputs enter the same
Turn.

### Owned Web workbench and companion bridge

Build `apps/web` from repository-owned TypeScript and React 19 source (`<= 4.0 MiB`
uncompressed `workbench.tree`, `<= 1.2 MiB` gzipped) over `WebModuleGraph`
(`rsi-web-assets-api` v4) and `rsi.desktop.bridge` v6 (`rsi.web.control` v5
pre-ready check). Only `HostProfileDocument`-enabled `web_module` exports enter
the leased graph, and disabling an executed main-realm script triggers a clean
`reload_required` document reload. `@rsiversi/dsh-web` implements
`window.__ModuleLoader__` as a synchronous adapter shim over `WebModuleGraph`
entries (`abi: "dsh-cjs-v1"`), bridging DSH client slots and multi-occurrence
conversation renderers into the native workbench while preserving the Windows
`%TEMP%\dsh-acl-locks` cross-process lock invariant in `rsi-sandbox-local`.

## Alternatives considered

Retaining `dsh_gateway` and `vendor/dsh/workbench.tree.gz` inside `rsiversi`
keeps a 37.9 MiB binary frontend blob and DSH-specific Typert/Cordis schemas in
the core repository. Deleting `dsh_gateway` and `application` before a vertical
slice passes across all entrypoints would break intermediate builds, Desktop
WebView integration, and `DeepSeekFieldSourceContract` consumers. Inventing
separate upload, rating, attention, or `rsi.plugins` stores would duplicate
existing `rsi-media`, `MessageFeedback`, `rsi-navigation`, and `ProfileCatalog`
owners. Renaming Windows `%TEMP%\dsh-acl-locks` would lose DACL serialization
with concurrent external `dsh` processes on the same workspace.

## Acceptance criteria

1. `/api/v2/mux` passes quota, priority-control (`cancel` `p95 <= 50 ms` on
   loopback / `<= 100 ms` on TLS under slow stream load), lossless `u64::MAX` /
   decimal JSON framing, and `ApiError::OutcomeUnknown` recovery tests on both
   loopback HTTP/1.1 and production TLS in Chromium and Firefox.
2. `media/publish-file/1`, `rsi-session-files` v7, `rsi-workspace-review`
   256 KiB-bounded cross-page diff parsing, `ModelLiveDecoder`, native
   `MessageFeedback`, and `rsi.plugin-records` pass unit, persistence, fork,
   purge, and quota/cleanup tests.
3. `rsi-extension` v3 and `rsi-plugin-host` pass multi-principal (`Owner`,
   `Device`, revocable `ScopedReader`), lost-reply / disabled-plugin cold tool
   receipt recovery, six-counter drain + `PackageStore` GC, two-phase tool
   policy/continuation, attributed `StepPrepared`, and same-turn `turn-stopping`
   steering tests, plus default zero-dependency peer tests in the main repo.
4. `apps/web` builds within the 4.0 MiB uncompressed / 1.2 MiB gzipped budget,
   passes all `fixtures/rsi/web-product/*` probes and Linux `rsi-desktop`
   WebKitGTK verification (`verify.py`), rejects incompatible `web` / `desktop`
   / extension versions before readiness, and runs with zero `node` child
   processes when no external plugin is enabled.
5. Non-skippable `rsi-integration` verification passes against pinned DSH
   `841f76d3c519` across all seven public entrypoints (`cli`, `tui`, `headless`,
   `acp`, `web`, `desktop`, and `serve`), including an unmodified packed
   multi-occurrence UI renderer plugin, `/plugins-http` webhook/WS upgrade,
   `DeepSeekFieldSource` HTTP-2xx acceptance on Chat and Responses, clean-home
   `PATH`-free startup, `allowBuilds` re-approval, live DeepSeek turn
   verification, and native Windows concurrent ACL lock verification.
6. After Phase 6 cutover, `cargo xtask verify-architecture` enforces zero DSH
   dependency or lexical coupling outside the six documented allowlist files
   (`rsi-sandbox-local` lock docs/code, `vendor/pulldown-cmark` MIT provenance,
   and the historical `rsi-meta` note link), and this note transitions to
   `implemented/` while `2026-11-29-native-dsh-web-gateway-and-on-demand-sidecar.md`
   is archived.

## Risks

Main-realm browser plugins share the document origin and Desktop bridge trust;
the UI and profile configuration must state that enabling a package executes
trusted local/same-origin code and requires a document reload on disable.
Maintaining coexistence of legacy and replacement paths through Phase 5 requires
disciplined wiring (such as dual `DeepSeekFieldSource` support) until the
Phase 6 file-level cutover removes the superseded modules in one verified pass.
