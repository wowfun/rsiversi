# rsi

The standard profile links [auxiliary models](../auxiliary-models/README.md)
to Settings, Navigation and the language router in both editions.

The CLI and [Discover](../configuration-api/README.md#package-selection)
share repository transport. A source uses HTTPS or loopback HTTP, without
redirects, credentials, query or fragment. The default comes from the
launch document or release build. Only explicit discovery or installation
opens the network, including fetching signed manifests for an explicit
review. The Service keeps a selected listing and one pending review. An
accepted installation owns the reviewed catalog and manifest closure until
publication or failure. Only explicitly saved sources use the owner-managed
`rsi.market` Settings namespace.
The [package store](../packages/README.md) owns trust, staging, publication
and leases. No discovery cache or operation log is written. Selection
changes future resolution. Execution still requires a Profile and retains
its exact generation until retirement.

The standard Service supplies its local Web owner slot to the
[Device API](../../rsi-api/device-api/README.md#owner-approved-browsers).
Resident and embedded Web listeners share their Service's pairing owner
and device registry. An embedded application exposes this capability
only when the selected Service provides it.

The standard Host mounts `rsi.media.attachments.local` and
`rsi.media.attachments.writer` at `{data}/attachments`
so verbatim file attachments published into `{data}/attachments/files/<shard>/<sha256>/<name>`
via `FilePublishContract` (`media/publish-file/1` and `POST /api/v2/media/publish-file`)
are verified through `FileReadContract`. An explicit Profile can patch the
standard reader's `root` to point at another uploader's immutable file and
normalized image namespace. Keep a single reader for the Host. Local publishers
and readers of the same objects must share the root.

The standard Host accepts custom language routes through the
[managed provider document](../configuration-api/README.md#managed-models).
Existing conversations keep the model, effective settings and retry
policy captured for each prepared request.

The standard Agent defaults plugin registers separate live namespaces for
[Shell](../../rsi-shell/native/README.md) and
[Subagent](../../rsi-agent/kernel/README.md) controls. An edit uses the
specific Settings registration and revision. Defaults stay in the active
composition until a user saves an override.

The standard Agent preset includes the ordinary
[context-input command](../../rsi-agent/context-input/README.md). Application
adapters use the same Session command admission and receipt API as native clients
when adding non-waking context. Human questions remain separate submissions.
The standard preset also mounts [Team](../../rsi-agent/team/README.md).
Agent delegation works independently of the per-root Team mode. The task
board shares the root Session's persistence and command authority. The
Host registers the Team default with the other Agent settings.

`rsi.extension.package` selects an exact installed package digest and a
`process_extension` export from this Host's PackageStore. Its configuration
supplies only the absolute runtime executable and complete environment in addition
to that selection. The descriptor supplies payload paths and argv; activation
retains the complete immutable closure through native process settlement. No
current-name lookup, installer or downloader runs during generation activation.

Preparation validates the package selection and executable settings against the
desired configuration. A pending activation retains only that configuration.
Activation materializes the typed selection and moves the resolved working
directory and arguments into the launch. The package lease alone pins the
closure through shutdown and any subsequent import publication.

Applications can acquire the leased process provider through
`package_extension_factory`. For background preparation they may use
the synchronous `resolve_package_process` on a blocking worker before activating
the same supervised provider.
The Web application and package importer bind the resolved
[launch](../../rsi-extension/core/README.md) directly to that provider.
Their child Profiles contain no serialized runtime environment.
Agent presets can select the ordinary
`rsi.extension.process` and `rsi.extension.agent` factories.
The process configuration supplies an absolute
installed executable, arguments, working directory, complete environment and
generation identity; the generation selection pins the executable artifact and the
Agent adapter accepts only null configuration. Activation
freezes the external catalog before publishing Tools or contributions. These
factories are opt-in and add no external application policy to the standard preset or Meta.
The [extension contract](../../rsi-extension/README.md) owns transport, trust and
canonical publication semantics.

CLI `import_packages` and application `stage_packages` share importer preparation.
`PackageImport::new` admits the package and export identifiers, absolute
executable and 1–128 nonempty, NUL-free specifications totaling at most
64 KiB. The caller supplies the absolute workspace and scratch parent at
execution along with available protocols. Configured importers may pin a
digest and supply an importer-defined JSON options object of at most 64 KiB.
The operation uses the [package lease](../packages/README.md) as the
importer identity, supervises private random staging below the selected
scratch parent, settles the process, then admits its complete output into
PackageStore in one publication. Cancellation reaches staging and publication.
Stage cancellation is confirmed after cleanup; it never masks an unrelated
Store admission error.
Registry imports inherit the Host's HTTP(S) proxy and bypass settings after
the standard child environment scrub. Proxy URLs containing user information are
excluded. The importer retains its private home and configuration.

The route adapters for workspace-review, history, ACP, device operations,
workspace, models, Agent presets, settings, media, output and Session use Replayable registration.
Disable/enable and regrouping affect routes while admitted mutations drain; linked
implementation changes still require rebuilding the binary and replacing its catalog.
The Agent composition identifies its linked factories by their declared revisions
and its selected native factories by their loader-verified artifact identities. Host startup can
construct this catalog without reading the running executable.
Profile apply can wait for that drain and reports Pending until convergence. A
timeout never releases a route name while its old worker remains active. After
bounded observation retries stop, reopen the affected surface to subscribe again.
Session Files keeps its Local client coupling, UI API keeps its lease state,
Directory Picker keeps its SSH settlement requirement, and Native Addons keeps
its self-refresh settlement; these adapters remain RestartRequired.

Product service applications receive an active `RemoteServiceContract` after
Host startup and native identity validation. The connection factory validates
the application’s Service Profile selection even when a resident launcher or
an explicit SDK selection owns it. A resident attachment borrows the launch
inputs. Embedded activation consumes a frozen selection or the profile location
resolved during preparation. Only that new location needs attempt-local
storage. The Host supplies local browser authorization
once per generation through an ordinary plugin; additional launch tickets do not
rotate the managed credential.

Native ACP applications attach to the resident Host through the ordinary
`rsi.service.acp` plugin. Each admitted stream checks a bounded ACP attachment
descriptor and owns one backend; a disconnected editor retires its backend's
attachments without taking ownership of the Host or creating another Store.

The [product launch contract](docs/launch.md) owns explicit home resolution,
launch documents and maintenance boundaries.

Standard composition requires the exact backend `"base"` through the
[storage hub](../../rsi-storage/core/README.md). A replacement backend may
follow its consumers in the Service Profile. The standard JSON backend enables
`consolidate_single_units: true` (`{state}/base/store.json` + lazy 0-byte
`.writer.lock`) and `SessionAgentConfig::with_blank_backend("base")` so
ordinary base domains and 0-fact shared blank Session stubs share one bounded
atomic document without initializing `sessions.sqlite3` prior to the first turn.

Debug and release share launch identity, ownership and recovery rules. Explicit
home options and leased `--watch` select the operator's intended environment;
there is no separate development launch purpose.

The standard Windows Web, TUI and ACP composition exposes native Files and the
native `pwsh` tool. Full Process output caching and its `output_read` contribution are
enabled only where the Process owner publishes the cache capability. CLI and
Desktop use `capture_standard_shell`. Windows selects PowerShell 7 from its
standard installation or absolute PATH entries, including native Store aliases,
then falls back to system Windows PowerShell. Linux selects `/bin/bash`.
Shell selection is independent of Git for Windows discovery; choosing PowerShell
does not change the separately captured Git executable used by workspace review.
Windows manual terminals use native PowerShell through ConPTY with explicit
current-user permissions, independently of Agent tools and sandbox settings.
Windows does not advertise the Linux apply-patch helper. This optional capability
is not a prerequisite for native Windows conversations.
The standard Windows Service publishes the redacted MCP status from its active
MCP owner. The private ACP integration owns its own explicit MCP inputs.
Native application Service entry acquires the Host lease before starting its child
Profile and injects that exact owner into the composition. An occupied Windows Host
therefore reports the actionable owner-conflict diagnostic before child bootstrap;
it does not wait for a daemon discovery endpoint.

The MCP API holds a configuration grant through observation and mutation. Its
[connector management](../configuration-api/README.md#connector-management)
checks the Local or managed browser owner tier using the authenticated caller
and the live device owner. File discovery is an explicit bounded Host read and
never executes an imported command. A caller can test the saved server without altering the active MCP service.
HTTP refresh, credential management and
[connector authorization](../configuration-api/README.md#connector-authorization)
use that same HTTP configuration on Linux and Windows. Credential operations
and pending authorization rechecks use the [current saved transport](../../rsi-mcp/core/README.md)
for that server, including unapplied changes. Only SSH stdio
configuration requires the Unix Profile-management authority.

An explicit connector attempt uses a [loopback redirect](https://www.rfc-editor.org/rfc/rfc8252#section-7.3)
on an ephemeral IPv4 port, a server-specific path, one random state and
[PKCE S256](https://www.rfc-editor.org/rfc/rfc7636#section-4.2). Authorization
and code exchange name the selected MCP resource. Only a single matching
GET callback may trigger exchange. Token requests never follow redirects
or use ambient proxies. Responses are bounded to 64 KiB. The runtime
accepts public clients with preconfigured endpoints and bearer access tokens.

The Linux Base supplies one lazy `rsi.browser.runtime-pool`. Deploy Check and the
opt-in `rsi.browser.session` owner must select the same pinned runtime; its two
slots include opening and retiring instances. `rsi.standard.session-browser`
ships disabled. Configure the Session owner's `runtime` explicitly and enable
both `session-browser` and `session-browser-ui`; the standard Agent preset then
contributes the Session browser Tool through that existing Service owner.
The [Browser contract](../browser/README.md) owns destinations, admission and
retirement. Human actions use the ordinary Session-bound UI mutation API.

The Linux daemon registers opt-in `rsi.deploy-check` and the disabled
`rsi.standard.deploy-check` fragment. Its dedicated directory, fixed browser
runtime and owner-local webhook credential references are explicit Profile
inputs. [Deploy Check](../deploy-check/README.md) owns standing-rule execution and
its separate ledger. The shipped `deploy-check` preset contributes only the
default context builder, Goal domain and two private preview Tools. It
imports neither workspace context nor the workspace review domain. Operators authorize the exact generation digest before
enabling exploration. Embedded clients do not own the listener or scheduler.

The standard native TUI and Desktop application Profiles mount the shared
Plugins workbench. Their application catalog registers its Local contract and
factory, matching the browser Worker's ordinary registration path.

The running Service registers the existing Agent-preset Settings definition in
its own Settings owner and binds its composition catalog's default selection to
that exact scope. A remote default-selection receipt therefore affects subsequent
Service drafts. The separate management catalog retains its own Settings lifetime;
it is not the Service API's namespace registry. Both registrations use the same
definition, validator and default-store implementation. Roots remain frozen for
the catalog lifetime and remote mutations must preserve them.

The standard Host composes the ordinary [managed provider owner](../managed-providers/README.md)
with Storage backend `base`. Its child Profile contributes routes through the
existing registrars; it never rewrites source-owned Host Profiles. Configuration
mutations share the durable configuration grant authority used by Settings.
Before exposing a ready connection catalog, standard bootstrap waits for an
enabled managed-provider owner to finish its post-Profile publication, for at
most 30 seconds. An enabled target without an observed instance is pending while
convergence runs. A failed Agent Store or other required instance aborts
startup immediately. While the owner unloads a failed activation, bootstrap
waits for the resulting failure and its recovery diagnostic. A missing or
pending instance still has the
same readiness deadline even if an optional leaf failed.
A target absent from the completed Profile skips the wait even when an unrelated
optional leaf failed. A failed
or timed-out owner activation closes that Host and reports a boot failure; failed
provider convergence remains a repairable management diagnostic.
Startup failures retain a bounded, redacted Profile observation before shutdown:
the Profile health, non-active instance identities and dependency states, and
required owners that have not been observed. The Profile grant owner is a required
startup authority; its failure is reported without waiting for downstream dependency
timeouts. Only a confirmed domain-version mismatch carries the fixed version recovery
hint; other failures do not recommend resetting grants. They do not print plugin configuration
or raw activation errors. Shutdown must not replace this evidence with disposed
states.
Successful startup with unavailable optional plugins emits the same bounded,
redacted observation as a warning on stderr. After startup, ordinary Host reload
can remain partially applied; Profile health is operator observation, not a global
Agent-work gate. Each service's capability admission and retirement fence its own
calls, and a repaired source can retry failed or absent members. Immutable Agent
generation replacement retains its separate validation-before-publication contract.
The ordinary [navigation owner](../navigation/README.md) stores title/archive
metadata in backend `base` and serves authenticated bounded Session queries.
Executor claims and overdue reminders wait for this same startup check. A
recovered input can then use a provider contributed late in the Profile, and a
configured navigation owner can apply the saved archive membership before any
reminder wakes its Session.

Product-owned durable values use typed Domain declarations. Profile grants use
schema 4 with one validated global. Readers and successful grant mutations share
the published immutable document through response encoding. The writer checks
revision and registration against the current generation, then inserts or
removes one validated scope in order. The [global write](../../rsi-storage/domain/README.md)
enforces the [reply limit](../configuration-api/README.md) on those same bytes
before durable publication. A Profile catalog page joins open grants
to sorted leaf targets under one read of the live gates. A scope already
closed for revocation is absent even if the durable writer is still running.
Device grants check the requested identity
through [registry membership](../../rsi-api/protocol/README.md).
Browser callers share domain state, while their authenticating credential
selects the exact grant for Profile changes, SSH target visibility and use,
and SSH stdio. An existing Session, workspace or file handle cannot transfer
that grant to another credential. The [execution resolver](../../rsi-execution/core/README.md)
watches the SSH target service in its own Local isolation and that
credential’s SSH-use changes. Opening or retiring an unrelated Session
does not require rediscovering the SSH owner.
Observers keep no history. If changes overtake a reader it rediscovers
current visibility, without replaying previous grants. Losing the owner
removes SSH visibility even if a replacement has identical grants.
Removal is independent of continued
registration. MCP SSH configuration uses schema 3 with
one revision and a list of [SSH servers](../../rsi-mcp/protocol/README.md).
Only target stdio inputs are durable in this domain. The MCP owner validates the
combined catalog before activation. Older domains require a reset. SSH candidates use
schema 2 with a `targets` table and validate identity binding on activation.
Their existing admission, revision and retirement fences remain with each owner.

Execution admission reserves separate pools of 64 scopes and 64 backend operations
for Local and for SSH. Publication checks retain the current grant without
reserving effect capacity, including after an idle stream read and when
rechecking metadata under an already retained location scope. Metadata checks
borrow the current caller and execution owner. Only a live lease retains the
identity and access owner. Visibility moves the selected locations and both
pool permits into one result. Withdrawing the resolver closes local pools.
Closing SSH task admission prevents further SSH use without invalidating work
already in flight. Provider selection still requires current Use before checking
connection presence and when binding the lease.

Mutations serialize per target. A slow handshake, identity read or disconnect
does not block unrelated targets. A separate short publication gate protects
registry budgets and durable candidate writes. Configuration/Manage/Use admission
precedes target contention checks; unauthorized callers do not observe Busy.
Contention reports Busy rather
than exhausting target capacity. Revision and connection CAS remain protected
until the admitted operation finishes, independently of its waiter.

On Linux the SSH target owner stores at most 64 bounded candidates in the separate
`rsi.ssh-targets` Storage domain. A configuration-admitted human may submit at most
four untrusted candidates; submission only reserves an identity. Subsequent edits
require the exact target-management scope (Local administration is intrinsic).
Listing reveals only the caller's candidates and explicitly granted targets.
Catalog reads snapshot candidate records and live connection handles under the
target-state lock, then evaluate current grants after releasing it. Grant checks
and response projection never hold that state lock.
Only Local may confirm an exact public-key fingerprint and a private identity file.
Trust binds the candidate revision, endpoint and identity digest. Editing an endpoint
withdraws trust and the current connection. Identity bytes never enter Storage or
API responses; connection preparation copies the verified bounded file into private
connection-owned storage. Replacing that file requires another Local confirmation.

Connection requests require target Use independently of configuration or management
grants. Each new connection resolves the independently installed `ssh-helper`
package from the selected data home. Its native target, executable export,
exact file digest and `rsi.ssh.helper` interface must match. The connection retains
the immutable package lease until shutdown; a later installation affects only
new connections. Missing or invalid packages remain retryable without restarting
the Host. No adjacent core receipt or shared build-family identity is required.
Package-writer contention returns `Busy`, independently of helper validity.
Both omission and invalid artifacts return `HelperUnavailable`; presentation
owns the installation guidance, and the service does not write to the terminal.
Each connection uploads the complete image and publishes one new connection
epoch after initialization. Target edits and connection
publication share a bounded writer; a lost API waiter does not abandon accepted work.
Connection epochs increase within a Host and start from a nonzero 63-bit seed
derived from its fresh Host identity. This removes deterministic unit-name reuse
after an unclean restart while retaining the stable Service artifact-cache namespace.
A colliding existing unit still rejects launch; it is never taken over.
Cold restore restores candidates and Local trust, never a connection. Disconnecting
is explicit and different from revoking a grant. A withdrawn provider cannot issue
new leases; previously issued leases retain their exact provider, while each new
effect checks the live Use gate. The wire contract belongs to
[configuration API](../configuration-api/README.md).

The Unix native Application bootstrap publishes its immutable role catalog source to
descendant presentation Profiles before starting the Application. Descendants use
the ordinary Profile update owner; they do not mutate the catalog or start a
second Runtime. Terminal presentation factories are available in the Application
catalog independently of the resident terminal entry.

The native application connection is an ordinary plugin: it mounts its preset
and embedded-service or UDS-client Profiles beneath its own Context, then publishes
independent application-facing domain capabilities. Terminal application factories
come from rsi-terminal. Initial Profile preparation validates application arguments
before this connection plugin activates. The launcher invokes ApplicationRun and
disposes the one enclosing Runtime.

The Windows and Linux `acp` Application Profile selects `rsi.application.acp-service`
and `rsi.application.acp`. Each attachment has its own ACP backend under the
shared Host; the Application owns stdio and signals. Custom Application Profiles may
choose another Host Profile through the ACP Service factory's `host_profile`.
The entry accepts no application flags and writes only ACP NDJSON to stdout.

This package implements the standard RSIversi product described by the product
[contract](../README.md). The library owns standard Service composition, connection adapters, native staging
and Profile catalog mechanics. Application factories and built-in Application
Profiles are supplied explicitly by an application-layer catalog. The Session plugin
publishes the transport-independent `SessionService`. Its trusted `SessionIngress`
is registered in the same Host catalog for server endpoint composition; remote
clients receive only the application-facing Session contract.
The [CLI contract](../../../apps/cli/README.md) owns executable startup.
[rsi-terminal](../../../apps/terminal/README.md) owns the native application factories, their
argument grammars, renderer sinks, terminal input and task lifetime. Shared
submission reconciliation and observation cursor/retry policy live in
[rsi-client](../client/README.md).

The standard catalog links the [managed providers](../managed-providers/README.md)
without selecting or enabling a deployment. The default credential slots for
Anthropic and Gemini bind `ANTHROPIC_API_KEY` and `GEMINI_API_KEY` respectively.
Windows and Linux Web, TUI, ACP and operator applications share the resident
Service and its private Session composition and durable backend. ACP backend
retirement releases only its attachment. `devices` uses the same operator
connection, including while graphical and terminal clients remain attached.
The [Host lifecycle contract](../docs/subsystems/host-lifecycle.md) owns process
identity, shared ownership and explicit SDK embedding.
The [ACP application](../../../apps/acp/README.md) owns stdio and signal policy.
A missing default model is a valid unconfigured Agent defaults document. The
defaults plugin and its Settings namespace remain active; new Session creation
returns the typed `SetupRequired` error until a model is selected. Every
provided field and all policy invariants are validated before persistence.
The validator borrows prompt text and the settings ID. Decoding applies the
[Agent Session price and output table rules](../../rsi-agent/session-protocol/README.md)
even without a selected model. Existing Sessions retain their frozen settings.
A persistent Profile instantiates the intended provider, while Settings names
the exact default deployment and model. Tests can inject a credential store at
the public composition seam without consulting real user state. Standard credentials
use `HostPaths.data()/credentials/credentials.json`, including for daemon
clients. Only the credential owner reads or writes that file; Settings retain
references. Old keyring entries require login again and are never imported or
deleted. No current backend depends on a desktop credential service.

## Standard Service composition

The standard Host registers the Context budget Local contract so each Service
Profile isolates its shared pool from the enclosing application and other Services.
The standard Service Profile orders its fragments by their dependencies.
The API registry, persistent identity, device and configuration services
follow local storage. Connection negotiation and local processes precede execution
resolution, Workspace and Session owners. Endpoint plugins follow the services
they expose. This order also keeps providers available through reverse retirement.
The execution observer depends on the Kernel inside the fixed Session Agent
fragment. Consumers of Profile control wait for that control to publish.
Custom Profiles can introduce a dependency before its provider. The
[Runtime](../../rsi-meta/docs/subsystems/runtime-lifecycle.md) resolves those
dependencies as supplies appear. Service identity uses the same
exclusive native owner lease as process startup. Direct library startup acquires
that lease during activation; daemon/embedded selection injects its existing lease
and fresh epoch. The daemon Lifecycle plugin takes these two local contracts
with null config, independently of product connection negotiation. Runtime
values do not change the frozen catalog or launch preview. EndpointId persists in Base Storage independently of Session history.
The Service also owns an isolated UI registry, Session contributions and the
authenticated UI API. Its explicit Session binder creates ordinary child Profiles
from semantic Session scopes; no request can name a Context or Local contract key.
Each Service isolates its Store contract, Session purge cleanup hook and
[response fallback](../../rsi-agent/turn-protocol/README.md) from the
enclosing Runtime and other Services. Only the owning Service's broker
can publish or answer a pending response. Canonical Domain references let maintenance
operate without a plugin-code registry.
Application UI registries remain in their own Local mappings. Service Portable UI
sources are opt-in Profile entries with an explicit injected service key, using
the same staged native catalog and existing Meta retirement rules.
Daemon startup adds the ordinary Local API listener to that service Profile and
publishes metadata after the complete Profile is active. Native publication is a
process role excluded from the shared service launch key, so embedded and daemon
owners select the same desired service composition. The listener's factory is
always in the frozen native catalog; its launch-key configuration is supplied by
startup after pure service preview. Native domain clients share one child
Profile layout. Its connection entry binds either a [local endpoint](../../rsi-api/uds-client/README.md)
or a [remote HTTP factory](../../rsi-api/http-client/README.md). Catalog refreshes
retain that selection. Detaching retires only the client capabilities and their
local transport work. Linux operator commands need only the local API. The
operator plugin owns its connection directly and withdraws it before draining it.

`RunningRsi::boot_host_profile_in` mounts the same standard service composition
below a caller-owned application Context. It uses that Runtime's Execution and
global limits and the shared [ScopedProfile](../application/README.md) owner,
with a real meta-scope child Fiber and fresh Local identities for the service
catalog. Shutdown disposes only that subtree. Native daemon/library root
startup retains its independent Runtime. The caller owns the parent lifecycle,
including cancellation during child bootstrap; no scoped Host owns parent shutdown.
Local selection takes this application Context for both modes: embedded service
plugins and remote connection/domain-client plugins mount isolated child Profiles.
The application disposes its connection subtree before shutting down its Runtime.
Embedded connections use the same negotiated Output client as remote connections.
An absent completed-output cache leaves conversation available and returns the
[Output domain's unavailable result](../../rsi-spill/api/README.md) on reads.
Linux and Windows discovery wait at most 15 seconds for an occupied owner to
publish a usable endpoint, then report the owner conflict without stealing its
lease. An attachment attempt includes activation of the required remote client
capabilities; a settled but degraded client Profile is cleaned up before another
attempt within that same deadline. Both platforms support resident daemon endpoints.

A resident launcher returns the verified owner for the requested homes with
its readiness result. The initial resident API attachment reuses that
negotiation for the exact endpoint and generation. Each connection retains
independent call admission and retirement. The environment comparison,
Service connection and ACP greeting use the same owner publication.
Discovery on a subsequent launch is independent. The peer and handshake
checks still fence an exited or replaced process. An environment fingerprint
and the management request carrying it must refer to the same Host epoch.

`StandardServiceDaemon::start_in` mounts the publishing daemon in a caller-owned
Runtime with the same isolated child-Profile lifetime. It consumes the exact
preacquired owner lease and publishes metadata only after the Local API listener
is active. The standard Serve application composes this service owner with an
independent authenticated HTTP application. Transport configuration does not move
domain ownership into the application or create another Runtime.

Daemon lifetime follows the owning Profile. Normal listener retirement during
Profile convergence waits for the replacement; listener failure, a stopped
Profile, or convergence without a usable listener ends serving. Parent teardown
can fence the restart-required owner before Profile cleanup reports Stopped;
that owner withdrawal is normal termination. Listener
diagnostics are observed per replacement, and shutdown resolves the current
approval broker. Neither observation nor retained application handles keep an
obsolete service generation active.

The Serve composition resolves the current dispatcher, device verifier and
administration owner at each new call. Admitted calls retain their selected
generation and are never replayed across reload. During replacement, unavailable
capabilities reject new calls. The process owner, EndpointId, HostEpoch and local
launch identity remain stable across a supported Profile reload; connection
description is therefore independent of listener replacement.
Changing only the Agent executor retains the independent API registry and local
listener under exact Profile convergence. It produces no listener replacement or
intermediate final listener diagnostic; the retained listener reports its final
diagnostics at shutdown.

`rsi run NAME [application arguments]` selects one named Application
Profile. The built-in `headless` application accepts one positional task or
`--stdin`; `cli` is the line-oriented interactive application. Both drive
the same `SessionService` surface, subscribe strictly after the durable
acceptance sequence, and render the subsequent live Facts. The acceptance and
terminal envelopes are terminal-owned presentation records rather than a second
Agent execution API.

The connection plugin retains its scoped preset catalog through connection
cleanup. Remote mode uses that catalog to derive the strict local launch preview;
it never owns or shuts down the independently running daemon.

Exit status 0 means a completed turn; an interactive Session also treats its
user's locally cancelled turn as a successful control action. Status 1 covers
failures after the application has resolved its Session handle and entered
runtime work, including submission-time route or provider configuration
rejection and a failed, partial, interrupted, or budget-exceeded terminal
outcome. Status 2 covers command-line, profile/catalog, Host bootstrap, and
initial Session create/attach selection failures before that handoff. Status
130 means headless signal cancellation.

`rsi agent-preset` is a management-only command family. It discovers presets
through system roots supplied by the product, then the absolute configured
`roots` in the independent `rsi.agent-presets` Settings namespace, then the
writable `<config>/agent-presets` root. The same namespace layers an optional
user `default` over the fixed deployment default `ptc`; each configured
root carries an independent `system` or `user` trust label but remains
read-only. `default set` persists any syntactically valid id; current discovery,
health, and composition are checked only when a fresh session resolves that
selection. `roots` is an order-preserving array of at most 32 `{path, trust}`
objects; `path` must already be absolute, `trust` defaults to `user`, and paths
are not shell-expanded. Management commands emit text or one JSON document and
use only exit statuses 0 and 2. They do not start, switch, or compose an Agent
generation. Copy names both identities explicitly as `copy --from SOURCE --id
ID [--name NAME]`. JSON roster and show rows always expose `id`, a `metadata`
object containing `name` and `description`, independent `source` and `trust`,
flat `status` and nullable `reason`, and `default`.

Deleting a preset removes a matching explicit selection using the revision
of the same Settings read that established the match. Other selections and
configured roots survive. A concurrent Settings change can reject deletion
before the directory is removed.

The shared manifest lists Agent Mode (`ptc`, the default) first, then
optional Chat and Legacy. Legacy (`standard`) uses direct tool calls and
appears when `legacy_enabled` is true.
Minimal and Linux full Preview investigation are hidden from pickers. Chat and
Minimal retain model selection, permissions, time, explicit context input and
conversation compaction. Neither installs automatic workspace instructions,
skills, delegation or scheduling.

- Chat offers only the [retrieval tools](../../rsi-retrieval/README.md) enabled
  when the session is created. With retrieval off it offers no tools. It has
  no shell or workspace file tools.
- Minimal offers the platform shell where available and output continuation.
  Commands can read and change files subject to the active access policy.

The [Chat preference](../client-preferences/README.md) controls the Chat option.
The catalog still reports them, including their source. Configured and
user presets retain their own behavior even when they share an ID.
Hiding a choice cannot alter the tools or policy of a running Session.

The shipped asset bundle also contains `acp-internal`, a private composition
which includes the standard preset and disables its human-question contribution.
The build embeds one content revision for the shipped names, profiles and
metadata. It addresses the preset cache across processes. The Host verifies
the on-disk files against the embedded bytes. Concurrent cold publications
converge by verifying the winner's exact bytes;
private staging children are created relative to their retained directory.
Windows preset staging also uses native private creation with an explicit
TokenUser owner, independent of the token's default owner for ordinary temporary
directories. Ordinary failure removes the owned staging directory.
ACP explicitly derives
an isolated catalog for `acp-internal`, with no user roots or default override.
On Linux, ACP private input preparation is supplied by the Service's ordinary composition
source owner. It binds each root Session ID and canonical cwd to a private MCP
service and generation before draft creation. It consumes the
[admitted ACP definitions](../../rsi-acp/protocol/README.md) directly and checks
the canonical directory against the ACP length limit. The private MCP service
validates the converted configuration before discovery.
Resident reuse requires the same canonical cwd and exact typed server inputs,
including private environment values and metadata. Nonempty server lists are
compared by a process-local digest. The empty case needs no digest. Environment
values resolve through ephemeral credential references. Only the manifest snapshot encoded from the
private service's frozen servers enters Agent durability. Cold restore requires the caller's configuration and secrets again,
compares the discovered manifest, and rejects missing or changed declarations.
Output declarations belong to current-plugin admission and do not participate
in the private MCP manifest equality check.
ACP restore prepares the durable Session before reading its initial controls;
the initial generation publication supplies the saved private-input seed, and
non-initial generation updates cannot be mistaken for that seed.
Plain canonical history reads do not establish an execution proof.
The source resolves descendants through their validated root lineage, retaining
the same private provider. Private input failure cannot fall back to Host MCP.
Preparation reserves one slot per root ID before starting effects. The 256-root
limit includes preparing and retiring roots, with at most eight concurrent
builds. Admission and task registration share the shutdown lock. A composition
becomes visible only when the waiting caller accepts it. Closing a preparing
root or shutting down cancels the handoff even if the caller has stopped
polling. The build keeps its slot until acceptance or complete cleanup.
Concurrent close callers share the cleanup result of that exact root, including
failures. An older close cannot cancel a later reservation of the same ID. The
ACP Session owner registers roots before preparation so connection shutdown can
retire unpublished inputs as well as attached Sessions. Shutdown attempts every
owned Session even if an earlier close fails. Session claims weakly reference
their connection owner. An expired claim can be replaced immediately. A full
claim table discards expired owners before applying the limit.

Standalone default selection opens the same preset Settings field as the
Service. Reading, selecting or clearing an ID needs no Agent compiler, preset
catalog or materialized source. Discovery limits apply when opening a catalog.

The preset catalog and its Settings namespace registration belong to an ordinary
catalog plugin. AgentPresetManager observes that capability and owns its Profile
lifetime; it does not register a second Settings owner outside the plugin graph.
Withdrawal drops the namespace registration together with the catalog publication.
An embedded Service's Agent source combines this configured preset catalog with
the bootstrap's staged native factories. Sharing the Loader does not replace the
Service's Settings-backed roots or default selection with bootstrap defaults.
The catalog owner retains one bounded startup diagnostic for its management caller,
including a missing catalog capability after degraded Profile startup;
generic Profile lifecycle diagnostics continue to redact plugin error text.

The standard Base backend writes non-session domains under `state/base/` using
the [JSON storage backend](../../rsi-storage/json/README.md). A domain gets its
first file on mutation. A standard Host encountering a former `base.sqlite3`
database requires a fresh home or explicit state reset before starting.
The old device identity, grants and workspace registrations remain available
to the matching build in the original or archived database.

Service startup preserves the Agent SQLite factory's safe startup diagnostic separately
from Profile errors. A schema mismatch reports the configured Store root, expected
and actual versions, the absence of automatic migration, and the explicit
`--reset-state` recovery option. Ordinary startup preserves the existing Store.

Product resets and explicit imports follow the [launch maintenance contract](docs/launch.md).
The launcher completes recoverable archival before starting providers.

Application startup may use the last published role catalog so linked management
surfaces remain available after a failed native candidate. New Agent selection
still fails while staging is failed or pending. Remote applications create their
private native staging cache, but do not materialize backend presets or state.
`AgentPresetManager::open_standard_in` mounts that Profile below the application's
existing Context with isolated Settings/catalog identities. Standalone management
keeps an independent root Profile; the scoped manager never owns parent shutdown.

The catalog serves packaged profiles and metadata from the embedded bundle.
Only the selected public identities have System authority. When a filesystem
consumer needs a materialized profile it uses the exact verified directory in
the digest-addressed, owner-writable cache. Discovery never scans cache siblings.
Materialization uses the native Unix or Windows filesystem protection
described above. Other platforms reject the System cache before opening it.

Addons use `StandardAddonBuilder`, immutable `StandardAddon`, and
`StandardAddonSet`. A declaration owns its exact resolved factories, Local/Event
markers, explicit Profile fragments, target platforms and descriptive factory
metadata. `register_resolved` preserves an embedder-supplied `ResolvedFactory`,
including NativeCatalog provenance; linked registration uses the same path.
Descriptions borrow the complete `FactoryIdentity` from the resolved factory.
The add-on owns its name once. Only factories with custom summaries or
schemas retain authoring data. Preview and discovery take owned copies at
their output boundaries. Host and Agent catalogs and the product digest
preserve the complete provenance, including the exact native artifact. Native
values must come from the embedder's existing NativeCatalog; this declaration API
does not load artifacts. `isolate_agent_portable` declares generation-private
Portable service keys for native providers and their linked bridges, using the
Agent composition catalog's bounds. Declaration order does not affect their
identity. Installation and dynamic source selection remain separate product work.
Factories have explicit Service, Agent, Application or Client scope;
registering a factory does not instantiate it. A Profile entry or declared
fragment selects activation. Domain endpoint and client factories are declared
by their addon in their respective scopes; an endpoint is remotely exposed only
when its Profile enables it. Build-time UI assets are ordinary application
factories consuming the existing assets contract, with their build revision
included in the frozen identity. No runtime JavaScript discovery is implied.

The public [addon testkit](../addon-testkit/README.md) exercises generation
replacement and teardown through the SDK with author-supplied semantic probes.

`StandardComposition::with_addons` carries the same immutable declarations into
preview and embedded/daemon startup. A composition and its clones share one
frozen linked Agent catalog. Its immutable declarations are shared when
assembling additional roles. The catalog computes its ordered identity on
first use and retains only the result. The `rsi.standard.addons.v3` digest
binds each factory's plugin ID, scope, provenance kind and revision or native
digest, update mode, summary and optional JSON schema. These fields are
length-prefixed, in plugin ID order under the owning add-on ID. Only an
explicit schema needs JSON encoding. Each fragment's scope precedes its
tagged [Profile source encoding](../../rsi-meta/profile/README.md).
Replacing the supplied declarations starts a new catalog. A staged native
selection extends the linked catalog for activation,
while the Host launch identity covers the linked declarations and Service
factories independently of the native selection. On Unix, linked preflight
binds the ordered Service and Agent declaration digest to that launch's
daemon key, if any. Staging and catalog updates reuse this identity while
binding the actual owner, native factories and inspector to a fresh Host.
Catalog followers retain the linked inputs and the staging source. They
take the current native catalog from that source for each new Host.
The shared Host and daemon have distinct declarations. A new launch
resolves its own identity. The Agent compiler and contribution catalog
are derived from the declared Agent factories, including the built-in tools and
default model-context builder. Agent Profiles explicitly select one builder;
the standard preset selects `rsi.agent.context.default`. Custom presets can
select another declared builder. Missing or conflicting selections fail before
the Agent generation becomes current.
Declaring a resolved factory borrows its identity for the [Host check](../../rsi-host/README.md#frozen-inputs).
Reserving client IDs reads the [domain declarations](../client-composition/README.md).
The launch key identifies the shared linked Host. Linux daemon startup
with the built-in root and self-contained linked leaves computes that
identity from declarations alone. The daemon checks the complete program
once before staging, including its ACP and management owners.
File roots, programmable add-on fragments and references outside the
declaring add-on must pass shared preflight first, so a daemon-only name
cannot make a shared program valid. SDK attachment checks the shared
program before selecting a running owner.

The Inspector and name reservations borrow the linked assembly. Only an
explicit preview collects the full descriptions for its caller. Service
preflight supplies the exact linked names reserved for native selection,
including daemon-only plugins. An embedded
Service with an already staged catalog uses its accepted Host after Base
storage admission. A newly staged generation still gets a new Host.
Application staging combines its own plugin names with the linked Service
declarations without constructing a Service Host or computing a launch key.
Add-on validation compares the borrowed factory names, exports, marker bindings,
fragment names and distinct Portable keys. It never wraps executable factories
or builds a temporary Host. The selected role alone installs its implementations.
Every resulting Host catalog freezes before activation and rejects duplicate
factory/fragment identities, including collisions with built-ins. Exact repeated
marker declarations are shared; two Rust marker types claiming the same key are
rejected. Explicit unsupported platform declarations fail before activation.
Factory metadata contains a bounded summary and optional JSON configuration
schema. It is descriptive: preview never calls `PluginFactory::prepare` and
cannot establish that a configuration will activate. Prepare remains the sole
factory authority for semantic validation, normalization and requirements.
Settings retains its separate validator. Schema is never used as a second
activation validator.

`export_domain<C>` explicitly forwards the declared Local domain from the
selected embedded service or remote Client into the application. It declares
that marker in all three catalogs, and its ordinary connection Fiber owns the
publication and withdrawal. It does not turn an arbitrary Local capability into
an API: the addon must still supply and enable an endpoint and a matching client.
Missing exports fail application activation with connection cleanup retained.
The public byte limit covers each complete factory description and the
aggregate compact JSON size. Host identifier limits bound a description
without custom fields. Custom descriptions are checked when supplied.
A catalog near the aggregate limit uses exact lengths so escaping cannot
reject a valid assembly or admit an oversized one. The ordered launch
identity uses the same length-prefixed JSON as preview. Schema traversal
retains only a depth-bounded iterator stack. A preset manager binds the exact five Host path spellings,
the coding-tools selection and the ordered declaration digest. Attachment
and authoring compare those inputs directly. Once attached, only the
declarations can change. A different linked set cannot silently reuse the
old compiler. A staged selection replaces the compiler and its packaged
candidates only when its declaration identity changes.

`StandardAddonSet::discovery` captures a read-only snapshot of factory metadata,
explicitly exported Local contract names and, when supplied, one Agent pin's Tool
definitions and output declarations. It neither prepares factories nor reads
configuration values. Exact lookup and pages share that snapshot. Each page has
at most 64 entries and 256 KiB of compact JSON. Continuation cursors belong to
one snapshot object; another capture rejects them even when its declarations
look equal. Reading metadata grants no execution or mutation capability.

Local native addon storage uses `NativeAddonStore` on Unix. The CLI admits
store mutations with a `NativeAddonId` before home maintenance. Source manifests,
installed records and durable map keys use the same identifier rule. An ID starts
with an ASCII letter or digit and contains up to 64 ASCII letters, digits,
dots, underscores or hyphens. A record must match its map key.
Installation reads an
explicit bounded TOML manifest and a regular artifact beneath its retained source
directory, hashes the copied bytes, and publishes a content-addressed object plus
an installed record. It executes no build command, library constructor, ABI entry
or plugin. The source manifest requires `format = 2`, `id`, `plugin`, `scope`,
`target` and `artifact`. Scope is `agent`, `service`, `application` or `client`;
it controls catalog visibility, independently of the ABI factory's update mode.
Optional `portable_services` declares Agent-generation-private keys and is
rejected for other scopes. The installed index also uses format 2; unsupported
old records are rejected and left untouched.
`artifact` is a normalized relative path. An optional absolute `source_root`
rejects parent traversal before directory access and
explicitly chooses the build, artifact and watch root; otherwise that root is
the manifest directory. Both directory authorities are retained and checked,
and symlinks are rejected. This permits a package-owned manifest to declare
sibling workspace inputs without inferring a Cargo dependency graph.
Optional build metadata declares an
explicit argv, watch paths and deadline for a separate build action; none of that
command text is retained in installed records.
Identifiers start with an ASCII letter or digit and contain only ASCII letters,
digits, `.`, `_` and `-`; ids/targets allow 64 bytes and plugin names 256 bytes.
Relative artifact/watch paths allow 4096 UTF-8 bytes and 32 normal components.
Build metadata allows 1 to 64 argv elements, 4096 bytes per element, 16 KiB total,
at most 256 watch paths and a 1 to 600 second deadline. NUL is rejected in paths
and arguments. Portable keys use the Agent catalog's key byte bound and reject
duplicates and control characters.

Installation and enablement are separate state changes. Enabling selects the
exact installed record for the current target. Reinstalling an id leaves its
enabled record unchanged until another enable operation. Disabling stops future
selection. Uninstall requires the id to be disabled. Only the affected identity
determines a change. Reinstalling an identical record, selecting the current
version again or removing an absent selection leaves the revision and index
file untouched. A no-op receipt carries no directory sync status. These
operations publish source intent independently of Runtime activation. They
retain content-addressed source objects and never prune a live Loader's cache.
Runtime loading separately checks
the recorded SHA through `NativeCatalog::load_exact` before code execution.

The store owns at most 128 installed ids, 256 source objects and 2 GiB of source
object bytes; constructor limits can tighten object count/bytes. Each artifact
uses the Loader's artifact bound. A manifest is at most 64 KiB, the atomic state
index at most 1 MiB, and explicit Portable keys at most 64 per manifest. Index
reads validate format, identities, duplicate ids, cardinalities and selected
records before use. Writers hold an independent cooperative directory lock and
explicitly unlock it when their guard ends, including validation failures. Closing
the descriptor alone would let a concurrent fork retain the lock until exec.
All index/object operations use pinned directories and no-follow regular files.
Store directories and index/object files must belong to the effective user and
deny group/other writes. Source manifests and build inputs retain their explicit
caller-selected trust.
Build fingerprints refuse links and special objects, accepting only directories
and regular files. If a native platform refuses the open before type inspection,
its I/O error still establishes rejection; callers must not depend on one errno
or semantic error variant for every special object.
Private staging is bounded and removed on ordinary failure. An immutable object
may remain if later index publication fails. The consumed source copy determines
its digest even when the public build output changes during copying.
Under the writer lock, the store reclaims abandoned regular, user-owned staging
files in its reserved `.rsi-addon-<32 lowercase hex digits>.tmp` namespace,
subject to the index or artifact byte bound. Writers reject unmanaged root
entries; installation also rejects unmanaged object entries. Snapshot reads validate the index rather
than hashing all retained objects; installation checks object storage quotas and
verifies any reused digest object, and activation verifies the selected bytes.

A source-state publication uses file sync and atomic rename. Its receipt reports
whether the containing directory sync succeeded after publication; that later
failure never becomes an ordinary pre-publication error or triggers a rollback.
A snapshot reads through the retained root. Before returning a selection the
store checks both retained directories against their current names and owner
permissions. It inspects the single `objects` name relative to that root
without following links or opening a second object directory. A replaced root
or object directory rejects later reads and writes. These are local storage
mechanics without a Windows writer, remote marketplace or version solver.

`StandardComposition::native_addon_manager` constructs an explicit local staging
owner from an acquired store and one supplied `NativeCatalog`. Construction
does not load native code. Its blocking `refresh` validates the complete enabled
selection before loading, checks every artifact's recorded digest and ABI plugin
identity, and publishes one immutable compiler/contribution pair only if the
enabled selection still matches after staging. The staged immutable addon
catalog contains all declared roles; only Agent factories and explicit Portable
isolation keys enter the Agent compiler/contribution pair. Linked base declarations remain fixed.
Selection validation reserves the actual linked Application and Service catalogs
as well as Agent declarations before any native Loader callback. A manifest cannot
shadow a built-in factory, including a factory from another declared role.
Installation-only index changes do not rebuild the executable catalog.

The manager implements `AgentCompositionSource`. Capturing a snapshot reads the
bounded desired metadata once and never loads code. The Service uses the
[admitted publication](../../rsi-agent/composition/README.md) for both its
cache identity and its compiler and contributions. Its discovery roots,
defaults and authoring authority come from the Service's own preset catalog. Pending or failed refresh rejects
new selection instead of returning a stale cached catalog. Existing pins retain
their own immutable factories. `close` closes future selection; it does not
revoke existing pins or claim that native cleanup has finished. The manager
retains its single Loader, exposes path-free selection/retention metadata, and
permanently rejects refresh and new snapshots after a retained native finalization
failure. It never rotates the Loader or its cache to bypass admission closure.
These explicit library operations do not start background work; callers supervise
blocking refresh and retain its owner to completion.

On Unix, `start_application` starts one stable linked bootstrap in the Host's Runtime.
Linked argument/configuration preflight precedes staging directory creation;
complete native-aware preflight follows staging. Actual Service activation
derives its launch identity without resolving native factories against the linked
catalog. Daemon and embedded startup defer enabled native Service factories to
the same staging owner, then validate them against the published catalog.
Service activation
preflights linked configuration before opening the application preset Profile,
including when reusing an existing staging owner. Its child reads shipped
presets from the [product's Profile bundle](../docs/subsystems/composition-and-profiles.md).
The Service preview and Settings-backed application
preset manager use the same frozen system-preset roots, so mounting that manager
does not change the Service launch identity. The bootstrap owns one ordinary
staging Profile, then constructs its Application child from the immutable role
catalog. Embedded Service composition uses that same manager and Loader; remote
applications acquire no local Service Owner. Each application acquires one of 64
reusable Loader cache slots under `<cache>/native-applications` at bootstrap.
Only unlocked slots can be reused; exhaustion rejects startup. A slot remains
fixed for the entire owner lifetime, including retained failed finalization;
the owner never rotates it to bypass a closed Loader. The staging and Application control
markers are explicitly isolated before capabilities are forwarded.

On non-Unix platforms, `start_application` starts the linked Application Profile
directly. Application-only extras and Service identity isolation still apply;
there is no native-addon staging owner or inherited `ProfileCatalogContract`.

Sibling Services in the same Runtime own independent preset defaults, manual
compaction, session archive controls and workspace removal callbacks. Their
parent cannot resolve those Service-local authorities.

Application, Service and Client input followers (both HTTP and daemon UDS clients)
coalesce successful staging publications and submit complete inputs through their
existing Profile updaters. Each starts with its selected catalog. A subscription
established after selection checks the published generation under the staging
lock and delivers any intervening change. An unchanged catalog requires no
initial reread or Profile replacement. Entry points and connections retain
their declared RestartRequired policy. Child shutdown closes
input admission; stopped Profile handles release executable catalog references.
The native worker closes staging, drains actual mapped artifacts and callbacks,
then releases an acquired Service Owner. A failed native finalization retains
that owner until process exit, matching the Loader's retained foreign resources.

Standalone Unix Service startup also mounts a stable bootstrap and a Service
child Profile. Its staging Profile acquires the Service Owner before loading
native code; the child receives the same lease and epoch. Embedded startup
inherits an existing product staging owner when present. Frozen Profile defines
describe linked declarations; native catalog changes use input revision and exact
factory identity, without changing the Profile environment.
The shared owner belongs to this product bootstrap. Explicit embedders may mount
independent Services with different HostPaths in the same Runtime; each retains
its own Service Owner and fixed Loader cache. Runtime has no product-global
catalog registry, and a failed owner cannot reopen or rotate its own cache.

The ordinary `rsi.native-addons` plugin's frozen inputs derive storage at
`<config>/native-addons` and Loader cache at `<cache>/native-addons`; activation
explicitly resolves a trusted first-component OS alias before acquiring either
root. It requires the Service Owner before acquiring these roots and retains that
dependency through worker retirement. Pure Host preview never opens the store or creates a Loader. Mutable enabled
records do not enter the Host launch key. Agent composition requires the Local
source supply, so activation and recovery cannot precede initial staging.

Agent selection digests identify the current native records and linked executable.
Already admitted work retains its immutable pin. Cold recovery uses the current
catalog and validates retained Domain state; old native artifacts and executable
recipes are not a recovery dependency. History remains until explicit Session
purge; see the [generation contract](../../rsi-agent/docs/subsystems/composition-generations.md).
The process hashes its executable once, using the running image on Linux.
The staged publication owns one compiler/catalog snapshot for the current
Service preset source. Unchanged requests reuse it under the publication
lock. Replacing or closing the publication drops its copy immediately.
Already issued pins keep their own lifetimes. Source health checks
still run before fresh admission. The manager checks the [Loader's retained
failure state](../../rsi-meta/native-loader/README.md) before reading the
selection and again before handing it out. Inspection and shutdown use the
full resource snapshot.

The manager Fiber owns one worker and one Loader for its activation. With an
explicit source-watch lifetime, the worker polls desired metadata once per second
and attempts each enabled selection once; ordinary startup stages once and
observes subsequent publication only through explicit refresh.
an unchanged failed native candidate is retried only through explicit refresh.
Malformed source metadata can recover when valid metadata becomes readable again.
`NativeAddonControlContract` supplies bounded inspection and explicit asynchronous
refresh; at most 16 refresh requests queue behind the single staging worker.
Dropping a queued request skips it before staging; dropping an in-flight waiter
does not abandon native work. Retirement closes admission, cancels the polling
loop and joins any in-flight blocking staging before completing its owned effect.
A clean later activation can reopen the same fixed cache. Failure-retained Loader
leases keep that cache locked and prevent activation from bypassing the failure.

The standard Host includes an ordinary `rsi.inspector.api` plugin for the local
[Inspector](../inspector/README.md). It requires only the API registrar during
activation, then looks up Profile control and native management at each read;
this avoids a parent Profile activation dependency cycle. Whole-Runtime inspection
is a privileged local operator operation. The frozen factory holds only redacted
immutable declaration metadata, finalized before Host build; it owns no Runtime.
`rsi run inspector` connects to an existing local Service Host through the
operator connection and never starts a service or creates a Session implicitly.

The binary's [native source commands](../docs/subsystems/composition-and-profiles.md)
consume this store directly on a joined blocking worker. They expose installation
and explicit selection receipts independently of runtime staging and retain the
store's validation, locking and atomic publication boundaries.

`NativeAddonStore::read_snapshot` observes an existing store without creating roots,
objects, locks or index files. A missing root returns no store; an existing but
incomplete or invalid store is an error. It uses the same ownership, identity and
bounded index validation as ordinary snapshot reads.
Application bootstrap resolves the config path's trusted first-component OS alias
before this read-only preflight, just as staging does before activation. Nested
symlinks remain rejected.

`AgentPresetManager::authoring_catalog` takes the matching frozen composition and
captures one current native enabled-selection snapshot for pure preset preflight.
It reads existing source metadata without initialization or native execution. The
base `catalog` remains suitable for Host construction and pure Host preview.
Native declared identities extend the preflight allowlist; healthy source does
not attest artifact availability, ABI validity, prepare or activation.

Native-enabled preset compilation salts `rsi_standard_addons` with the frozen
base declaration digest and exact enabled records. Both authoring and the staging
manager use that same declared input. Actual resolved factory identities and
update modes remain independently included in the executable generation's catalog
identity. Installed-only changes do not affect either selected input. Host launch
identity continues to use frozen base declarations. CLI list/show/copy use one
such authoring snapshot; path/delete/default operations remain usable independently
of native source health.

Explicit `rsi addon refresh` runs the ordinary `addons` Application Profile over
the existing local operator connection (currently Linux). It neither starts a
Service Host nor installs/enables sources. An ordinary API plugin owns the local-only
`native-addons.refresh` mutation and forwards it to the existing bounded staging
worker through NativeAddonControl; Inspector operations remain reads. A receipt reports a decimal source
revision, snapshot replacement and selected count, not Session generation or
Runtime convergence. Delivery uncertainty requires inspecting current state
before another explicit attempt; no client or transport retry is implied.
API retirement cancels its pending Control waits before draining registration;
the manager still joins in-flight native work during its own retirement, retaining
the sole Loader's failure fence.

`NativeAddonBuild` captures one bounded manifest without requiring an existing
artifact. `NativeAddonBuildManager` owns an ordinary build service with hard
Process/Sandbox dependencies in an isolated management Profile. Its explicit
`run` accepts a complete caller-supplied environment and admits one build at a
time. Owned work remains tracked through caller cancellation and retirement. Build argv executes through the native
`/usr/bin/env` utility, preserving executable aliases such as cargo/rustup without
interpreting shell syntax. An executable spelling containing `=` is rejected so
`env` cannot reinterpret it as an environment assignment. It requests danger-full-access and reports the actual
unconfined stamp; local builds are trusted user commands, not sandboxed plugins.
The manifest's 1..600 second deadline covers the running command. Timeout or
cancellation terminates and joins the managed group with a 100 ms TERM grace.
Process owns the finite post-KILL settlement limit; filesystem reads/copies have
byte bounds and are not claimed to obey a hard wall-clock deadline. Dropping a
run waiter requests termination; the service retains its source lock, process
and work ownership until actual settlement. Retirement closes admission, cancels
and joins work before dependency release. An already publishing source transaction
remains owned even if its caller drops; delivery uncertainty requires reconciliation.

Each build reserves 64 KiB of raw stdout and stderr tail with exact offsets/loss
markers. A cooperative source-directory lock excludes another participating build.
The captured manifest and declared watch inputs are checked before execution and
again before source publication. Input traversal admits at most 1,024 entries,
32 relative components, 16 MiB per file and 64 MiB of aggregate input bytes. It
rejects symbolic links and special files, represents missing watched paths explicitly,
and rejects watches that include the output artifact. These explicit inputs do
not infer compiler dependencies or make the build hermetic.
Fingerprinting reads inputs sequentially and does not acquire an atomic snapshot
across files. Concurrent edits can produce a mixed observation; the before/after
comparison cannot detect edits that restore the same bytes between observations.
Classification, file hashing and directory enumeration use the same opened
object. Identified links or special files are rejected as invalid build input.
Failures opening or inspecting an input remain I/O errors when its type cannot
be established.
Only an exit-zero, settled, uncancelled build with unchanged captured inputs may
install the exact opened output through the existing source-store transaction.
A failed command never installs an old output. Installation does not enable it.

`NativeAddonStore::enable_exact` publishes a built selection only when both the
latest installed record and the previously observed enabled record still match.
A concurrent install, disable or selection change rejects that compare-and-set
without writing an index. This lets explicit build/watch producers avoid enabling
another writer's output or undoing an external disable. The ordinary `enable ID`
command remains an explicit request to select the latest installed record.

`rsi addon build MANIFEST [--root ABSOLUTE] [--enable] [--output text|json]`
runs one managed build and reports installation separately from optional explicit
enable. Both build and watch check the installed index before running a command.
The CLI freezes the caller's scrubbed child environment, excluding credentials
and shell loader overrides.

`rsi addon watch MANIFEST` accepts the same options and requires explicit inputs.
After the initial build it polls once per second. It retries a failed command
only on changed inputs. Each poll compares the retained declaration bytes before
hashing the bounded input tree. Only changed declarations need parsing. A valid
replacement or loss of directory authority ends the watch and requires a new
invocation. An incomplete edit or input read error suspends execution and is
reported once until it changes. Polling never opens a replacement source root
or installs an OS watcher.

Only `--enable` polls the selected record on idle ticks. An external change to
that record ends an enabling watch and is never reverted. Each enable compares
the exact installation receipt and previous selection. JSON reports preserve
stdout/stderr bytes as hex and whole-stream offsets as decimal strings.
Text reports sanitize terminal controls.
SIGINT, SIGTERM and SIGHUP cancel and join build/output work. Output delivery is
bounded and cancellable under backpressure. Interrupted or lost delivery requires
inspecting source/runtime state before another explicit action; publication is
not rolled back. A source watch cannot reopen a failed Loader or override its
retained-failure admission fence.

Remote Settings mutations use the ordinary [configuration grant owner](../configuration-access/README.md).
Local operators explicitly authorize registered DeviceIds; existing Settings
replace/clear share its revocation fence. Credentials status exposes only
availability, effective source and editability under its owning contract.

Native application connections also publish their exact ApiClient. A daemon
connection reuses its negotiated UDS client; an embedded connection invokes the
current dispatcher with Local origin and one shared 64 MiB input budget. It holds
only a weak reference to the Service owner. This adds no listener or invented
DeviceId. HTTP application connections expose their already authenticated client.
All three retain their existing connection cleanup and domain capabilities.

Standard credential composition explicitly permits the config path's trusted
first-component OS alias, using the same native Files policy as native-addon
bootstrap. It preserves logical HostPaths and rejects links in the untouched
suffix. Generic file credential stores remain strict unless their owner opts in.
## Web retrieval integration

Standard composition includes the default-off [retrieval owner](../../rsi-retrieval/README.md).
Product composition sources merge its exact configuration Domain with other
pre-seal inputs. Native Loader and generic Agent code do not own web policy.

The integration source declares the MCP manifest and retrieval configuration
as its complete plugin [generation inputs](../../rsi-agent/composition/README.md).
Ordinary Session state such as workspace context changes independently of
the executable Tool catalog. Fresh and
incomplete inputs check both owners before reusing a merged seed. The cache
compares the immutable inputs directly. It retains neither a compiler nor
executable authority. A saved Session with both Domains uses its own values.
Choosing or inspecting a preset needs only the current executable catalog.
The provider still checks live authorization when a Tool runs.

Explicit `HostPaths` remain authoritative. The [launch contract](docs/launch.md)
owns product and personal directory selection and the `rsiversi` namespace.
Path discovery creates no directories and confers no permission or confinement.
Windows ACP uses the shared Host with native private stores and byte-verified
shipped presets. Application and provider platform limits still apply;
successful pure preview establishes catalog resolution only.
`start_application` additionally requires an active `ApplicationRunContract` before
returning a runnable Host. Generic `standard_application_host` returns the lower-level
Profile builder, whose successful start may be degraded; SDK callers must check
their required contracts. Optional failed leaves do not reject an otherwise usable
application. A missing entry point closes the Host and retains available diagnostics,
including the child application's typed diagnostic after degraded startup.

The standard Host includes `rsi.acp.host` with an empty endpoint list and a dedicated
`state/acp` observation journal. Local Host Profiles may replace that leaf with
explicit endpoint configuration; the [ACP Host contract](../../rsi-acp/host/README.md)
owns its launch and lifecycle limits. Authenticated application clients receive
only the external-conversation API. The standard Agent preset contributes
`external_agent` for configured-endpoint delegation through that same owner.
External conversations remain separate from native Session durability.

Host Profile single-leaf management is an ordinary product owner over the
[reviewed source transaction](../README.md) and the
[closed configuration wire](../configuration-api/README.md). It captures the
standard composition inputs, refreshes the immutable staged native catalog for
new previews, and uses the existing Profile observation for apply status.
Grant publication and source publication remain separate owned operations.
The `host_profile` Agent tool uses the same owner with its live Session identity.
It can list redacted choices, preview and commit changes; it cannot issue grants
or inherit Local/Device authority. The shipped preset enables it only where the
protected native source editor is available. Definite refusals, including capacity
and shutdown inside admitted work, return ordinary Tool errors. Unknown outcomes
require observing current configuration and application state before further work.
Previews are stateless and completed results are not retained. Local, Device and
Agent each have two short-lived operation slots, including serialized-writer
waiters. Class members share capacity without a per-principal fairness guarantee.
Grant administration rejects non-Local origins before acquiring operator capacity.
The [configuration wire](../configuration-api/README.md) owns the lifecycle contract.

History text search is a separate product owner from Session metadata navigation.
The standard Host stores its rebuildable cache at `HostPaths.cache()/history/v1`,
outside the leased Agent Store root, and publishes the bounded
[history API](../history-api/README.md) to authenticated clients.

Host startup waits for enabled history/cache, navigation and Attention API owners
as well as the managed provider owner, MCP API registration and enabled
Automation owner before returning
the service for client capability negotiation. MCP endpoint discovery/readiness
is independent; an offline endpoint must not prevent the configuration API from
becoming available. Direct
generic Host tests must likewise await the API owners before freezing a client
operation table.
A converged Profile target can still have an owner loading or pending its
requirements; readiness checks each enabled API owner's actual Active state.
A reconstructible cache may need asynchronous rebuilding; publishing a client
operation snapshot before that work settles would permanently omit history from
that connection. The existing 30-second startup deadline covers this readiness.
Pending required owners retain the same readiness deadline even when optional
leaves fail; a degraded status is not proof that their dependencies cannot arrive.
An optional leaf failure may still allow startup. Standard boot emits one bounded
warning on stderr with redacted member identities/states, including absent leaves
whose preparation failed; it never prints raw plugin diagnostics or configuration.

Workspace interval review is composed through the ordinary
[review owner](../workspace-review/README.md). Standard native Session execution
awaits its baseline before effects and final comparison after controlled-work
settlement. Git captures use Files, Process and Sandbox. The standard Host
does not keep a second copy of helper output in the Spill cache. The caller
must supply a capture sink for an output stream that needs later retrieval,
as the shell does for its Session. The product summary Domain is separate
from Agent history. Startup awaits its API before client
negotiation. Review has no staging, restore or rollback operation.

The optional linked [language addon](../../rsi-lsp/core/README.md) exposes
`rsi.lsp` and `rsi.lsp.ui` as explicit Host Profile leaves, plus `rsi.lsp.tools`
as an explicit Agent Profile leaf. None is enabled by default. The configured
provider lazily starts one read-only server per admitted workspace; its service
UI is consumed through the existing authenticated Service extensions entry.
Independent launchers may register the same public factories under their own
addon namespace and verify generation replacement with the public addon testkit.

The standard read-only `output_read` contribution permits Local program calls
with the same bounded cache identity and paging contract as model invocation.
Its structured `text` reproduces safe UTF-8 pages exactly. `bytes_hex` is present
only when rendering replaces bytes (including split code points or unsafe control
characters); callers recover bytes from that field when present, otherwise UTF-8
encode `text`. Paging offsets always count original bytes.

Both editions link [Agent Program](../../rsi-agent/program/README.md).
The `ptc` preset uses Standard's workspace authorities and a foreground
TypeScript coordinator. No preset
enables a Node process when the Host is idle.

## Explicit application composition

The standard Kernel can read completed external tool receipts before any
application Worker starts. The product selects a directory under the Host's
state home per named application source. The writer records the Session,
effect, native Tool result identity, captured registration and original
result. Startup reads a bounded regular file at the exact key and accepts
only the expected identity. It never runs application code to recover it.

`ApplicationCatalogMetadata` freezes reserved application plugin IDs and built-in
Application Profile documents. `StandardComposition` and `ProfileCatalog` require
this input; the Service daemon receives the same metadata as its native clients.
Its deterministic digest describes the application catalog and does not
contribute to Service connection identity. Application arguments, Web paths and
window extras likewise remain application inputs. Native staging reserves the
frozen IDs without constructing application factories. Interface offers are
independently checked; a same-name offer must agree with the linked core.

`ApplicationCatalogProvider` creates application declarations and bounded
owner diagnostics against the current Service composition. `ApplicationComposition`
retains this provider across preflight, native staging and catalog replacement.
The core connection and Service adapters stay encapsulated in the core-owned
application services fragment. The provider selects terminal, Serve, ACP and
presentation factories. No implicit official application catalog is available.

`application_services` owns the local ServingService and LocalBrowserAdministration
contracts consumed by application plugins. The latter retains its API result type;
these product contracts do not add transport dependencies to rsi-application.
The HTTP browser-owner contract is isolated with these contracts in each Service
and application catalog, so independent owners can share a Runtime.

Local browser launch [ensures configuration access](../configuration-access/README.md)
before rotating an existing managed principal. A rejected grant leaves its old credential and live leases
usable. Conditional rotation verifies the previously observed slot identity under
the registry's commit lock, so deletion/recreation cannot issue an ungranted
principal. First creation has no old credential to preserve: grant failure retires
only its exact newly issued token. Cleanup errors remain explicit.

A failed local-browser grant retains its managed principal while retiring the
failed credential, so a later launch can still access drafts owned by that DeviceId.
Only explicit device revocation removes this principal.

Application catalog assembly checks that its factory IDs exactly equal the frozen
metadata's reserved application IDs before merging Service factories or application
extras. This check runs on preflight and every staged catalog rebuild. Missing or
undeclared factories fail before activation; extras retain their separate role.

Local browser launch is single-flight within one Service owner: concurrent and
later calls share its first successfully authorized managed credential. A failed
attempt may retry; a successful credential is never silently rotated by another
call on that owner. Revocation remains effective until an explicit owner restart.

The execution resolver publishes one common lease boundary for Local and SSH.
Its Local provider freezes the Host's Sandbox, Process, Duplex, PTY and Files
capabilities together with explicitly captured program/environment selections.
Clones of the standard composition share their frozen coding tools. The
resolver factory and Local provider retain just the immutable program catalog
from those tools. Shell Job registration needs only the shell kind.
SSH selection delegates to the target owner without substituting Local resources.
Each lease retains its authenticated origin, rejects revoked devices and retires
with its provider owner; queued and accepted operations keep their existing bounded
permits through settlement. Session and workspace ingress must pass the lease
as live runtime authority, independently of durable coordinates.

## Local Node enablement

Standard Service and Application roots use the same three-minute transition
deadline, including verification of an installed extension's complete immutable
dependency closure. Embedding into an existing Runtime inherits that Runtime's
explicit policy. Meta's generic default remains thirty seconds. Expiry abandons
the waiter; native verification owns its handles until it settles, and activation
failure cannot publish the process service.

The [standard Host](../docs/subsystems/composition-and-profiles.md)
enables `program-runtime` with automatic [Local discovery](../../rsi-agent/program/README.md).
An active Program entry means the service is available. Finding a compatible
executable happens on first Local use. The separate `node-runtime` is
optional. It requires an [absolute executable path](../../rsi-node/core/README.md)
and an explicit environment allowlist.

To override discovery, edit a writable Host Profile. Configure `program-runtime`
directly or set `{"shared_node_runtime": true}` and configure and enable
`node-runtime`. Process plugins can also use the shared runtime.
The [leaf editor](../configuration-api/README.md) previews and commits a change
to one leaf. Runtime changes require a Host restart (`UpdateMode::RestartRequired`)
and interrupt existing runs. Applications select the same Host Profile.

Enabling a Profile leaf prepares its evaluated saved configuration through the
resolved factory before publication. ProgramRuntimeFactory rejects invalid explicit
Node configuration, including for custom instance names.
Disabled leaves may remain unconfigured until an explicit configuration edit.
The resolved factory owns static validation for enabled and disabled leaves.
For an explicit edit to a disabled Node or Program leaf, a factory input
refusal maps to the leaf editor's configuration error. Resource and lifecycle
errors remain distinguishable.

The editor changes only the selected
root. A final single-field patch for the same leaf and field can be updated
in place, preserving comments. Other steps and included sources remain
untouched. Publication uses the prepared edit under the Profile writer.
The review binds the opened file generation as well as its original bytes.
The service uses a frozen Host per request. Where native addons are
available it rechecks admission and the selected immutable catalog before
publication. A replaced generation requires a fresh review.
The writer checks the root and dependencies before and after staging. A
failure to observe the published generation cannot undo a successful rename.

## Local Deploy Check enablement

The Linux standard catalog includes a disabled `deploy-check` leaf during pure Host
preview, so configuration patches have the same target before daemon startup.
Actual activation requires the daemon composition's nonserializable authority;
an embedded Host cannot start the owner, listener or browser. Configure the
absolute private directory and pinned runtime, enable the existing leaf, then
start the selected Host daemon. [Deploy Check](../deploy-check/README.md) owns rules,
grants, intake diagnostics and manual redelivery.

The standard CLI captures the [selected Documents directory](docs/launch.md) and
supplies the product-owned [default workspace policy](../workspace-default-api/README.md).
Library compositions provide this directory explicitly; they never infer a
workspace from process CWD. The generic Workspace registry retains its own
registration and filesystem admission rules.

## Live Agent settings

`rsi.history.agent_search_enabled` and `rsi.auto-review.enabled` default off.
`rsi.auto-review.safe_calls` defaults on. While review is disabled, the
[permission](../../rsi-agent/permission/README.md) for a new root Session
uses at most workspace write in place of a saved Auto default. A narrower
sandbox and the prompt policy are preserved. This leaves the saved choice
intact and does not reopen a previously frozen Auto Session.
Both namespaces and
`rsi.subagent` are Local owner settings. The shipped Profile defaults to one
level of delegation and eight live descendants per root. Owners can change
either limit up to its [protocol ceiling](../../rsi-agent/kernel/README.md).
Defaults are resolved in memory, without a required user document. [Child selection](../../rsi-agent/turn-protocol/README.md#child-model-selection)
and [history](../history/README.md) own their effects.
