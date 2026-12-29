# rsi-service-lifecycle

`rsi-service-lifecycle` is the sole authoritative owner of native Host process
ownership records, leases, local endpoint naming, stale-endpoint cleanup, and
the typed Lifecycle v1 graceful-stop protocol for the standard RSI product.

## Trust boundary

Offline installation and removal tools (`rsi-installation`, `rsi-uninstall`)
must inspect active ownership, coordinate graceful shutdown, and clean stopped
endpoints **without** composing the product Host or linking `rsi-host`, Rhai,
or HTTP listeners. Separating lifecycle primitives below `rsi-service-host`
keeps that trust boundary explicit:

- **Durable record ownership**: `owner.json` schema 4 (`HostOwnerMetadata`),
  the frozen Lifecycle v1 projection (`LifecycleIdentity`), `InstallationOrigin`
  provenance, `ServiceHostPaths`, and the three-home `owner.lock` /
  `startup.lock` leases (`HostOwnerLease`, `HostStartupLease`) are defined and
  version-checked in one place. Read up to 16 KiB from the opened owner
  file, including any growth during the bounded read. Reserve space for
  an ordinary complete record before reading.
- **Authoritative local endpoint naming & cleanup**: Unix socket paths
  (`host.sock` and sibling control/service endpoints), Windows named-pipe
  derivations, native peer authentication (`LocalServiceListener`,
  `connect_local_service`), staged socket publication (`PublishedSocket`), and
  inode/home-authority-checked `cleanup_stopped_endpoints` live solely here so
  no second endpoint naming convention can diverge. On Unix each listener
  verifies the effective owner and directory type when binding. Create
  missing directories privately and repair mode 0700 only where needed.
  An explicit runtime root keeps the caller's permissions.
  Lifecycle v1 and named plugin listeners share the same owner lease,
  sibling publication and same-user admission. The listener owns its
  endpoint name and keeps the lease through cleanup. A connection hands
  the protocol its native client or server stream directly.
- **Typed Lifecycle v1 control handshake**: `LifecycleOperation::{Status, Stop}`
  over the 16 KiB length-prefixed JSON peer-authenticated control stream,
  `stop_gracefully`, `force_stop`, `SERVICE_HOST_DRAIN_TIMEOUT`, and
  `SERVICE_HOST_STOP_TIMEOUT` live here.

[`rsi-service-host`](../service-host/README.md) depends downward on this crate
to serve HTTP local APIs, HTTP diagnostics, Meta lifecycle plugin factories,
and approval/question brokers, re-exporting these lifecycle types for product
consumers.
