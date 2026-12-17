# rsi-plugin-host

Service-level out-of-process plugin host (`rsi.plugin.host` v1) shared by all
RSIversi entrypoints (`cli`, `tui`, `headless`, `acp`, `web`, `desktop`, `serve`).
Default activation is off: both `null` and `{}` prepare `host_id = "default"`
with `enabled_bundles = []`, spawning zero `node` subprocesses and exchanging
zero IPC frames while still publishing `PluginHostReceiptReader`. When
`enabled_bundles` is non-empty, `PluginHostFactory::activate` resolves the
admitted packages from `{data}/packages`, launches a supervised Node child
process over `rsi.extension.transport` v3 (`plugin_host.activate`), pins all
`Arc<PackageLease>`s inside `HostGeneration`, and publishes
`PluginHttpIngressContract`, `DeepSeekFieldSourceContract`, and
`RequestToolSourceContract`; retirement runs `drain_and_retire` so the child
process settles and exits cleanly.

## Principal Isolation

Reverse calls into `ApiDispatch` never reuse a single ambient `Local` or shared
principal across distinct caller classes. Every reverse call binds one of three
explicit handles:

1. `RequestScopedHandle`: bound to the invoking request's authentic
   `CallOrigin` (`Local` or `AuthenticatedDevice`), `browser_owner`, and
   request/device cancellation token. Only an owner (`Local` or the configured
   `browser_owner` device) may invoke system configuration, profile-leaf, or
   credential mutations; ordinary paired devices receive `ApiError::Unauthorized`
   (HTTP `403`) on configuration/credential writes while retaining access to
   shared session operations.
2. `BackgroundOwnerHandle`: non-`Local` `CallOrigin::Device` principal sharing
   `browser_owner` session visibility for background plugin tasks while
   unconditionally denying system configuration, profile-leaf, credential,
   device-admin, and native-addon mutations with `ApiError::Unauthorized`.
3. `ScopedReaderHandle`: read/stream-only principal carrying an independent
   revocation `CancellationToken` and explicit `SessionId` allowlist. A read
   requires one top-level `session_id` in a bounded JSON request. The scoped
   reader checks only that field. Other fields belong to the operation's
   decoder. Mutations and unauthorized sessions are rejected before
   admission. Revocation terminates active streams within `< 50ms`.

An already disconnected peer cannot start a reverse call. After dispatch,
the [API registry](../../rsi-api/README.md) owns each admitted mutation to
completion. Losing its waiter reports `OutcomeUnknown` to the caller. Read
waiters and active streams terminate on caller revocation or peer disconnect,
including when an item is already queued.

## Six-Counter Drain State Machine (`DrainCounters`)

Each host generation pins its resolved `Arc<PackageLease>` set and `ExtensionConnection`
(`rsi.extension.transport` v3) behind six exact counters:

1. `enabled_bundles`
2. `active_calls`
3. `active_streams_and_upgrades`
4. `captured_step_views`
5. `unresolved_operations`
6. `pending_view_releases` (bounded to `<= 256`)

Entering `Draining` atomically sets `desired_active = false` inside the state
lock before checking counters, fencing any new `capture` immediately while
allowing already-captured `CapturedStepView`s to finish tool execution even if
package GC runs concurrently. Dropping a `CapturedStepView` decrements
`captured_step_views` and transitions into `pending_view_releases`, retrying
idempotent view release at `50ms`, `200ms`, and `1s` intervals under a `5s`
drain grace ceiling. Only after all six counters reach zero (or the first five
reach zero and `pending_view_releases` exceeds the `5s` grace ceiling, forcing
child termination) does the host close its `ExtensionConnection` and drop its
`Arc<PackageLease>`s.

## Cold Tool Receipts & DeepSeek Request Fields

Tool policy uses the admitted [invocation](../../rsi-tools/protocol/README.md)
digest for local approval. The worker independently receives the digest of
the canonical argument text alone, excluding the Tool name.

- Settled external plugin tool invocations and pre-intent `ShortCircuit`
  outcomes write bounded JSON receipts under
  `{state}/plugin-receipts/<host_id>/<sha256([session_id, effect_id])>.json`
  using no-follow directory handles (`rsi_files_native_fs`). `ColdReceiptStore`
  issues explicit `registration_sink` and `unregistered_sink` handles, and
  `PluginHostReceiptReader` requires exact `stored.registration == expected`
  equality so `AgentKernel` recovers exact settled outcomes on cold restart even
  when all plugins are disabled while refusing incomplete or mismatched
  registrations (preserving uncertain outcomes without re-executing side effects).
- `PluginHostFieldSource` implements `DeepSeekFieldSource` over the existing
  `rsi.extension.transport` v3 connection (`deepseek.fields.prepare` /
  `deepseek.fields.accept` / `deepseek.fields.abandon`), confirming pending
  prefixes upon HTTP 2xx headers on both `/responses` and `/chat/completions`.
- Authenticated HTTP/Webhook/WebSocket ingress under
  `/plugins-http/<host_id>/<plugin_slug>` enforces per-route access policies
  (`OwnerOnly`, `AuthenticatedDevice`, `PublicWebhook` with `Cookie` stripping,
  `16 req/min` per-IP token bucket, and `1 MiB` body cap; `8 MiB` regular body
  cap; `16` concurrent HTTP requests and `8` WebSocket upgrades per host),
  transferring request and response bodies above `128 KiB` over the dedicated
  `plugin.body.read` fragment-pull lane (`<= 512 KiB` per fragment) so
  advertised body limits fit strictly within the `1 MiB` extension frame cap.
