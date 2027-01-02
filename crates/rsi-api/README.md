# rsi-api

This family owns versioned domain API dispatch and transport resource contracts.
Domains retain their own operations, DTO validation and durable semantics;
transport adapters consume registered operations and authenticated caller
identity. The API foundation has no dependency on Session, Agent, Workspace,
Media, Settings, standard Host paths or rendering.

Each operation publishes its owning protocol name and semantic model version
from the owner's `wire-contract.json`. The [contract builder](contract-build/README.md)
generates those constants without inspecting implementation sources or dependencies.
Wire compatibility is an explicit owner contract, tested with actual encoded values.
Malformed descriptors are rejected at decoded catalog and manifest boundaries.

Calls carry a complete `OperationKey` (protocol and operation identity) and a
`Read`, `Mutation` or `Stream` shape. Dispatch compares identity and shape before
resource admission. Registered Host metadata owns authorization, execution class
and bounds; client metadata owns its local encoding, receive bounds and cancellation.
Policy equality is not required. HTTP, UDS and browser transports use the shared
`OperationCall` path codec and API framing version. Portable carries that same call.
Portable validates decoded discovery keys before grant lookup or upstream calls.
Registry access checks precede protocol, shape and retirement diagnostics for
an existing operation; denied callers cannot inspect its registered metadata.
Single-key discovery applies the caller's access before protocol or retirement
diagnostics and reports denied keys as unknown. Catalog lookup failure propagates
as an error, never as a successful empty catalog.

Connections negotiate foundation identity, not a frozen business catalog. Typed
clients are proxies; discovery asynchronously reads current registrations and is
never execution authority. Features query the keys they consume when opened or
refreshed. Missing, retiring, protocol-mismatched and shape-mismatched operations
have distinct errors. A single-key discovery query supports forwarding boundaries
without adding a discovery exchange to ordinary typed calls.
`ApiDispatch::input_budget` borrows a resource pool without admitting an operation.
Forwarding Services retain their generation's pools across lookup gaps; admission
and discovery still resolve the current dispatch and may fail while it is unavailable.

Immutable API buffers retain their byte reservation through every clone and
nonempty slice. Empty slices retain neither storage nor attached resource guards. Input retention, output retention and transport scratch use separate
budgets. These are encoded-byte bounds, not process RSS measurements. JSON is
parsed and encoded in Rust with the repository's exact-number policy.
An owner may attach an already acquired resource guard to immutable bytes with
`RetainedBytes::with_retention`. The guard follows clones, nonempty slices and
transport transfer without copying the payload or replacing its byte reservation.
This binds object-count admission to the same last-reader lifetime as its bytes.
`RetainedGuards` holds opaque resource owners for bytes, reservations and
other in-process values. Only the final drop may touch a guard, so any
owned `Send` guard suffices. Empty collections allocate nothing. Clones share
the owners captured at clone time. Adding a guard keeps it local to that
branch, including after a reservation split. Flat ownership keeps destruction
depth independent of the number of attachments.

The registry is an ordinary Meta plugin. An operation's unique registration owns
admitted work. Retirement immediately fences new calls, cancels reads and streams,
and drains mutations before releasing the operation name for replacement. A
mutation becomes an executor-owned job when its admitted invocation is called,
even if its response future is never polled. A request still being received has
not started mutation work and must be cancelled when its registration retires.
A domain that exposes explicit cancellation or progress after admission owns
the operation identity and publication boundary. A disconnected observer
releases its read or stream alone. [Package selection](../rsi/configuration-api/README.md#package-selection)
uses a separate status read to resume observation without replaying the mutation.

Global admission has independent limits of 16 controls, 32 data calls and 64
subscriptions. Each authenticated device can occupy four control, eight data and
32 subscription slots. This leaves room for concurrent workbench tabs with
active Sessions and Automation while keeping half the subscription lane
available to other callers. The verified device credential owns those slots
across cookie and bearer requests. A browser's shared domain owner controls
data identity. Other devices using that owner retain their own admission slots.
Releasing a subscription returns its device and global slots. Only live
admissions consume device slots. The registry reuses idle device
counters and prunes them on new identities once the table has 64 entries.
Outstanding admissions retain their counters across pruning. The registry
holds at most 2,048 operation registrations,
including retired registrations that still own work. There is no waiting queue.
Input and output each have separate retention pools: 2 MiB for controls and
64 MiB for each data/subscription lane. Finite
mutation response upper bounds are reserved before invoking a handler. Finite
handlers consume response capacity through the protocol's finite conversion;
subscription capacity is rejected before domain work. Registry discovery uses
the caller-aware `ApiDispatch::operation` lookup and confers no admission.
Finite reads reserve their measured encoding or copy size before allocating response
storage, under both the operation maximum and shared delivery pool. Read execution
scratch remains the domain adapter's responsibility; a small retained reply does
not require another full operation maximum to be available. Subscription
handlers reserve delivery bytes before allocating each encoded item. Domain
materialization and retained typed values have independent admission owned by
the domain; an already admitted immutable value may be measured before exact
wire allocation without reserving another operation maximum. Wire-buffer owners may outlive
call-slot release. Adapters retain a separate admission lease until response
delivery ends, including queued transport writes. This lease holds the class
and device slots alone. The invocation transfers its caller to the handler.
Read and subscription supervision share its revocation signal. Retaining the
lease cannot keep the caller or handler alive or delay retirement.
Transport scratch and domain draft limits have their own owners.

Device authentication and local administration are separate capabilities. A
deployment owner supplies its persisted EndpointId under an exclusive owner lease.
The authentication provider retains at most 64 devices in one bounded non-session
Storage domain. It persists only endpoint-scoped SHA-256 verifiers of random
256-bit tokens and non-secret labels, never plaintext tokens. Credentials uses its
existing zeroizing secret wrapper; native client secret persistence remains with
the Credentials service. Successful durable revocation cancels existing read and
stream authority; already admitted mutations retain their work owner. Failed
publication preserves the last valid authentication state. Local administration
is not exposed remotely by possession of an ordinary device token. Registered
operation metadata declares authenticated, credential-specific or local-only
access. Before resource admission the registry rejects ingress principals for
all operations and device origins for local-only operations. Remote discovery
omits operations the caller cannot use. Only trusted in-process
callers and the same-user, compatibility-checked local transport supply Local
origin. HTTP headers and request JSON cannot grant it.
Authenticated origins carry the verifier's revocation signal into registry-owned
work. Read and stream cancellation therefore does not depend on the HTTP consumer
polling another body item. A subscription may also supply a domain cancellation
future with its source. The same driver watches all cancellation signals both
while waiting for delivery space and while polling the source. It obtains the
single delivery slot before asking for another item, drops the source on
cancellation and reports the terminal error separately from queued data.
Domain cancellation can therefore invalidate unread items without a second
forwarding task. Mutation ownership remains independent of revocation after
execution starts.

An explicitly supplied API client can be exported through the ordinary
[Portable adapter](portable/README.md). Its closed wire vocabulary lives in this
family's protocol crate; semantic target narrowing stays with the supplying
domain. Portable transport carries operation identities and bounded bytes, never
caller-origin claims or Local trait objects, and inherits Meta's existing call
deadline and generation fencing.

Byte reservations can carry an opaque in-process retention owner before transfer
into a blocking worker. Immutable retained buffers expose their complete backing
allocation weight, including for a nonempty slice, and retain attached ownership
through the final clone or byte-transport transfer. These facilities do not widen
the API's 64 MiB byte limit.
An exact-length reservation may instead retain admission acquired from an external
resource owner. It validates the API length limit and transfers that owner's
guard without creating a second pool. Such a reservation can split or shrink
its byte ceiling but cannot grow the external credit; the guard retains its
original resource charge until its final buffer owner drops.

A deferred `ByteAdmission` transfers one-shot allocation authority into the
actual read worker without charging bytes while it waits. The worker validates
its durable length, then reserves that exact length before copying. An allocator
must return exactly the requested reservation size; both under-reservation and
over-reservation are caller-side contract errors. Allocator errors propagate
unchanged, and failed admission releases its captured authority. Lengths above
the API limit are rejected before invoking the allocator. The returned
reservation and buffer retain the allocator's resource guard; cancelling the
caller cannot release a running worker's allocation authority prematurely.
