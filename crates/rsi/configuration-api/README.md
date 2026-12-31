# rsi-configuration-api

The [wire contract](wire-contract.json) covers managed Anthropic and Gemini
deployments, the enhancements catalog, reviewed installations, retrieval
providers and connector management.

## Enhancements catalog

`enhancements/catalog/1` is a read-only configuration-authorized aggregation over
the active Host's authoritative owners (`OperationAccess::Credential`,
`OperationEffect::Read`, 1 KiB request, 64 KiB response). It requires the
caller's configuration grant through `ConfigurationAccess::admit` and never
invokes writes, downloads, or external processes.

The built-in `auto-review` and `session-search` entries report the current
owner Settings switch as `live_setting`. Their action opens the corresponding
settings page. Neither requires copying a Profile, restarting a Host or editing
a leaf. A device without owner authority cannot change these switches.

Each entry separates four authoritative dimensions without duplicating
authorization logic or retaining a secondary lifecycle cache:

1. **Host availability (`availability`)**: derived from the running Host's single
   compile-time composition manifest (`edition`: `core` or `full`,
   `compiled`, `platform_supported`, `requires_node_runtime`, and live
   `missing_runtime_config`). Program execution needs Node.js. Built-in
   [automatic discovery](../../rsi-agent/program/README.md) satisfies the
   configuration requirement. This read never probes a binary. Shared
   runtime settings are separate.
2. **Installed vs leased package generations (`package`)**: strictly gated by
   the same managed-slot owner check (`PackageMarket`) as `package-market/*`.
   Callers without `PackageMarket` ownership receive
   `package_authority: "owner_only"` and `package: null` on every entry without
   touching `PackageStore`. Owner reads perform a purely read-only observation
   without creating directories, locks, or pin files: under lock contention or
   unreadable store metadata, the response reports
   `package_authority: "unavailable"` with a domain-owned
   `package_unavailable_reason` (never fabricating empty selections or zero
   leases) while leaving Host Profile rows usable. When available, entries
   report the selected digest, exact provenance (`signed` with 128-byte
   repository authority and canonical decimal string `sequence`, or `local` —
   never badged official), currently leased generation digests
   (`leased_digests`, bounded with explicit `leased_digests_truncated`), and
   `stale_lease_present`. Package leases protect bytes from collection and do
   not alone claim active serving state or a Host-wide restart requirement.
3. **Configuration readiness (`configuration`)**: directly delegates to the
   write path's own Profile root check, leaf grant gate (`scope`), and
   single-pass stateless leaf preparation over one admitted source snapshot.
   Unreadable or corrupt Profiles report `profile_writable: false` consistently
   across all entries. Blocking causes are domain-owned opaque codes
   (`blocking_reasons`, such as `profile.read_only`, `profile.no_user_root`,
   `auth.missing_grant`, `edition.not_compiled`, `platform.unsupported`,
   `runtime.missing_node_config`, `leaf.not_in_profile`,
   `leaf.disabled_ancestor`, `leaf.preparation_failed`, `profile.conflict`,
   `package_market.owner_only`, `package_store.busy`,
   `package_store.unreadable`), paired with a structured `next_action` and
   ordered `guidance_steps` tailored to the current state. The action
   `copy_profile` covers making a writable copy once. An active Program
   on a read-only profile requires no setup steps. Readiness describes
   changing the profile independently of the running service.
   **Invariant**: whenever an entry reports `status: "ready"` and
   `editable_leaf_mode: "single_leaf"`, immediately invoking
   `profile-leaves/preview/4` on its `target` with `proposed_enabled` succeeds
   unless a concurrent external source edit or grant revocation intervenes.
4. **Live runtime (`runtime`)**: live Host `desired_enabled`, `observed_state`
   (`active`, `partial`, `pending`, `loading`, `failed`, `disabled`, `absent`,
   or `unknown`), item-scoped `restart_required`, and `session_pinned_note`
   derived by feature plugin identity directly from `ProfileControlContract`
   (excluding shared base prerequisites such as `rsi.browser.runtime-pool` from
   feature activation). Host-wide restart state is reported once at the catalog
   top level. Source publication never implies runtime activation, static UI
   descriptions grant zero authority, and lost mutation replies require a fresh
   read rather than automatic replay.

`retrieval/providers/2` is an explicit configuration-authorized read. It takes an
empty JSON object and returns bounded `search` and `fetch` provider descriptors
(`id`, `title`, `description`, `credential`) advertised by the active
Host retrieval owner without contacting any external network service or
disclosing credentials. The credential is the fixed `exa` or `deepseek`
target, or `null` for direct HTTP/S.

Browser configuration calls use the authenticated cookie device for grant,
owner and revocation checks. This includes status and credential reads. A
shared conversation principal conveys no configuration authority. Local
operations remain Local-only.

`providers/quota/1` is an explicit configuration-authorized read. It accepts
only a deployment name and expected desired revision. It returns a
[provider quota](../../rsi-ai/protocol/README.md) with `available`,
`unsupported`, `unavailable` or `expired` status. Expired includes credentials
that the provider no longer accepts. Missing local credentials and unreachable
services give unavailable. The caller cannot supply a destination or a key.

## Package selection

`package-market` is available to Local and the current managed Web owner.
The check uses the actual credential even when browsers share a Session
principal. Ordinary configuration grants do not suffice.

`status/2` reads up to 50 selected names and digests in name order. Pass
the last name as `after` while `more` is true. Only the first page carries
the open listing, launch default, saved sources, Settings scope and revision
and latest installation status. This read never contacts a publisher.
`discover/2` takes an explicit `source` with repository name, root URL and
pinned public key. It verifies the signed index and rollback receipt and
opens a Service-local listing. The listing shows the compatible offers
and their current installed digests even outside the installed page.

An optional `save_version` requests a revision-checked upsert of that
verified source in `rsi.market.sources`. Source ID is the signed repository
authority. A saved source with the same ID is replaced only by an explicit
save. `forget-source/1` takes the ID and Settings version. Removing the final entry
clears the section. The launch default remains independent. Omitting a save
leaves no source setting. The 32-authority limit matches the store's trust
table. Forgetting a source never erases rollback protection or installed
packages.

`review/1` takes a listing ID and package name. It verifies the root and
transitive manifests against the signed listing for this platform before
returning `operation_id`, `source_id`, `name`, `manifest_sha256` and a
`dependency_closure_digests` map from dependency names to exact digests.
`install/2` consumes precisely that review. Each new review supersedes the
previous unsubmitted one. Switching listings cannot retarget a review, an
in-flight download or publication. The Service uses the reviewed source,
files and trust identity throughout. Changed inputs, expiration or a
newer rollback receipt require another review. `remove/2` compares the
reviewed installed digest. Successful changes include the first selection
page. Selection affects future launches.

An admitted installation belongs to the mutation executor even if the
response or a progress observer disconnects. `operation-status/1` reads
the current or last operation by ID. Passing `wait_while` with a live phase
waits for a change without polling. A missing or superseded ID has no
known outcome. Read the selection before retrying. The Host keeps a
single in-memory status, with no durable operation log. `cancel/1` acts
only on the named operation. Dismissing an unsubmitted review releases
its manifest bytes by that ID without changing the latest installation.
Cancellation is accepted during download
and staging up to the package store's last producer check. That check
atomically changes the phase from `installing` to `publishing`, or refuses
publication if cancellation won. Later cancellation returns the current
phase. Terminal outcomes are `installed`, `cancelled` and `failed`.
Transport, input, trust, changed review or selection, dependencies, busy
store and in-use generations have distinct failure categories.

All `agent-presets` operations retain the caller's configuration grant.
They use the current Agent composition source and its existing
[catalog](../../rsi-agent/presets/README.md). Discovery, source I/O, parsing
and pure compilation run outside the async executor. No operation activates
a generation. `list/3` returns mode visibility (offered, legacy or hidden),
`legacy_enabled`, and the ordered catalog with the winning source class
and any diagnostic for each row. The response carries the effective default ID
once, even when missing from the roster, and the Settings version observed with
that choice. The version is a precondition for a separately authorized Settings
write. Health reports pure Profile compilation. `resolve/1` probes the
winning directory for the supplied ID or the current default when omitted.
It returns the ID and its compilation diagnostic, or JSON null when absent.
Unrelated directory entries do not limit an exact lookup.

`document/2` returns the exact TOML root, including a readable source that fails
compilation. Missing IDs and invalid document bytes have distinct domain errors.
Only a writable user source carries a revision. Its visual controls represent
literal plugin switches in root steps, including an implicit enabled value.
Expressions, groups, includes and later patches retain their native semantics.
These declarations make no claim about effective activation.

`form/1` translates an unsaved draft between controls and TOML without reading
a preset, evaluating code or persisting anything. A draft holds the root text
and any pending changes to literal switches by instance ID. The client needs
this translation only to change views after editing. Saving submits the same
draft directly. An invalid visual change fails without writing.

`put/1` copies a named source into an unoccupied user ID or replaces the root
of a writable preset against its observed revision. `delete/1` takes the same
ID and revision. The catalog owns source validation and conditional publication.
A receipt identifies the affected ID. A rejected operation reports a closed
reason. A lost or mismatched receipt or uncertain publication requires a
fresh read before another decision. Clients never replay writes automatically.
The owner-only `set-legacy/1` updates the sparse `legacy_enabled` preference
against the observed Settings version and preserves other selections and roots.
Picker visibility never changes a saved choice.
Changing a hidden default requires the same configuration grant and observed
version as any other selection. A filtered roster never overwrites the catalog.
Default selection uses the `rsi.agent-presets` Settings namespace. Session
selection continues through the revision-checked Draft command.

List, resolve, document and delete requests are at most 1 KiB. Encoded lists
are at most 16 MiB. Documents, forms and put inputs are bounded to 4 MiB.
The catalog owns filesystem and metadata limits. The API encoder reports
capacity exhaustion without truncating source.

Host pages also carry an optional last completed update with decimal command identity, closed origin, outcome and failure categories. This is not an action receipt or an authorization to retry. Non-Host pages omit it.
`partial` means the ordinary reload accepted its desired target and retained
successful leaves while reporting a primary failure without compensation.
`rolled_back` and `degraded` retain their executable-input restoration meanings.

The typed configuration-grant API carries redacted authority status and a
Local-only grant snapshot and CAS mutation. Revisions are exact canonical
u64 decimal strings; lists contain at most 64 unique ordered DeviceIds.
Mutation replies must advance the supplied revision once and reflect the
requested membership. Malformed or lost mutation replies remain unknown;
this client never replays a grant change. Endpoint implementations and durable
policy belong to the [configuration owner](../configuration-access/README.md).

`configuration/plugins/3` is a separate grant-gated read. Its explicit target is
Host observations, a current preset preview, or a Session's resident generation.
The preset target carries a logical preset ID. A preview selects and compiles
its winning source directly, including when an unrelated preset is broken or
the roster is full. A broken winner reports its root class and unavailable
status. Session reads use the Session ID and enforce the actual ingress
caller's execution-location access in addition to the configuration grant.
The source receives that origin and borrows the admitted request. The client
checks the result against its original request when it decodes the reply.
Session reads peek at residency without pinning, preparing or building a generation. A cold
Session reports `not_resident`; it is never presented as the current preset.
Pages contain at most
64 flat instance/plugin identities and closed observed lifecycle states, within
64 KiB; at most 8,192 desired/observed identities are represented. The desired
tree revision and observed Profile-status revision are distinct decimal strings.
Host pages order the union of desired and observed instance IDs. Only the
requested slice materializes owned plugin identities and diagnostic lists.
No configurations, raw errors, source paths, Runtime graph or dependency keys
are present. Closed reason categories have fixed guidance, and implementation
origins distinguish linked, native and unresolved factories. Preset root classes
are path-free. Pagination must restart if the target, revision pair, availability
or source digest changes. Only Host carries aggregate health and watcher state. Host observations read
Profile lifecycle; Session observations describe the successful activation captured
in the retained composition manifest, not current per-instance lifecycle. The
page target identifies the source, and the GUI labels Session rows as pinned
manifest evidence.
Disabled,
unobserved and active are separate states; configuration alone proves no running
generation. The client validates the echoed offset, complete page progress and
bounded identifiers before exposing a result.

## Managed models

Managed-provider operations carry at most 64 exact provider definitions within
1 MiB of compact JSON for the definition array. Each concrete provider owns
its configuration shape. A read checks the returned array. A replacement
checks the proposed array before dispatch and requires the reply to echo those
definitions and the next desired revision. An identical echo inherits the
checked bounds. Both paths check revision order and the 4 KiB diagnostic
limit. A malformed mutation response leaves the outcome unknown.
Rust snapshots share the deployment list. An editor takes ownership for a
replacement and only copies a list still used by another view. The wire
representation remains an array.

Credential configuration accepts a closed provider kind and validated owner-local
slot. All provider credential operations negotiate version 3 together.
The status read takes an array of one to 64 such references, matching the
deployment limit. Validate the entire request before accessing Credentials.
The reply has exactly one redacted status per input, in request order. It
retains duplicate positions and carries availability, editability, a bounded
store location and closed failure categories. An unavailable status is
distinct from a missing key. Authenticated callers may read this redacted
status without a configuration grant. Editability describes the store.
Set and unset require configuration authority and target one slot each.
Provider keys supplied to Set or transient discovery contain 1 to 65,536
printable ASCII bytes excluding spaces. Both operations reject invalid keys
before storage or provider I/O. They never return the submitted text.
Determinate storage failures carry the closed
`CredentialStoreFailure` domain payload. After decoding this known failure, the
typed client reports `Backend` with only the category's safe diagnostic; the wire
dispatcher never receives that `Backend` as a mutation result. Writer lock timeout
remains `Capacity`; uncertain writes or malformed replies remain `OutcomeUnknown`.
Set and unset return an
exact operation receipt; there is no remote resolve, implicit provider apply or
default selection. Secret serialization is restricted to immediate set or explicit
transient discovery requests; it never enters a response or retained setup view.

The configuration-authorized `providers/remove/1` mutation takes only
`deployment`, `expected_revision` and `remove_credential` within 1 KiB.
It returns the committed `snapshot` and a separate `credential` outcome.
`kept` means no cleanup was requested, another managed route still uses
the address, or the new configuration did not converge. `removed`
and `absent` describe the stored entry. `failed` and `unknown` leave
the confirmed provider removal in place. Reconcile uncertain outcomes
by reading the configuration and credential status before another edit.
The caller cannot supply a credential reference or secret.

The [deployment owner](../managed-providers/README.md) accepts exact named
routes and keeps their provider-specific configuration together. A provider
edit replaces one deployment against its desired revision. Optional model
maps, request paths and retry policy are omitted while inherited. Removing
a model also removes its overrides. The public catalog reports the effective
profile without provider credentials, wire mappings or another settings copy.

A deployment can supply `retry_policy` using the validated
[AI retry policy](../../rsi-ai/protocol/README.md). Absence uses the
adapter's policy. A custom policy can select failure kinds or
[exact provider codes](../../rsi-ai/provider/README.md).
Zero retries disables automatic retry. Opting in to
language regeneration can incur duplicate charges for a dispatched
generation. It grants no additional tool or image execution authority.
Adapters [own the model settings](../../rsi-ai/openai/README.md#model-settings).
The [Anthropic](../../rsi-ai/anthropic/README.md) and
[Gemini](../../rsi-ai/gemini/README.md) families use provider-local credential
slots and the same revision check. The [DeepSeek adapter](../../rsi-ai/deepseek/README.md) has a fixed
translation for each supported reasoning level.

`providers/discover/2` takes a closed request identity (provider kind, endpoint and
owner-local credential slot) and an optional transient key before a deployment
exists. A supplied key is used only for this read; otherwise the slot is resolved.
The reply echoes only the non-secret identity. It returns at most 4,096 candidate
model identifiers with optional display names and token capacities, within
4 MiB. Discovery requires configuration authority and performs provider I/O;
it does not register routes or persist configuration. The ordinary Models API
continues to enumerate only configured routes without provider I/O.
Its `Read` effect selects cancellable work ownership, as defined by the API
protocol; it does not confer configuration authority or imply absence of HTTP I/O.
Discovery byte limits are enforced by the upstream HTTP body reader and the API
reply encoder/transport. Provider parsers validate candidate semantics; the client
checks the echoed request identity and candidate semantics after bounded decoding.
Typed intermediate snapshots are neither revalidated nor serialized merely to
measure them. Field/count bounds alone do not bound JSON-escaped reply size.

## Connector management

`mcp-configuration` uses the authenticated caller and holds the configuration
grant through each operation. A Local operator or the device occupying the
managed browser slot may manage local stdio. Other granted devices see HTTP
configuration and redacted live status only. A request body cannot raise
the caller's tier. The SSH owner retains its separate target grants.

The Host derives redacted status from admitted endpoints and verified
manifests. The API encoder bounds the complete reply. The receiving
`McpClient` validates the decoded status and refresh observations, including
server and Tool identities, canonical epochs and readiness.

- `read/1` returns the editable servers, exact private Settings version, caller
  stdio capability and live status. Profile entries stay fixed. On reads and
  save receipts, `status.settings_pending` also covers a saved version that
  was superseded before the Host observed live status. When pending, live
  Tool choices can belong to a different definition of the same server.
- `scan/1` is owner-only. An explicit request reads the Host's Codex, Claude Code,
  Kimi Code, Z Code and Antigravity user files. It returns inert candidates and
  per-source outcomes. No command runs and no environment values, HTTP headers,
  token fields or OAuth settings are imported. Missing or invalid sources do not
  obscure the other sources. Selected imports are disabled and have no selected
  Tools. A later explicit enable requires review of the executable and arguments.
- `save/1` applies one edit, deletion or reviewed import batch at the observed
  registration and revision. A newly enabled or changed stdio command requires
  explicit confirmation. A replacement secret gets a fresh owner-local reference.
  The Host stages it through Credentials before the conditional Settings write.
  A determinate rejection removes staged secrets. An uncertain outcome preserves
  any possibly referenced secret and requires a fresh read. No write is replayed.
  Caller cancellation does not abandon admitted work. A successful write returns
  the saved version and visible servers separately from live convergence.
  `applied` means the changes reached the live owner, `pending_reload` means
  they await application, and `failed` reports the closed connection failure.
  Existing credentials cannot be rebound to a different server or destination.
  The owner reserves `rsi.mcp` slots named `managed-` plus 32 lowercase hexadecimal
  digits for its generated secrets. After a successful replacement or removal
  it clears only those slots no longer in use by any managed, Profile or SSH
  server. Named and shared credentials remain. A cleanup failure sets
  `credentials_retained` on the receipt and leaves the committed settings intact.
- `probe/1` performs isolated discovery and reports the Tools or closed failure
  for the enabled server at the requested saved version. It requires the same
  stdio tier and uses the confirmed launch definition.
  It retains no trial catalog or process and makes no Settings write.
- `refresh/2` without a target applies pending settings and refreshes HTTP
  servers only. A named browser refresh also selects HTTP only unless the
  managed browser owner supplies the reviewed Settings `expected` version
  for an editable server. A Profile command is outside that version.
  The MCP owner checks its registration and revision under the same admission
  as configuration and discovery. A stale confirmation reports
  `catalog_changed` without starting a process. Local callers can still
  refresh a named saved command directly. SSH has separate authorization.

## Connector authorization

MCP authorization uses separate finite `mcp-configuration.* / 1` operations.
For an explicitly configured [HTTP connector](../../rsi-mcp/protocol/README.md)
`oauth-start` opens a single-use loopback listener and returns an authorization
URL. The input contains a server ID and a fresh, browser-generated
`request_nonce`. `oauth-wait` observes the outcome and `oauth-cancel` cancels
the same attempt. All three use the actual initiating credential's device
identity and nonce, even for devices sharing a conversation principal.
An unrecognized attempt never exposes another device's link or result.

Waiting releases configuration admission. Cancellation, retirement, revocation
and a three-minute deadline stop pending external work. A successful callback
can replace only its configured credential, after confirming current authority
and the same server definition. Cancellation after publication begins cannot
undo that write. Use credential status to reconcile a lost reply. A failure
leaves the previous credential available. Only the access token is saved in
Credentials. A user may explicitly reconnect or remove it. Pending flows,
callback codes and refresh tokens are never persisted.

### SSH stdio

The version 2 `ssh-get`, `ssh-put`, `ssh-remove` and `ssh-refresh` operations use exact
target/server stdio grants, independently of ordinary configuration permission.
Requests and replies carry the [SSH server](../../rsi-mcp/protocol/README.md)
directly. Its transport requires a target, command and working directory. An
explicit transport discriminator or fields for other transports are invalid.
One grant must include every referenced credential; permissions from separate
grants are never combined. Refresh also obtains the caller's target Use lease.
Checks precede credential resolution and remote process work. Local stdio entries
cannot be changed through these operations.

The product persists the complete bounded SSH stdio document in its own Storage
Domain (64 servers, 256 KiB). Its monotonic document revision fences every
mutation and refresh, including deletion and recreation. Reads return only the
selected authorized server and the document revision. A committed mutation may
report a connection-apply error separately; it never pretends to roll back durable
configuration. Cold startup restores configuration without reconnecting; explicit
refresh supplies current authority. The MCP owner merges HTTP, Local stdio and SSH
stdio identities before applying them, rejecting collisions and aggregate limits.
Status, explicit refresh and credential setup each require a held configuration
grant in their Host handlers. Status contains closed readiness/error categories,
transport kind, epochs, last verified digests and bounded Tool name choices, without
URLs, commands, environment values or server instructions. A remote caller can
refresh HTTP endpoints. Local stdio refresh requires the [owner tier](#connector-management).
Credential actions bind both server identity and the exact current owner-local
reference. Secret writes have independent receipts and are never replayed.
`retrieval-credential/{status,set,unset}/1` accepts a finite `provider` target.
Only Set accepts a `secret`. The
[retrieval owner](../../rsi-retrieval/README.md) supplies the exact binding.
Every Host handler retains the actual Configuration grant through completion.
Status identifies the target and reports redacted availability and editability.
Receipts contain no secret or local store path, and never enable Tools or
submit a search or fetch.

The Plugins wire contract is v3. It includes an explicit target, asynchronous
resident-generation lookup, health/watcher evidence and the typed last update
attempt. Earlier versions are unsupported; in-tree clients use v3 together.

Host Profile leaf management uses `profile-leaves` catalog, preview and commit
v4. Grants and set-grant use v3. Catalog identifies the selected writable
Host Profile when the running source belongs to the user catalog. A built-in,
packaged or unrelated file supplies no editable selection.
Catalog pages contain up to 64 profiles or leaves. The 128 KiB catalog
reply limit accommodates all 64 bounded identities even with JSON escaping.
Its exact root identity, user Profile, leaf and enable/disable/configuration
operation require an explicit Local-issued scope grant for human clients, including
a Local caller. Device callers also retain their existing configuration admission.
Native Agent tools use actual Turn authorization: Full access or per-call approval,
with independent `require_approval` preserved. Their distinct Session principal authenticates
management calls; Agent principals cannot be stored in the grant document.
The Tool reports a source owner's explicit ownership refusal as Unauthorized,
not as an unknown write outcome. Unavailable outcomes retain reconciliation guidance.
Local grant changes are unavailable through remote authentication.

The same grant document owns a closed scope union: Profile leaf change, exact SSH
target use, exact SSH target management, or exact target/server stdio management.
The latter binds a sorted unique list of at most 32 `rsi.mcp` credential references.
No scope implies another scope, and ordinary configuration grants imply none of
these SSH scopes. Local host-key and authentication-identity trust remains a
separate Local-only operation. Grant storage uses domain version 4 with a typed global and retains
the existing CAS, gate-close, Storage-fence and admitted-operation drain contract.
Earlier grant stores, including stored Agent grants, are unsupported. They must
be explicitly reset or replaced with fresh state before startup; boot does not
silently discard grants or migrate their authority.

The source owner returns bounded redacted catalog metadata and stateless previews.
Preview reports the opaque `previous_version` of the existing source. A
successful commit reports the published `version` when the owner can observe
it. Versions cover the effective source program and the exact root file
generation, including a replacement that restores identical bytes. To undo
an edit, match the saved version, plugin and target against a fresh preview
of the inverse. Only submit that reviewed inverse. An absent version or a
mismatch leaves the current source untouched.
A preview binds original source, dependencies, the proposed change and the frozen
catalog to one Host epoch and review digest. It retains no source, Host, permit or
server ticket after the call. Commit supplies the target, literal change and review
digest again; the owner rechecks authority and prepares the exact change under its
serialized writer before publication. Changed inputs return Conflict.

The completed result is returned directly and is not retained. There is no receipt
lookup, preview inventory or discard operation. Source publication, directory
durability and observed runtime application remain separate fields. A lost response
is unknown; clients refresh current desired/applied state before choosing further
work and must not describe that observation as proof of the original operation.
Commit replies echo the redacted preview. Malformed mutation replies remain unknown.

Requests are at most 128 KiB, configuration 64 KiB / depth 32 / 4,096 values,
catalog pages 64 leaves or profiles, catalog responses 128 KiB, other
responses 64 KiB and grants 256 exact scopes. The grant document, including its
current revision, must fit one reply. A change
that cannot fit returns `Busy` and leaves the previous revision intact. Every
accepted request advances the revision once, even when membership stays the
same. Each page lists the caller's
allowed changes in operation order from one observation. The list is advisory.
Preview and commit each acquire their own authority for the exact target. Local,
Device and Agent each have two short-lived operation slots; writer waiters hold
those slots. Grant changes have four separate slots. Source/grant publication is
serialized. There is no per-principal fairness guarantee. Admitted writes survive
response loss; revocation closes authority before publication and drains work
already admitted under the revoked grant. Preview completion retains no capacity.

## SSH targets

The `ssh-targets` version 1 operations provide a bounded catalog, candidate CAS,
Local-only trust confirmation, connection, disconnection and target directory resolution. Candidates contain
only an identity, display name and strict literal endpoint. Expected revisions
are canonical decimal strings; zero means creation and is never a stored revision.
Responses reveal a pinned host-key fingerprint, current connection epoch and
missing program selectors, never identity paths, private bytes or credential values.
Every mutation names the negotiated Host epoch. Catalogs contain at most 64 targets;
request and response limits are 32 KiB and 128 KiB. Unknown fields are rejected.
The owner uses the existing leaf grant union's exact SSH Use and Manage scopes.
An authenticated device's ordinary configuration grant permits candidate submission,
not trust confirmation or connection. Local trust explicitly supplies and confirms
the public-key fingerprint and selects a bounded absolute identity path.

Directory resolution requires current Use and an exact target revision. The pinned
Execution lease performs canonicalization on the target; returned coordinates are
validated data and do not authorize subsequent registration or file access.
Connection mutations also compare the last observed connection epoch, so an old
view cannot disconnect a replacement connection.
