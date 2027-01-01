# Paired operation counts

Run `run.py --ceremony-only` with the same Web assets and reference revision
as the ordinary suite. Use the separate binary built with
`cargo build --locked --release --target-dir target/parity-counters -p rsi-cli -p rsi-desktop --features "full parity-counters"`.
The report has `mode: "ceremony_only"` and `timings_excluded: true`.
Only the ordinary build supplies time, memory, storage and pixels.

## Count one semantic operation

The order below is also the [native array](../../../crates/rsi-counters/README.md)
order. Count an attempted call even when it returns an error. Count a
higher-level operation and its primitive in their respective categories.
Do not count nested wrappers for the same operation twice.

| Category | Application operations on both sides | Outside the observation boundary |
| --- | --- | --- |
| `locking` | Web Lock requests and acquisitions, IndexedDB transaction creation, explicit application mutex and read/write lock acquisition, file locks and explicit database transactions | SQLite internal page locks, allocators, system and engine locks |
| `fingerprinting` | Constructing an ETag, file stamp, bundle, module, tree or queued request identity | Browser cache keys |
| `hashing` | Starting a digest or calling a one-shot digest, including WebCrypto, Node crypto and native SHA implementations | Hash table bucket selection |
| `serialization` | Structured encoding and decoding of JSON, YAML and TOML, including typed decoders | Engine structured clone and opaque IPC framing |
| `encoding` | UTF-8 conversion or validation, Base64, URI codecs and compression or decompression including Zstd | Kernel and network buffer copies |
| `verification` | Explicit signature and digest checks, schema or frame admission, identity, receipt and generation checks | Compiler type checking and CPU access protection |
| `counting` | A dedicated length pass or preliminary traversal of encoded bytes, characters, lines or records | Reading the length already maintained by a single pass |
| `budgets` | Explicit application limit calculations, reservations, tracking and enforcement for sizes, quotas and concurrency | OS resource and container limits |

Observe the operation where it is attempted. In Node, explicit SQLite
`BEGIN` and `SAVEPOINT` execution count as locking. Preparing SQL, selecting
rows, and committing or rolling back are not additional lock acquisitions.
SQL limits count at execution. A result row is not evidence of a schema
check. Reading bytes or metadata, resolving a path and testing access
alone establish neither a budget, fingerprint nor verification. A schema
parse is verification. Count a budget only where a limit is applied.
For the pinned Node Host, observe exclusive creation of a `*.lock` file
and the system addon's POSIX `tryLock` call. Opening a descriptor for
`flock` alone does not acquire the lock.

Some application owners execute a quota check or root schema parse directly
in JavaScript. In operation runs, sample precise V8 block execution at each
browser barrier and in the Node preload, including Node process exit.
Match each direct operation to its
executed source block in the pinned build. Never charge a skipped branch or
a whole function for work conditional on a narrower branch. A missing or
ambiguous site in a loaded owner invalidates its category. Observer calls,
source inspection and report generation are outside all totals. The Node
module loader exposes the YAML public API and document writer at import.
Observe each outer parse or write once, including explicit `Document.toString`
calls. Converting an individual YAML scalar to JSON inside that write is
part of the same serialization. Product sources and requests stay unchanged.

In each workbench document, count one verification per attempted Mux text
frame or binary chunk admission, or per Gateway stream server message
admission. Include malformed input. Ignore messages from a retired socket
that never reach admission. The Gateway's forwarded-event stream checks its
ready and subsequent event payloads against separate schemas. Count each
payload admission once. Count one budget decision when a delivered Mux item
advances the stream credit counter and applies its replenishment threshold.
Reading a frame length, looking up a stream or decoding JSON alone does
not establish any of these operations. Missing owner coverage invalidates
the affected category even when no frames arrive in the interval.

In browser documents, frames and workers, count each native
`Response.json()` attempt once as JSON decoding, including invalid bodies.
A replacement implemented with `JSON.parse` counts once through that
primitive. No separate text operation is implied by a body decoder.

## Coverage

Measure the active document, additional documents, frames and workers,
and the application Host and its Node or native runtime descendants. Each
interval has its own expected participants. Browser realms initialize all eight
categories to zero and increment observed browser and application hooks so
categories without browser API primitives (`fingerprinting`, `counting`, and
`budgets`) report explicit zero or observed counts rather than `null`. The
reference Node Host inherits a preloaded observer across Node child processes
and `worker_threads` workers, flushing final counts on worker or process exit
before socket teardown. Non-Node OS tool subprocesses (`git`, `rg`, `sh`,
`bash`, `landlock-run`) are outside the application runtime boundary
(`out_of_scope`) and do not enter `expected_realms`.
Register the main thread of each runtime child and each worker before
application code. Compare registrations with observed runtime process and worker
lifetimes.
The native Host uses its authenticated, feature-only management command.
Its counts include work in generic Host composition, Profile compilation,
Runtime, Scope and Agent composition. Count admission to a shared preparation or
build where the owner reserves the slot. A waiter joining the same preparation
does no additional compilation. The shared Tool catalog incurs counting and
budget work only when its owner traverses the definitions. Reusing a successful
admission is free. Charge an identity and the digest used to compute it at
their respective sites. Reading an already computed identity is free.
Count each configured identifier limit at the Runtime boundary, including
rejections. Looking up an admitted name in the activation plan applies no
new limit. A Context capture separately reserves a capability entry.
When a Profile parses a document, charge the structured decode and schema
admission. Do not charge each field access as a separate parse. For typed
programs and parsed documents, count a step or node batch once where its
length is admitted. Count the identity check where a node enters the
unique instance set and the identifier byte limits where they are applied.
In Runtime composition count one verification per prepared Runtime, live
owner lookup (including an absent Fiber) or supplied position check. An
input length admission and a capacity reservation are distinct budget
decisions. The latter is per reservation, even for multiple new positions.
In plugin preparation count the provenance check and applicable identifier
limits, desired and replacement configuration bounds, and any requirement or
prepared state limits applied. Each pool admission is one reservation.
Splitting ownership of an existing reservation claims no new capacity.
Rebinding an existing position reserves no additional capacity. Applying a
child checks depth. Claiming a reserved position attempts a single-occupant
admission and counts as a concurrency budget, including a refused claim.
For a pending Fiber, the entry and byte ceilings jointly admit one
diagnostic reason. Count one budget per attempted admission, including
the first refusal. After truncation, reasons contribute only to the
total and incur no further admission.
Each pending Fact considered for a write-behind batch makes one budget
decision against its count and byte limits, including a refusal. Count
the terminal correlation record's temporary encoding only when its
exact size is needed. The Store admits the resulting append separately.
Count one budget for each live Turn limit check during admission or replay,
including a refusal. Reading the resident count and pending terminal position
requires no counting pass. Count one budget when a new or cold Session
checks capacity across installed Sessions, hydration leaders and fresh
reservations, including a refusal. Joining a load needs no new reservation.
A bounded reviewer message has one output budget across its text and
argument fragments. The language request checks the encoded envelope separately.
Count a strict Tool argument decode when the caller supplies JSON text.
Canonical serialization into the request hash counts once for each attempt.
The bounded sink enforces one byte budget across chunks. Encoding solely to
measure size adds one counting pass. The source length check and the streaming
depth and node admission are separate budgets. Observe each attempted
identifier admission, execution authority check, caller-to-provider identity
match and catalog ownership check. At the model origin check count one
comparison of the live issuance or replayed argument proof. Only replay
constructs a private digest. A shared identity copy does no digest work.
Observe catalog and invocation reservations including refusals. Transferring
a permit from preparation to execution is free. Count each explicit provider,
staging, process and enforcement lock. Portable frame admission precedes the
strict decoder and the subsequent typed decode.
For Session operations, count both synchronous lock attempts and attempts
to acquire asynchronous guards, including try-lock refusals. Sampling the
managed identities and cached activity in one critical section counts once.
Keeping a guard across several reads incurs no additional acquisitions.
For Settings count each registry and document mutex acquisition, write
admission lock and attempted file lock. The registered identity, revision,
provider CAS and resolved schema have separate admission points. A local
document decode and output encode are each one serialization. Count the
section bound once per sizing pass or upper-bound decision. A bounded JSON
sink enforces one output limit across all serializer chunks. The input
metadata limit and actual read bound are separate from the output limit.
For a file upload observe the name admission at the protocol boundary, each
attempt to reserve a live stream or worker, each applicable length limit,
and each quota decision. The publication mutex and cross-process file lock
are distinct. Count an upload digest once over all of its chunks. Verifying
a file against a retained buffer is a comparison. Reading against a digest
also starts a hash. A fresh directory inventory or an alias count incurs
a counting pass. A reused digest incurs neither a quota scan nor a new
object charge. Observe an image file stamp even on a cache hit.
Opening a raster decoder, encoding a PNG and encoding a hexadecimal digest
are separate encoding operations. Count the digest calculation under hashing.
A header probe on the same decoder incurs no second decoder open.
Desktop is a separate time and memory comparison. Electron main and preload
realms are outside these Web workloads.

Every product supplies a `lifecycle_totals` object keyed by lifecycle, then
category. Each value has a nonnegative integer `count` and `coverage` with
`expected_realms`, `observed_realms`, `missing_realms` and `out_of_scope`
arrays. Labels identify the layer before the first colon and a local
instance after it. Compare layer sets across products and actual instances
within one product. Exclusions describe only the limits in the table.
They cannot discharge a missing expected participant.

An uncovered primitive, missing report, late installation, detached frame,
lost worker or unflushed process restart makes the affected measurement
`unknown`. An invalid observation, empty expected set, mismatch between
observed and expected participants or unequal layers also fails closed.
Zero requires explicit observations. A measured category passes only
when the native count is at most the reference count.

The driver samples and resets at the workload boundaries. Suppress probe
traffic, calibration, registration, barriers, snapshots and resets in the
observer itself. Never store application payloads, URLs, credentials or
arguments in a counter report. A restart needs the old process's final
sample and a new registration. Administrative framing and the fixture's
own processes are outside application work.

## Workloads and calibration

Measure first use and authentication, opening a saved conversation, large
history navigation, live folds, search, file and diff preview, turn submission
through durable acknowledgement and the tool result, session list operations,
and settings propagation and restart as lifecycles 1 through 9. Terminal
throughput has an independent `terminal` interval. The [workload contracts](README.md)
define the inputs and visible completion conditions.

Calibrate equivalent primitive families in a clean realm. Verify that snapshot
and reset traffic leaves a second observation empty. Exercise missing workers,
detachment and process loss independently. Compare the same deterministic
persisted bytes, ordered Mux frames and replies in both native builds. Any
observed difference invalidates the calibration.

From the workspace root run
`node fixtures/rsi/parity-bench/verify-counters.mjs ORDINARY PROBE ASSETS`.
Use the two release executables in their respective Cargo target directories.
The check runs the same deterministic Store and Mux exchange in each build
and compares the four byte strings, then starts a private service and checks
the control surface and three consecutive idle reads.
