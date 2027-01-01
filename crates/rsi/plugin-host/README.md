# rsi-plugin-host

Service-level out-of-process plugin host (`rsi.plugin.host` v1) shared by all
RSIversi entrypoints (`cli`, `tui`, `headless`, `acp`, `web`, `desktop`, `serve`).
Default activation is off: both `null` and `{}` prepare `host_id = "default"`
with `runtime = None`, spawning zero `node` subprocesses and
exchanging zero IPC frames. Cold tool-receipt recovery is owned independently by
[`rsi-plugin-receipts`](../plugin-receipts/README.md) (`rsi.plugin.receipts`),
registered before `rsi-agent-kernel` so recovery remains available even when
`rsi.plugin.host` is disabled or fails activation. When
`runtime` (`RuntimePackageBinding`) is present, `PluginHostFactory::activate`
resolves the outer package **once** from `{data}/packages`, locks its exact
`digest` into `HostGeneration` and any `web_export` (`EnabledWebModuleSpec::pinned_digest`),
passes `process_config` exclusively to `plugin_host.activate` (physically isolated
from `web_export.web_public_config`), launches the supervised Node child process
over `rsi.extension.transport` v3, and publishes `PluginHttpIngressContract`,
`PluginWebModulesContract` (signaling host-owned `trusted_inline_styles = true`
only when `runtime.web_export` is configured; headless runtimes never relax
browser style CSP, and `PluginWebModulesChanged` synchronizes active Web
listeners and workbench graphs on every publication and withdrawal),
`DeepSeekFieldSourceContract`, and
`RequestToolSourceContract`; retirement runs `drain_and_retire` so pending
approvals withdraw on generation retirement, active WebSockets close with
`1012 Service Restart`, and the child process settles and exits cleanly.

The active tool source retains only the generation's tool replacement policy.
Allowed presets share one immutable set of replacement names. An empty set
or a preset excluded by `replace_tools_in_presets` supplies no replacement.
The ingress and runtime contracts own their respective route and public
access lists. The Web module owner receives the resolved runtime digest and
only the public export configuration.

## Ingress Capabilities & Route Binding

- Unauthenticated public routes are never auto-exposed by child metadata; they
  must be operator-admitted in `PluginHostConfig.admitted_public_routes` with an
  admission-time closed `SubmitIngressTurnGrant` (`slug`, `grant`) bound to
  `(host_generation_id, route_generation_id, bound_route_id, ingress_id)`.
  Configuration validation rejects duplicate `slug` or `ingress_id`, empty
  `allowed_workspaces`, `max_turns_per_hour == 0`, or
  `max_sandbox == danger-full-access`. Async post-HTTP submissions enter the
  Session owner directly via `SessionTurnIngressContract` (never through general
  `ApiDispatch`) under `CallOrigin::Ingress`, where the Session owner enforces
  registered local workspace containment, optional preset binding, and real
  effective non-`DangerFullAccess` sandbox policy.
- Extra authenticated `OwnerOnly` prefixes (for example `/sidebar`) must be
  operator-admitted in `PluginHostConfig.admitted_authenticated_prefixes` and
  pass `RESERVED_NATIVE_PREFIXES` validation (including `/modules` and `/assets`
  so `/document/` subpaths cannot be shadowed) prior to child registration.
- `PluginHttpIngress` binds each incoming request or WebSocket upgrade atomically
  once (`ResolvedPluginDispatch`).
  Initial registration takes the intersection with admitted prefixes. Later
  `plugin.routes.update` calls reject the whole update on any unauthorized
  prefix. Both publish route bindings and ingress capabilities together. Unchanged routes retain their IDs and rate windows. Removing or
  changing access revokes the old binding.
  The Host splits WebSocket reading and writing so server pushes can proceed during a pending
  `plugin_host.ws_open` or `plugin_host.ws_frame` call. Replies and pushes
  share a 64-frame queue per socket. Each upgrade owns its registration until
  disconnect, cancellation or revocation. Route changes and generation drain
  interrupt pending calls and stalled writes. Closing uses `1013 Try Again Later`
  on slot exhaustion and `1012 Service Restart` on retirement, with a 200 ms
  deadline for best-effort shutdown when the peer is unresponsive.
- `HostReverseRouter` also hosts bounded observation streams (`PluginStreamHub`
  via `plugin.stream.emit` / `plugin.stream.end`, max 64 concurrent streams, 64
  queued events per stream) for [`rsi-plugin-host-api`](../plugin-host-api/README.md)
  and explicit per-item host-mediated credential reads (`plugin.credentials.read`,
  requiring an active owner `request_id` and membership in
  `PluginHostConfig.authorized_credentials`, empty by default). Request completion,
  device revocation or peer disconnection cancels a pending credential read.
  These checks apply at the Host API boundary. See `SAFETY.md` for the OS
  process trust boundary.
- `PluginHostConfig` optionally declares `public_read_endpoints` and
  `public_observe_topics` (both empty by default) for non-owner read-only
  admission in `rsi-plugin-host-api`; every unlisted endpoint or topic defaults
  to owner-only in Rust before entering the child process.

## Extension Transport v3 Frame Contract

All Rust↔Node frames travel over one `rsi.extension.transport` v3 duplex
connection (`1 MiB` frame cap; payloads above `128 KiB` spill to
`plugin.body.read` in `<= 512 KiB` fragments). Unknown methods return an
extension remote error; request payloads use closed JSON (`deny_unknown_fields`).

### Rust → Node (`plugin_host.*` and `deepseek.fields.*`)

| Method | Request payload | Reply payload | Notes |
|---|---|---|---|
| `plugin_host.activate` | `{ host_id, generation, runtime, process_config, admitted_public_routes, admitted_authenticated_prefixes }` | `{ routes?: { <slug>: "owner_only" \| "authenticated_device" \| "public_webhook" }, authenticated_prefixes?: string[] }` | `10s` timeout; child declarations are intersected against operator allowlists |
| `plugin_host.capture_view` | `{ view_id, session_id, cwd, agent_preset, model, reserved_tools }` | `{ tools, prompt_sections?, instructions?, merge_prompt_sections?, middleware?, middleware_applies_to_application_tools?, has_turn_stopping? }` | Captures per-step tool/middleware snapshot pinned by `DrainCounters` |
| `plugin_host.release_view` | `{ view_id }` | `{ ok: true }` | Idempotent release retried at `50ms`, `200ms`, `1s` up to `5s` drain grace |
| `plugin_host.tool_policy` | `{ view_id, session_id, effect_id, tool_name, arguments, request_sha256 }` | `{ decision: "proceed" \| "deny" \| "require_approval" \| "short_circuit", ... }` | Fenced to `(generation, view_id)`; approvals withdraw on retirement |
| `plugin_host.invoke_tool` | `{ view_id, registration, arguments }` | structured tool outcome or plain JSON | Writes cold receipt before returning to executor |
| `plugin_host.turn_stopping` | `{ view_id, session_id }` | `{ ok: true }` | Optional turn-stopping callback |
| `plugin_host.http_request` | `{ plugin, method, path, query, headers, is_owner, bound_route_id, route_generation, ingress_id, body_base64 \| body_paged }` | `{ status, headers?, body_base64? \| body_paged? }` | `Cookie` stripped on `public_webhook`; `1 MiB` webhook / `8 MiB` regular body cap |
| `plugin_host.ws_open` | `{ ws_id, plugin, path, query, headers, is_owner, bound_route_id, route_generation }` | `{ ok?: true }` | Best-effort open notification |
| `plugin_host.ws_frame` | `{ ws_id, plugin, path, text \| binary_base64 }` | `{ reply_text? }` | Runs concurrently with outbound `plugin.ws.send` pushes |
| `plugin_host.ws_close` | `{ ws_id, plugin, path, restart }` | `{ ok?: true }` | `200ms` best-effort close notification |
| `plugin_host.api_query` | `{ request_id, host_generation, endpoint, payload, session_id, is_owner }` | JSON value | `120s` timeout; cancels on caller revocation |
| `plugin_host.api_invoke` | `{ request_id, host_generation, endpoint, payload, session_id, is_owner }` | JSON value | Owner-only in Rust; `120s` timeout (`OutcomeUnknown` on expiry) |
| `plugin_host.api_observe_open` | `{ stream_id, host_generation, topic, payload, cursor, is_owner }` | `{ initial_events?: Value[], done?: bool }` | `15s` timeout; paired with `plugin.stream.emit`/`end` |
| `plugin_host.api_observe_close` | `{ stream_id }` | `{ ok?: true }` | `200ms` best-effort notification sent on stream end or drop |
| `deepseek.fields.prepare` / `accept` / `abandon` | provider request field preparation / HTTP 2xx accept / abandon | accepted field patch or `{ ok: true }` | Bound to active generation |

### Node → Rust (`plugin.*`)

| Method | Request payload | Reply payload | Notes |
|---|---|---|---|
| `plugin.body.read` | `{ token, offset }` | `{ offset, data }` (base64, `<= 512 KiB`) | Pulls staged HTTP request bodies above `128 KiB` |
| `plugin.ws.send` | `{ ws_id, text \| binary_base64 }` | `{ ok: true }` | Bounded 64-item outbound queue per socket |
| `plugin.ws.close` | `{ ws_id, code?, reason? }` | `{ ok: true }` | Default code `1000` |
| `plugin.routes.update` | `{ routes?, prefixes? }` | `{ route_generation }` | Serialized diffing swap intersected against operator allowlists |
| `plugin.ingress.submit` | `{ host_generation, route_generation, bound_route_id, ingress_id, workspace, session_id, message_id, text, agent_preset_id? }` | `{ ok: true, receipt }` | Dispatched via `SessionTurnIngressContract` under `CallOrigin::Ingress` |
| `plugin.stream.emit` | `{ stream_id, event }` | `{ ok: true }` | Backpressured into `PluginStreamHub` (64-item channel) |
| `plugin.stream.end` | `{ stream_id }` | `{ ok: true }` | Closes and unregisters observation stream |
| `plugin.credentials.read` | `{ owner, slot, request_id }` | `{ secret, source }` | Requires active owner `request_id` AND authorized `CredentialRef` |
| `plugin.host.reverse_call` | `{ request_id, operation, shape, payload }` | `{ ok: true, result }` | Scoped to active `RequestScopedHandle`; enforces owner-only config mutation fence |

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

If publishing any Local service or registering the retirement callback fails,
activation drains the started generation before returning the error. An
already occupied optional slot keeps its existing provider.

Entering `Draining` atomically sets `desired_active = false` inside the state
lock before checking counters. It fences new captures, withdraws pending
approvals and closes observations and WebSockets so they can release their
drain counters. Already-captured `CapturedStepView`s can finish tool execution
even if package GC runs concurrently. Dropping a `CapturedStepView` decrements
`captured_step_views` and transitions into `pending_view_releases`, retrying
idempotent view release at `50ms`, `200ms`, and `1s` intervals under a `5s`
drain grace ceiling. Only after all six counters reach zero (or the first five
reach zero and `pending_view_releases` exceeds the `5s` grace ceiling, forcing
child termination) does the host close its `ExtensionConnection` and drop its
`Arc<PackageLease>`s.

## Cold Tool Receipts & DeepSeek Request Fields

Configuration checks the [receipt host ID](../plugin-receipts/README.md)
before using it in a storage path or HTTP route.

Tool policy uses the admitted [invocation](../../rsi-tools/protocol/README.md)
digest for local approval. The worker independently receives the digest of
the canonical argument text alone, excluding the Tool name. The policy
request contains that text and the corresponding ordered value. Invocation
uses the original key order. Each worker envelope owns its payload.

- Settled external plugin tool invocations and pre-intent `ShortCircuit`
  outcomes write bounded JSON receipts via [`rsi-plugin-receipts`](../plugin-receipts/README.md)
  (`ColdReceiptStore` under `{state}/plugin-receipts/<host_id>/<sha256([session_id, effect_id])>.json`).
  `ColdReceiptReader` is registered permanently before `rsi-agent-kernel` and
  requires exact `stored.registration == expected` equality so `AgentKernel`
  recovers exact settled outcomes on cold restart even when all plugins are
  disabled or Node is absent while refusing incomplete or mismatched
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
