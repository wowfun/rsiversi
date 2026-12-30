# RSI product architecture

The standard [`rsi`](../README.md) product ships in two fixed build editions
governed by one compile-time composition manifest: the default slim `core`
edition (`serve`, `tui`, `acp`, `mcp`, `web`, `schedule`, `goal`, `plugin-host`
over [`rsi-node-runtime`](../../rsi-node/core/README.md), and core coding
capabilities) and the opt-in `full` edition (single Cargo feature `full`,
adding `lsp`, `extension-agent`, plus Linux `browser`,
`deploy-check`, and `ssh`). Linked factories, `rsi.standard.*` fragments,
shipped Agent presets, `STARTUP_OWNERS`, `product_protocols()` and enhancement
catalog metadata all derive from that single manifest. On Linux, `Local`
execution does not require `ssh` (`rsi.ssh-targets` is optional in `full` and
absent in `core`), and remote SSH Sessions never fall back to `Local`. Any
Profile, preset, or persisted Session referencing a capability absent from the
active edition fails with a typed, recoverable diagnostic error naming the
missing capability and active edition rather than panicking or downgrading.

The standard [`rsi`](../README.md) product owns Base composition,
applications, and the single local Service Host for one standard
`HostPaths` identity. Its library owns product factories, product-owned Profile
fragments, explicit metadata-driven Profile management, the transport-independent
Session domain plugin, and local/Unix-domain-socket adapters. The application-owned
[catalog](../../../apps/catalog/README.md) supplies official Application Profiles
and factories to native clients and their daemon. Root-level `apps/` owns executable
entrypoints, concrete application composition and product publication; reusable
`crates/` components never depend back on those applications. The [terminal application](../../../apps/terminal/README.md)
owns native application parsing, terminal interaction and application signals.
Its resident TUI keeps Session controllers and the terminal descriptor while an
ordinary child Profile selects linked or independently built native presentation
code. Both consume the same pure scene and cell-frame contracts.
The [Serve application](../../../apps/serve/README.md) owns authenticated HTTP configuration, `WebModuleGraph` document serving (from either leased package payloads or open `<assets>/document/` ES module directories), `/api/v2/mux` WebSocket multiplexing, and `/plugins-http` ingress forwarding, consuming a connection-owned listener in the selected resident Service Host.
The [Web document](../../../apps/web/README.md) supplies the static zero-WASM browser and Desktop workbench bundle with live `SlotRegistry` hot-mounting and hot-disposal.
The [Web assets plugin](../web-assets/README.md) admits static and open directory bundles and supplies retained resource bytes and renderer graphs to the HTTP listener without coupling Web builds to native Cargo build-family digests.
The [UI contribution plugin](../ui/README.md) owns bounded, generation-bound
surfaces, actions and presentation models consumed by native TUI and service adapters.
Its protocol is renderer-neutral; API and Portable adapters preserve the owning
UI registry's presentation identities, model revisions and invocation authority.
It uses actual application/surface Local mappings and owns no Session or layout.
The [Session surfaces owner](../session-surfaces/README.md) and its
[wire contract](../session-surfaces-api/README.md) own live, non-durable
Session-scoped presentation surfaces (`ui_mount` and `ui_unmount`, capped at 8
surfaces per Session and 32 across an 8 MiB Host `ByteBudget`) reusing
`rsi-ui-protocol`'s standard declarative view envelope and authorized via
`SessionReadContract` without moving presentation state into Agent Kernel Facts.
The [Workspace plugins owner](../workspace-plugins/README.md) and its
[wire contract](../workspace-plugins-api/README.md) own bounded inert discovery,
owner-only approval (`rsi.workspace-plugins` in Settings), delivery-time
single-read `ContentSha256` verification, and two-phase graduation of live
surfaces into `<workspace>/.rsi/plugins/<plugin_id>/` on Local workspaces.
The out-of-process [plugin host](../plugin-host/README.md) (`rsi.plugin.host`,
default off with zero subprocesses), its default-deny
[wire API](../plugin-host-api/README.md) (`rsi-plugin-host-api` v1), and
independent cold tool-receipt recovery ([`rsi-plugin-receipts`](../plugin-receipts/README.md),
permanently registered ahead of `rsi-agent-kernel`) own external runtime
supervision, single-digest package binding, admitted ingress capabilities, and
read-only cold recovery.
The [CLI application](../../../apps/cli/README.md) owns launcher and management parsing, explicit daemon process control,
process signals, and construction of the Tokio runtime. The Agent Kernel remains the sole durable session state-machine
owner; the product Host adds live multiplexing and process ownership without
moving Agent semantics into a wire adapter. [Applications and Sessions](subsystems/applications-and-sessions.md)
explains the connection and attachment boundaries; [Host lifecycle](subsystems/host-lifecycle.md)
defines deployment identity, process leases and teardown.
The standard [Host Goal controller](../goal/README.md) and
[Schedule controller](../schedule/README.md) drive independently armed
continuations through the Session bridge. Reading durable state or reopening an
application does not recreate either scheduling authority. Agent owns the
[Program runtime](../../rsi-agent/program/README.md) for foreground calls.
The standard product supplies its native Process and Jobs composition.

The opt-in Linux daemon [Deploy Check owner](../deploy-check/README.md) issues fresh,
bounded protected Goals from signed deployment events and standing operator
rules (distinct from cross-platform scheduled tasks in `rsi-schedule`). It owns a dedicated admission ledger and queue independently of Agent
durability and process-local Jobs. The [Browser owner](../browser/README.md)
consumes Process, Sandbox and Retrieval's public destination validation for
isolated checking and private MCP attachment. A lazy Service runtime pool is
shared with the opt-in Session browser. Its Session-bound UI mutations and
Agent Tool policies admit current source authority; the Service retains browsers
independently of presentation and turn lifetimes. Node and local-origin grants
remain live product state above Agent and Meta. Results and public Session reads share the immutable Header's
product protection scope. Reopening an application or reading history issues no
standing execution authority.

The [installation library](../installation/README.md) owns fixed-layout maintenance
records, upgrade recovery, PATH receipts and offline deletion. It consumes
[`rsi-service-lifecycle`](../service-lifecycle/README.md) for process ownership,
stop/lease coordination and stopped-endpoint cleanup (without linking
`rsi-service-host` HTTP servers or `rsi-host` composition),
[`rsi-host-paths`](../../rsi-host/paths/README.md) for `HostPaths`, and the
package owner for package usage exclusion. The independent
[uninstall application](../../../apps/uninstall/README.md) parses maintenance
requests without linking standard application composition;
[devtools](../../../apps/devtools/README.md) delivers its versioned tool and launcher.

## Live Agent controls

Both editions install the capabilities for Session search and Auto review.
The owner enables them through [standard Settings](../core/README.md#live-agent-settings).
A Profile copy, Host restart and new Session are unnecessary. A running
Step retains the catalog it was offered. Manual history search is independent.
