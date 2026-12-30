# rsi-mcp

The opt-in `test-support` parser seam returns the JSON-RPC result and the SSE
messages and terminal error class. It also checks encoding round trips and SSE
chunk invariance between a complete input and one selected chunk size. The seam
admits at most twice the frame byte limit and 128 SSE messages; these are test-work
bounds, not transport-stream limits. Seed bytes live beside the owning tests.
Deterministic corpus tests assert expected messages and error
classes independently of those invariants; no transport is opened.

`PrivateMcp` attaches only an already caller-confined managed process, freezes a
complete bounded catalog and permits only selected tool names. It resolves no
credentials and publishes nothing to the shared manifest. Failed discovery
closes the process; explicit close awaits settlement and Drop starts retained
transport teardown. Deterministic stdio fixtures cover these boundaries.

Discovery keeps server order and matches the configured selection by exact
raw name. Every configured name must be present, including under the private
all-tools policy. Missing selections and duplicate advertised names reject
the whole candidate. Handshake metadata moves into the admitted manifest.

A private protocol owner may explicitly construct a service with
`new_with_all_discovered_tools`. This constructor policy selects every discovered
Tool in that service's frozen manifest, within the same aggregate limits. It
does not change the normal configured-name policy, modify Settings or grant
authority to any other service. Selection remains frozen in the manifest and
must be compared again before restoring a saved Session.

`McpToolsFactory::with_service` binds a prepared private MCP service explicitly
instead of looking up the standing Host service. Its owner prepares discovery
and supplies the matching frozen manifest before Agent catalog publication,
retains that exact service through admitted work, and shuts it down after
settlement. The ordinary global factory and private factory use the same Tool,
Domain and contribution registration path; private providers never modify the
Host's configured endpoints or inherit its credentials implicitly.

HTTP management reads the requested transport from the current admitted
Settings section by exact server ID. Credential and authorization checks
do not hydrate other endpoints, tool selections or Local stdio. A saved
edit is visible before refresh. Connection refresh still assembles the
complete set. The Local profile is decoded from borrowed configuration
during preparation and activation.

The ordinary MCP owner retains connection work through cancellation and retirement.
The Tool contribution registers the exact [bounded state](../../rsi-agent/composition-protocol/README.md)
from the selected generation. Its single validated decode supplies both
the Domain definition and the Tool declarations. An empty list has no
schema or metadata to measure. Nonempty typed manifests must also fit
when serialized with all fields required by the codec.

Fresh composition obtains a verified manifest snapshot. Private owners use
`McpService::manifest_snapshot` to encode directly from the current frozen servers.
Offline restoration receives its saved Domain seed. HTTP and managed stdio implement the same finite RPC owner,
which validates frames and response identities before publishing results. Its
registry exposes no permission shortcut around normal ToolPolicy admission.
Each frozen server carries the [protocol's immutable catalog measurements](../protocol/README.md).
An endpoint publishes its refresh number, connection state and last verified
manifest together. A retry clears the previous error and reports disconnected
until verification completes. The last verified tools stay visible while the
endpoint is unavailable. Overall readiness uses those same observations and
the aggregate catalog limits without cloning schemas or assembling a
composition seed. For an observation paired with a saved definition,
readiness requires that definition's registration and revision to match
the applied and current Settings. Tool/resource
dispatch compares frozen digests, retaining exact schema and target fencing.
Frozen catalogs enter aggregate validation in ascending server-ID order. The
protocol checks the complete catalog. Tests compare admission with actual
manifest encoding at the Domain byte, node and depth boundaries.

Each discovery list admits up to 16 parsed result pages. Their combined compact
JSON size includes metadata and cursors, even for empty lists. Each page must
also meet the Domain JSON structure limits before its entries are consumed.

Each connection starts in modern mode. Only the discovery fallback switches
it to legacy framing, before initialization. A fresh connection has no prior
session, header rules, subscription or failure. The first failure is terminal.
The negotiated legacy version and first valid HTTP session ID belong to that
connection. A changed session ID or second subscription acknowledgment
invalidates it. Modern HTTP validates every advertised Tool's parameter
annotations during discovery and retains rules only for annotated Tools.

HTTP requests disable automatic decompression even under Cargo feature unification;
encoded responses are rejected before frame parsing. Server-request replies on the
idle event stream have the same 30-second operation bound as ordinary exchanges.

SSE framing is independent of transport chunks. It accepts LF, CR and CRLF,
including split CRLF and an initial split UTF-8 BOM. Lines and accumulated event
data retain their frame limits. Incremental consumption yields after 16 KiB or
64 messages without rejecting a larger transport batch. Incomplete events at EOF
are not dispatched. Ordinary HTTP RPCs finish on the first complete correlated
response; preceding notifications are processed in order, and trailing events
are outside that exchange. Subscriptions retain their separate stream lifetime.
Tool calls move the argument tree into the parameters. HTTP and stdio encode
the bounded JSON-RPC envelope directly from those parameters before waiting
for the connection. Only modern HTTP retains the projected header values.
Each exchange marks dispatch on its own request future immediately before
the HTTP send or first stdio write.
Business requests retain their exact connection epoch through preparation and
waiting. At most nine requests may be outstanding per connection, including
preparation and the single active exchange; further requests fail with Busy.
The endpoint gate bounds preparation across connection replacement; the transport
gate bounds framed RPCs, including discovery that does not enter the business gate.
Both use the same outstanding-request ceiling and retain their distinct lifetimes.
Prepared requests wait fairly at the exchange gate with at most 1 MiB of encoded
payload each. The 30-second business deadline includes preparation, waiting and
exchange, and is never renewed on dispatch. Caller cancellation or timeout before
exchange only releases admission. Once exchange starts, uncertainty retires the
epoch; queued work fails with that epoch and never migrates or replays. Discovery
retains its sequential negotiation and separate probe deadline.
Refresh and request callers await the tracked task's own result. Losing the
caller cancels only that operation. The endpoint keeps ownership and admission
through settlement even after the caller drops its handle.
An uncertain started request awaits the retired connection's shutdown before
returning, including managed stdio child reaping and pipe settlement. Cancellation
before exchange admission leaves a healthy connection available. This local
settlement does not establish completion of work on a remote HTTP peer.
Resource listing constructs the full frozen descriptor list; exact reads construct
only the selected descriptor and require canonical opaque IDs. Empty registered
resource sources remain visible through the Agent Sources operation.
As in the SSE field grammar, bare `data` means an empty data field. An event
containing only empty data still fails the JSON-RPC payload check; empty data
lines surrounding a valid JSON value contribute ordinary JSON whitespace.

The Host owner registers HTTP and Local stdio in the private `rsi.mcp` Settings namespace.
The namespace validates target configuration on entry. Reading a typed
projection from this snapshot does not re-encode or clone its JSON tree.
The OAuth transport opens an IPv4 loopback port only for an explicit
authorization. It uses [PKCE](https://www.rfc-editor.org/rfc/rfc7636#section-4.2),
binds a random state to the selected server's callback and exchanges the code
once for a bearer token. The [product](../../rsi/core/README.md) owns device
and configuration authority, lifetime, cancellation and publication.
The Host Profile can supply additional fixed Local stdio entries. A null
Profile value means no fixed servers. Preparation checks the supplied
entries and shares the Runtime's original configuration with activation.
The [configuration API](../../rsi/configuration-api/README.md#connector-management)
supplies the caller tier and staged owner-local credential references. A write
checks the exact registration and revision and validates the merged catalog.
The owner uses the typed edit for this check. Only the managed entries
reach Settings and return to the caller with the committed revision.
The owner determines which superseded slots can be released across all three
configuration sources without reading secret values.
The owner applies the committed snapshot under the same admission used by
refresh and SSH configuration. The owner holds the applied revision for its
registration. Readiness compares that revision with the live Settings scope
and the SSH pending flag. A save verifies only the edited enabled server.
A failed or busy application leaves durable intent visible. Refresh checks
transport authority against the snapshot it will actually use. Startup performs
one bounded refresh attempt. A named refresh waits only for its selected
endpoint. Bulk refresh uses the ordered live entries, settles every eligible
connection and reports the first error in server ID order. Only startup
includes Local commands in bulk discovery. SSH uses separate authorization. A refresh never replays a previously started Tool
call. A connection test uses one unpublished endpoint and the same discovery
and retirement path. It closes the trial connection before returning without
changing the active catalog or saving the input.
SSH refresh preflights current Use authority before retiring an old connection.
Credential resolution retains one Use permit for that read only; target resolution,
preparation, spawn and discovery exchanges each retain their own Execution permit.
The refresh does not hold an additional permit across those self-admitting steps.

The ordinary SSE exchange byte budget applies to input admitted through its first
correlated response. A transport chunk may include a trailing suffix beyond
that point; the suffix cannot turn an already complete response into Capacity.
An explicitly oversized Content-Length is still rejected before body parsing.

Only absent, empty, or `message` event names dispatch JSON-RPC. Other named
SSE events are ignored after bounded framing, including non-JSON keep-alives.
`id` and `retry` fields are ignored: this transport does not implement SSE
reconnection or Last-Event-ID replay. Event names reset at every blank line.

Applying an empty, initial or unchanged catalog with no entries to retire
finishes in the publishing call. Reordering a catalog or editing another server
preserves unchanged registry entries and their live connections. The ordered
catalog uses each entry's own server ID for lookup. Only replaced or removed
entries need asynchronous cleanup. Its task holds
configuration admission through the last retirement, so shutdown also waits
for cleanup after a timeout or abandoned waiter.
Failed process settlement remains a service shutdown error. Configuration
reports settlement failure for entries retired by that operation. Historical
failure in a different entry does not reject later unrelated changes.
The Settings owner retains only [SSH server inputs](../protocol/README.md)
for the remote catalog. It validates the complete HTTP/Local/SSH candidate and acquires
service configuration admission before publishing SSH inputs. Rejection preserves
the previous inputs and pending state. Once endpoint replacement is accepted,
the owner retains those exact inputs even if its waiter disappears or retirement
fails; pending clears only after a successful explicit apply. Retirement failure
cannot roll the service back to the previous inputs.
