# rsi-serve

Serve owns connection negotiation and Web asset operations for its entire
generation. Closing or retiring a local registration reports that owner's state;
it never redirects those operations to a colliding parent service registration.

## Resident product listeners

The resident Web catalog contributes the
[package selection API](../../crates/rsi/configuration-api/README.md#package-selection)
with the same supported interfaces as native package installation.

Serve natively hosts the RSIversi browser workbench (`document/` or `workbench`),
[`WebModuleGraph`](../../crates/rsi/web-assets/README.md) (`/document/` and
`/document/modules/<module_digest>/...`), `/api/v2/*` HTTP operations, `/api/v2/mux`
binary WebSocket multiplexing, `POST /api/v2/media/publish-file` streaming file
uploads, and optional [`PluginHttpIngress`](../../crates/rsi/plugin-host/README.md)
(`/plugins-http/...`) directly inside `rsi` / `rsi.exe` using the open `<assets>/document/`
tree, a regular `workbench.tree` archive file or a leased `workbench` payload.
The graph owns bounded file admission and any deferred reads. Serve passes the
archive path directly. Workbench responses use the listener's admitted origin
and static response policy. Request headers cannot choose a fallback origin. If the selected Web
source has neither an explicit custom `rsi.web.application` owning `/document`
nor a workbench asset tree, listener activation fails before issuing
launch tickets or reporting ready. Native HTTP, WebSocket and plugin-forwarded
routes preserve the caller's actual authenticated device and revocation lifetime
alongside the shared Session principal: owner, configuration, credential,
[workspace plugin](../../crates/rsi/workspace-plugins/README.md) graduation/approval, and
plugin administration require actual-device authority (`403 Unauthorized` on paired non-owner devices), and credentials remain
solely in the Credentials owner. When zero external plugin bundles are enabled in
the managed [`HostProfileDocument`](../../crates/rsi/plugin-host/README.md),
Serve runs with zero `node` child processes.

Before publishing a listener, Serve uses the current plugin-host supplies.
If the profile still reports that host as pending or loading, Serve follows
the profile's status changes for up to ten seconds. An absent or failed
plugin host does not delay the native workbench. Later plugin publications
and withdrawals update the active Web modules and inline-style policy.

Resident listeners with assets share the Service's
[browser pairing owner](../../crates/rsi-api/device-api/README.md#owner-approved-browsers).
Each exposes its own admitted Origin to pairing. A loopback launch does not
create a public listener. Cross-device access uses the separately configured
TLS Serve address.

The generated workbench index and the root single-document shell (`/`) share the
same authenticated bootstrap projection: when a browser requests `GET /` with a
valid, non-revoked device cookie (satisfying Fetch Metadata same-origin or direct
navigation rules), Serve injects the accepted `rsi.client` `profile_preferences`
snapshot (applying `data-theme` during HTML parsing) and an inert
`<script id="rsi-authenticated-bootstrap" type="application/json">` payload
(`endpoint_id`, `device_id`, `host_epoch`, `profile_preferences`, `boot_manifest`,
with `<` escaped as `\u003c`) under `Cache-Control: private, no-store` and
`Vary: Cookie`. Without a valid device cookie, `GET /` serves only the public
shell HTML (`Cache-Control: no-store`, `Vary: Cookie`) containing zero device,
session, or profile data. `POST /api/v2/browser-bootstrap` and
`POST /api/v2/login` return that same non-secret bootstrap payload alongside the
`HttpOnly; SameSite=Strict` (`Secure` under TLS) cookie so the browser mounts the
workbench in place at `/` without a second document navigation or pre-mux
`connection/describe` and `connection/caller` round trips. `/document/` remains
an authenticated alias over `WebModuleGraph`. An unavailable Settings owner
leaves the system appearance in place.

A Service Profile can optionally select an explicit custom HTTP document process
with `rsi.web.application`. Its configuration names a `source` (the same Web
asset selection as the browser), a private `profile` name, optional `routes`,
optional `importer`, optional `host_desktop`, and a `process` using the installed
package process descriptor. Preparation checks the selection without opening
the store. The supervisor reads the admitted settings at activation and reuses
the typed selection across restarts. Each generation resolves the package, reads
the previous profile roots and opens its private directory on one blocking
worker. The new roots are committed only after a compatible application reply.
One supervised process owns the custom application's routes across local
browser attachments. At activation `host_desktop` supplies
the [selected personal home](../../crates/rsi/core/docs/launch.md) as
`RSI_HOST_HOME` and inherited SSH launch indicators
(`SSH_TTY`, `SSH_CONNECTION`, plus Linux display variables when present). Explicit
process environment values take precedence. The Host sends `application.open`
with a private profile directory and random upstream key over the generation's
private process connection, publishing the returned loopback port and owned
route prefixes onto `ApplicationUpstream`. After a published custom process
disconnects, the Host retires its sockets and prepares a fresh process with a
new key.

The product launcher connects to the already selected local Host. Its ordinary
`rsi.service.web` plugin owns browser listeners and per-connection Serve/Desktop
listeners. Control frames are bounded, native-peer authenticated and fenced by
Host epoch plus the `rsi.web.control` v6 descriptor (including the pre-ready
[`rsi.desktop.bridge`](../../crates/rsi/desktop-bridge/README.md) equality
fence for `Command::Desktop`). Applications do not create an additional Store or
rotate credentials when attaching. Invalid Web/Serve arguments are rejected
before activation. Serve and Web keep one application diagnostic per owner,
limited to 4 KiB at a UTF-8 boundary and consumed when reported. Failures before
listener or frontend readiness use bootstrap exit code 2. After readiness,
failures including an unexpected Host
listener or watched frontend exit use runtime exit code 1. The foreground
application's own shutdown request or signal succeeds; an independently requested
Host stop is listener loss for that application and exits 1. This follows the
application [failure classification](../../crates/rsi/application/README.md).

`rsi web` starts or reuses one loopback listener, prints a fresh one-use ticket,
opens the browser in the caller's desktop environment and returns. If the
first launch cannot issue its ticket, the new listener releases its socket
before the caller retries. Omitting
`--port` reuses the actual bound port; changing an explicit port or source requires
`rsi web stop` first. Stop retires only that browser listener. Serve and Desktop
instead retain a control connection; disconnect retires their own listener.
Serve is API-only by default. `rsi serve --assets PATH` additionally
serves an internally verified Web launcher and workbench bundle from that same
authenticated listener using device-receipt and cookie authentication
(`POST /api/v2/login`), without enabling loopback launch tickets. Its explicit
HTTP Origin and TLS policy remain unchanged.

An Application Profile may configure `rsi.application.web` with
`assets = { kind = "package", package = "NAME", export = "EXPORT" }` (or an
explicit absolute directory). The resident listener acquires and retains the
selected package closure using `O(1)` metadata validation under the shared
thirty-second Web control readiness deadline. An invocation's `--assets` and
configured assets are mutually exclusive. Port and browser-opening options
remain invocation-owned.

The [Desktop control connection](../../crates/rsi/web-control/README.md)
owns the live window for this Host. A matching second launch requests
focus through that stream. The Host mints no second ticket. An incompatible
bridge or a different bundle selection fails before sending a wake.

Ordinary Desktop retains its loopback port in `state/desktop-port`, so the exact
Origin and WebView state survive both window and Host restarts. The first
listener selects a free port and durably publishes it before issuing a ticket.
This private record is exactly one nonzero big-endian `u16`; no-follow reads
reject malformed or nonregular entries. Publication syncs a private staging file
before linking it without replacement and syncing the state directory. A later
launch reclaims only the known regular `desktop-port.pending` staging entry. A
busy retained port fails explicitly without silently changing Origin. Connection
loss retires the listener, and `web stop` does not affect it.

Resident and embedded listeners use the same HTTP factory selection and isolated
Web API registration. Only asset listeners publish a shared asset pool.
Asset presence never selects browser authentication: Serve retains device
authentication and its requested binding; only local Web/Desktop listeners issue
browser launch tickets. There are at most 32 control connections, of which at
most 16 can retain connection-owned listeners. Long-lived attachments leave 16
slots for commands. Excess connections or attachments receive a bounded capacity
error. Each listener holds at most 64 independent ten-minute tickets. Issuance
reclaims expired entries before rejecting a full listener. Redemption consumes
only the matching digest and checks its own deadline. Retirement clears all
pending entries. Tickets share the [Host's managed browser credential](../../crates/rsi/README.md#applications).
Revocation prevents new tickets and successful redemption until an explicit Host
restart reauthorizes the managed device.

The workbench bootstrap provider lends the current settings snapshot and
active generation manifest to the [HTTP encoder](../../crates/rsi-api/http/README.md).
Only the selected theme is needed separately for first paint. The provider
does not build or retain another JSON tree.

The default Web source is the installed `web` package's `web` export. An explicit
`--assets` directory (relative paths are resolved and canonicalized from the current
working directory) is local operator authority. Both sources verify
the internal bootstrap receipt. Installed Web packages must satisfy the
[interface check](../../crates/rsi/packages/README.md) before taking their
first generation lease. A mismatch leaves all package bytes untouched and
reports how to reinstall before a listener can be published. Core executable identity
is not a Web bundle family. The embedded local Web adapter applies the same
internal bundle verification. Both listeners use the [verified receipt](../../crates/rsi/web-assets/README.md)
when deciding whether a document route is required. Without a matching custom
application, a complete application receipt needs the workbench export,
`document/` directory or `workbench.tree`. A missing optional source leaves the
launcher available. A malformed selected source prevents listener publication. Its merged operation catalog uses the same
Application-local precedence as dispatch. A later Service generation publishing
the same operation ID cannot replace that local operation or erase unrelated
discovery entries.

A watch invocation with an explicit source frontend recipe creates an independent
connection-owned listener. The source launcher resolves both commands against
one scrubbed caller environment per set of source leases. It shares the frozen
frontend recipe across application restarts until those leases change. Each
spawn receives its own child environment. The listener validates the exact
frontend Origin before HTTP activation. Forwarded headers never select it.

Each live listener applies a [plugin browser policy](../../crates/rsi/plugin-host/README.md)
change immediately. It refreshes its module graph against the current
Host supplies independently of the caller that announced the change.

After a source package is admitted, `Refresh` re-resolves that package for all
live listeners using its export. For a module change, staging leases the
currently enabled modules once, including any newly selected generations.
Each listener stages a verified candidate and
publishes renderer changes, retaining the new package lease, and refreshes its
listener-local `WebModuleGraph` (`rsi-web-assets-api` v5
`web-assets/observe-modules/1` and `web-assets/commit-modules/1`). Staging runs
on a blocking worker that also selects the directory or archive. The handler
serializes access to its current source through publication. Only enabled
`web_module` exports require opening an additional package store. If two retiring
`WebModuleGraph` generations remain leased (`AssetError::RetiringGenerationsFull`)
or leased retiring generations hold reclaimable `ByteBudget` bytes,
`WorkbenchDocumentHandler` marks the refresh pending and retries when a retiring
lease drops, whereas unrecoverable `ByteBudget` or validation failures surface
immediately while leaving the active generation serving. The listener retains
the package used by its published assets. After a renderer refresh, readers and
retiring module generations keep their own leases until released. The listener
factory does not pin the startup package. A changed bootstrap reports
restart-required and keeps the serving package leased.

## Embedded SDK listeners

Retained service observation and reload handles do not own the native service
lifetime. After service cleanup, observing its stopped result remains valid and
reload fails; neither operation pins the stopped generation's owner lock.

The native Serve application owns HTTP configuration, process signals and one
`ApplicationRun` entry. It consumes the API dispatcher, device authentication and
connection-description capabilities, plus a `ServingService` capability for the
chosen service generation's failure notification and Profile reload. It creates
no backend or Runtime: an ordinary `HttpFactory` child owns the listener and its
requests within the invoking Profile. Native signal ownership supports Unix and
Windows. Configuration may be an `HttpConfig` object with no arguments, or null
with `--bind ADDRESS --origin ORIGIN` and either `--tls-certificate FILE --tls-key FILE`
or explicit `--dev-http`. Production requires TLS and HTTP/2; development HTTP
requires loopback binding and origin. Serve accepts at most 32 native arguments
and 64 KiB of argument data. Embedded HTTP configuration admits at most 64 KiB
of decoded origin and TLS paths. The prepared state accounts for the typed
configuration and its owned data. The HTTP child independently admits its input.
Each Web leaf reads its immutable invocation during preparation. Launch uses
the prepared port, asset selection and browser preference. The foreground
application transfers its command once to the running task. The prepared charge
includes the selected assets and HTTP configuration, and the encoded control
frame remains bounded by the [Web control protocol](../../crates/rsi/web-control/README.md).

`ServeFactory::with_web_assets` selects `StaticHttpFactory` and explicitly
requires the separately composed `HttpAssets` capability. Serve Web additionally
owns the authenticated renderer-generation API, combining the selected Service's
live dispatch with an independent Application registration owner for asset leases.

## Local Web launch

The ordinary local Web factories own `--port` (default 58100, range `0..=65535`;
non-zero occupied ports increment sequentially on `AddrInUse`, while `0` selects
an OS-assigned free port), `--no-open`, `--assets PATH` (relative paths resolve
from the current working directory), and Web-only help. Assets activate
before the Service. Missing bundles identify the selected path and build command.
Explicit startup rotates a product-managed browser device credential while
retaining its `DeviceId`, then grants configuration access through the product's
existing Local authority. The application retains one random 256-bit launch
ticket for ten minutes, redeemable once at that listener via URL fragment
(`#rsi-launch=`), never in a query string. `--no-open` prints the link
without invoking the launcher's browser opener. Under WSL, automatic browser launch
invokes Windows interop (`rundll32.exe` from `PATH` or `/mnt/c/Windows/System32/rundll32.exe`,
run from its Windows directory), falling back to `wslview` and then `xdg-open`,
so the Windows default browser opens directly.
