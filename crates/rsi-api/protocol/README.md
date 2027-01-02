# rsi-api-protocol

An operation registered with credential access receives the authenticated device
identity, including for browser cookies. Shared browser ownership applies to
ordinary authenticated operations. The trusted `AuthenticatedDevice` on
`CallOrigin::Device` retains the original revocable credential when the
transport binds the shared domain owner. `id` selects shared domain state.
`credential_id()` selects the device for explicit grants and managed slots,
including downstream operations and retained execution scopes.
`ApiContext::credential_origin()` supplies that identity to credential-only
handlers. Neither identity comes from the domain request. Trusted local calls
retain their local origin.
Admitted external webhook/ingress submissions carry `CallOrigin::Ingress(IngressPrincipal)`,
a non-owner, non-local, revocable provenance bound to `(host_id, ingress_id, route_generation)`
that is default-denied across all `OperationAccess` levels (`Local`, `Credential`, and
`Authenticated`) and enters the host only through narrow Session-owned local contracts.
The operation owner checks any further role or resource requirement.

Single-key discovery (`connection.operation`, a required `OperationsQuery.key`)
uses the Control lane with a 128 KiB response bound, so current owner policy remains
available when business Data calls fill their lane. The full directory
(`connection.operations`) remains a Data read with its 1 MiB response bound.

`OperationSpec` and `OperationCall` borrow their identity and encode the same
canonical path, `/api/v2/{protocol}/{protocol_version}/{domain}/{operation}/{operation_version}/{shape}`.
The shape is `read`, `mutation` or `stream`; identity segments follow their owning
typed grammar. Decoding caps the entire path at 300 bytes. Each version starts
with an ASCII digit from 1 to 9 and fits its unsigned wire type. The decoder
validates the six segments directly, rejecting alternate numeric spellings,
escaping, extra segments and trailing slashes. An operation ID validates its
names and version when constructed or deserialized. HTTP and browser transports
share this codec. Native requests and response checks use the wire version's
canonical decimal spelling, with no padding or sign.

When a domain shares a tagged request enum across registered operations, the
handler matches the decoded variant to its registered operation name. Access,
effect, encoding and size limits belong to the registered descriptor.

Domains that carry exact unsigned 64-bit coordinates as JSON strings share
`parse_decimal_u64`. Its grammar admits `0` or a leading ASCII digit from 1
to 9 followed by ASCII digits, up to `18446744073709551615`. Each domain
applies its own narrower range and reports its own input error.

A completed ByteReceiver acquires the destination lease before releasing
the source lease. When only the payload fits, it copies into the smaller
admitted allocation. Rejection releases the unfinished transfer. A separately bounded producer
can transfer an existing vector or share its immutable allocation with readers.
Each reader reserves the full allocation capacity. Clones, slices and transport
bytes retain that reader's charge until its last owner drops. A producer that
keeps the shared allocation has its own retention bound.

LocalCompatibilityKey is an opaque 256-bit deployment-selection fence for native
local transports. The caller owns its derivation and build/launch policy; the
foundation validates and compares canonical bytes. It is not authentication.
Native peer credentials establish local authority, independently of this key,
EndpointId and HostEpoch. Remote device authentication never grants local origin.

This library owns validated API operation identities and immutable, accounted
transport buffers. It contains no platform runtime, network stack, authentication
store or domain implementation.

Finite operations may supply raw domain bytes in the same input reservation.
Both raw and JSON requests use the same bounded typed JSON responses, domain
failures and post-dispatch uncertainty rules.

The browser stream DTOs define the bounded WebSocket preface and response head.
`mux` additionally defines the closed `/api/v2/mux` subprotocol preface
(`rsi-mux-v2.{device}.{epoch}`), WebSocket Text framing for UTF-8 JSON
envelopes (`<2-hex-kind>:<mux_id>[:...]\n<payload>`), bounded `<= 64 KiB`
multi-chunk large Text (`TextBegin` `0x90`, `TextMore` `0x91`, `TextEnd` `0x92`)
and raw binary attachment (`BinaryChunk` `0x8a`) delivery, the 13-byte binary
client frame header (`[1B kind][4B mux_id][4B json_len][4B bin_len][json][bin]`)
for raw binary request payloads, pre-dispatch `AbortPending`, `CloseStream`, and
pull-credit frames (`64`-item initial window, `128`-item ceiling), preserving
exact raw UTF-8 JSON bytes without intermediate re-encoding. Decoding the
binary header returns its validated JSON as a borrowed string and leaves
attachment bytes untyped. The server encoder
validates the envelope once and yields Text then Binary parts on demand. Even
an empty payload has one Text header. Chunk boundaries preserve UTF-8 scalars.
`StreamingUploadContract`
defines the domain-neutral chunked upload seam consumed by
`POST /api/v2/media/publish-file`.
Transport admission, authentication and pull-credit semantics belong to the
[HTTP adapter](../http/README.md); the protocol library supplies only their
closed representation and canonical identity decoding.
Malformed prefaces, including invalid device or epoch identities, are uniformly
unauthorized; they do not disclose a different authentication outcome.

A byte budget rejects excess retention before copying or encoding. A reservation
may be transferred to immutable bytes, which retain that charge through clones
and slices until the last owner drops. Reserved and measured JSON outputs
use the same single-pass encoder. Up to 4 KiB fits in a stack buffer and
transfers to exact admitted storage. On overflow the encoder makes room
for buffered bytes and the incoming chunk together. Later writes go
straight into spare room. At the next growth boundary small fragments
again share the stack buffer, so a busy pool can grant exact space
without an allocation for every delimiter. A reservation covers
growth in advance. Measured output admits each increase from the shared pool
before allocating it. Pure JSON measurement stops at its supplied maximum
without building an encoded payload or allocating an encoding buffer.
For a transport that takes ownership, `ByteBudget::encode_frame` writes
the optional prefix and JSON into one allocation. Its limit includes the
prefix. The caller holds the returned reservation until the transport
takes the exact-sized frame or drops the unsent bytes.
A buffer from an owner cannot release its charge while a slice still references
that allocation. Separate budgets express input, output and transport scratch
ownership. Each allocation has one storage owner. An immutable binary window
can also serve as a finite response without a second allocation. Its domain
still covers the whole backing buffer. Delivery separately reserves the
exact transmitted length through the last reader, just as for a copied reply.
Finite response capacity distinguishes already reserved storage from measured
read delivery. Splitting binary parts reduces the remaining whole-response
ceiling; each part acquires its shared byte charge before copying. Transport
receivers explicitly reserve the ceiling before receiving unknown-length data.
A `ByteReceiver` also accepts `std::io::Write` chunks directly from an encoder.
Each chunk is appended in full or rejected before the buffer changes.
Completed JSON and receiver buffers trim spare bytes only when they exceed
both 4,096 bytes and one quarter of the payload length. The reservation stays
held through compaction and always covers the actual remaining capacity.
Retained slices never release capacity still allocated.
For payloads whose length is not declared, ByteAccumulator admits storage as
fragments arrive, before copying or growing its allocation. Each accumulator has
an operation maximum; all partial accumulators share their receiving budget.
Growth chooses spare or exact capacity in one shared-pool acquisition.
The existing owner absorbs the charge. A failed acquisition leaves both the
owner's charge and all earlier bytes intact. In-place completion retains the
charge. An ownership transfer acquires spare or exact capacity once before
releasing the previous charge, even for a shared pool. Bounds apply to
storage capacity and exclude allocator-internal reallocation peaks.

Operation identity is a validated domain/name pair and positive version. It does
not encode an executable build hash or a running Host epoch. Those are separate
connection policies. The registered operation determines its control/data/
subscription class and whether an admitted call survives waiter cancellation.
`OperationClass::lane` selects the in-process pool index: Control = 0, Data = 1,
Subscription = 2. This shared ordering does not prescribe pool capacities;
registries, clients and adapters own their admission and byte limits.

A domain registers an exact operation descriptor and handler through the write-only
registrar contract. The dispatcher opens one admitted invocation from that
registered descriptor and a trusted caller origin. The invocation exposes its
request budget and transfers its input owner into execution. Calling `invoke`
on a mutation schedules owned work before returning a waiter; dropping that
waiter cannot undo admission. Read invocations and returned streams are cancelled
by retirement or caller drop. Releasing a registration calls `retire` once.
Explicit closure also awaits the drain of work already owned by it before
the operation name is available for reuse.

Infrastructure failure after mutation dispatch cannot prove non-execution. Panic,
invalid response shape, failed result encoding or a lost result is an unknown
outcome, reconciled through the domain's own identity and status operation. A
typed domain error may establish a stronger result. `ApiError::after_dispatch`
centralizes this mapping for infrastructure/response failures; callers retain
the admission/start fence and do not apply it to definite remote rejections.
RSI client implementations never automatically
retry an unknown mutation or invents a durable request-outcome database.

EndpointId names a persisted deployment across restarts and code upgrades.
HostEpoch names one running Host generation. DeviceId names one authenticated
device. They are distinct types, separate from the local compatibility key
and operation versions. Identities and compatibility keys retain canonical
lowercase hexadecimal text inline. Decode validates the width and alphabet.
Reading or cloning a typed value requires no heap allocation or conversion. A transport fence that rejects a stale caller `HostEpoch` before operation
admission reports `ApiError::EpochStale`, distinct from `ApiError::ShuttingDown`
when an admitted or registered generation retires. The shared protocol can
construct identities from explicitly supplied entropy;
native callers may use OS generation without making browser parsing depend on it.

`ApiClientContract` exposes one negotiated connection generation, its bounded
operation catalog and raw retained-byte calls. Domain proxies require their exact
operation descriptor before sending input. Client retirement cancels observations
and rejects new calls; it never grants authority to stop the remote deployment.
The connection description and catalog DTOs are shared between transports and
clients. Catalog decoding rejects duplicates and more than 2,048 entries.
`connection.caller` v1 is an authenticated Control Read with an empty object
request and 1 KiB request/response ceilings. Its closed `CallerIdentity` response
is `Local` or `Device { device_id }`, derived exclusively from the trusted
invocation origin. It is per-call identity, separate from the generation-wide
connection description; no request field can select authority.

The shared stream handoff has one item slot and a separate terminal signal.
The forwarding driver observes retirement and consumer closure for its lifetime.
Device-backed calls also observe their credential's revocation. Local calls
and connection-side handoffs have no separate credential revocation signal.
Its owner drives the producer independently of consumer polling, reserving the
slot before polling another source item. Retirement releases even an unpolled
producer; a lost driver or source failure cannot appear as clean EOF.

The typed finite JSON helper decodes the domain's request type before calling its
handler and encodes either its reply or its closed domain error under the admitted
response reservation. Encoding failure after handler entry remains infrastructure
failure, so a dispatched mutation is reported as unknown. Typed client decoding
applies the same rule to malformed successful or domain-error responses.

Local device administration answers membership by registered ID, including a
retired credential's retained managed slot. Managed-slot inspection returns just
the device ID. Directory enumeration may omit one managed slot in the same
registry read. Callers cannot use any of these queries to authenticate.

Conditional rotation compares the expected principal (or expected absence)
under the same commit lock as publication. A changed slot fails before token
replacement. Readers and failed grants never revoke the existing credential.
These operations are not registered on the remote device API.

A `StreamingDownloadContract` owner opens one revocable byte source from an
opaque domain selector and authenticated caller. HTTP owns authentication,
single-range negotiation and backpressure. The source owns object admission,
version identity and cancellation of provider work.
