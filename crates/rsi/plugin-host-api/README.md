# rsi-plugin-host-api

Thin versioned wire contract (`rsi-plugin-host-api` v1) exposing bounded query,
owner-gated mutation, and pure observation streams against an active
[`rsi-plugin-host`](../plugin-host/README.md) runtime generation over the
standard `ApiRegistrarContract` / `/api/v2/mux` transport.

## Operations & Default-Deny Admission

All operations require `OperationAccess::Credential` (unconditionally denying
`CallOrigin::Ingress`) and enforce Rust-side authorization **before** sending
any RPC frame to the supervised child process:

1. `plugin-host/query/1` (`Data`, `Read`):
   - Bounded read-only query (`endpoint`, `payload`, optional `session_id`).
   - Only endpoints explicitly listed in the active host's
     `public_read_endpoints` allowlist (empty by default) are permitted for
     non-owner paired devices.
   - Any unlisted endpoint requires the Host owner (`CallOrigin::Local` or a
     device owning the configured browser slot via
     `DeviceAdministration::owns_managed_slot`); paired non-owner devices are
     rejected with `ApiError::Unauthorized` before entering the child process.
2. `plugin-host/invoke/1` (`Data`, `Mutation`):
   - **Default-deny owner gate**: unconditionally requires the Host owner
     (`CallOrigin::Local` or verified `browser_owner` credential; shared session
     identity or ordinary paired devices always receive `ApiError::Unauthorized`
     before touching the child process).
   - Issues a host-owned opaque `request_id` bound to
     `(host_generation_id, request_id, caller_origin, cancellation)` in
     `HostReverseRouter::request_handles()` for the exact lifetime of the
     request, revoking and removing it automatically on completion or drop.
3. `plugin-host/observe/1` (`Subscription`, `Read`):
   - Pure read-only observation stream bound to `(caller, host_generation)` via
     bounded `PluginStreamHub` channels (zero polling, bounded 64-item queue).
   - Any topic not explicitly listed in `public_observe_topics` (empty by
     default — management and installation log streams are never exposed to
     paired non-owner devices) requires the Host owner before touching the child.
   - Reconnecting resumes observation with an optional `cursor` and never
     replays mutations.

The API registry cancels reads on caller revocation, registration retirement
or disconnect. It supervises subscriptions even when the consumer is not
polling. The plugin adapter adds the active generation's drain signal
to that supervision, so a backpressured observer cannot hold a draining
generation open. Snapshot events precede pushed events. Both paths use the
same response limits. An observation starts only after the child replies with
an object whose optional `initial_events` is an array and optional `done` is a
boolean. A malformed reply fails the open before delivering any events.

Ownership starts before awaiting the child's reply. Cancellation, timeout or
an invalid reply releases the hub slot and requests best-effort child cleanup
just like dropping a live stream. A completed snapshot needs no close request.
Once the generation starts draining, shutdown owns child cleanup.

## Cold-Start Zero Overhead

`PluginHostApiFactory` activates cleanly even when `rsi.plugin.host` has
`runtime = None` (zero Node subprocesses). When no runtime is active, owner
authorization is still checked first and authorized requests return
`ApiError::Unavailable`.

The underlying Rust↔Node `plugin_host.api_*` and `plugin.stream.*` frame
contract is owned authoritatively by
[`rsi-plugin-host`](../plugin-host/README.md#extension-transport-v3-frame-contract).
