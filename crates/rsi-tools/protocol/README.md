# rsi-tools-protocol

Every `PreparedToolCall` explicitly declares its full-access requirement; wrappers
must delegate it to the wrapped registration. There is no implicit `false` default.
Registration metadata is trusted operator-selected code, not a sandbox against
a malicious native tool provider.

Local registrations separate `ToolInteraction` from an optional cooperative
execution deadline in `ToolRunPolicy`. An automatic Tool may have no
deadline; it still observes caller cancellation, catalog retirement and provider
shutdown. Human interaction retains exclusive-final scheduling and is unavailable
to Program calls. An execution deadline is a positive `Duration` representable by
the runtime clock; the Local contract has no 600-second cap. The separately
bounded Portable wire contract retains its own declared millisecond limit.

A trusted registration can require full access. This process-local declaration
travels with its prepared call, never with model arguments or provider schemas.
Agent compares it with the actual Turn mode: any other mode requires approval
for that call. Full access does not waive an independent approval requirement.
This authorizes the requested operation without changing the Turn's mode or
creating a standing management grant.

`ToolBody` is a consuming continuation over immutable admitted arguments and
execution authority. It checks the current cancellation token immediately before
entering the body, including after an around callback has awaited. A cancellation
during a wrapper must not invoke a body that has not started. Already-started
bodies and wrappers retain the owner's cooperative drain semantics.

Execution-policy paths use the bounded
[host-path grammar](../../rsi-workspace/path/README.md) when validated as data.
Native process and sandbox providers retain actual filesystem validation.

This package owns bounded process-local tool definitions, schemas, calls,
results, and catalog interfaces. Results additionally retain up to
`MAXIMUM_TOOL_CONTENT_ITEMS` typed `spills` (one bounded locator per potential
content item). They are evictable cache references, separate from durable Media.
Canonical program values are unchanged by retention. The orchestrator's
`ToolExecutionSession` extension supplies a Session-owned Spill scope; the
existing invocation identity identifies the execution. Neither comes from model arguments.

Canonical JSON values are distinct from ordered model-facing text and Media
references. Every typed JSON value is
bounded by encoded bytes, nesting depth, and node count; callers importing a
Tool definition into a narrower capability must revalidate that capability's
own limits. Model-produced numbers are accepted only when their exact decimal
value survives the canonical `serde_json::Value` representation. Serializable
calls and execution policies revalidate those invariants during
deserialization rather than relying on a later runtime consumer.
The argument decoder supplies its numeric checks and structural limits to the
[shared JSON decoder](../../rsi-meta/contract/README.md).
Admission establishes the byte limit before a call receives its identity.
The [shared sorted JSON view](../../rsi-meta/contract/README.md) supplies
canonical argument key order and preserves the admitted compact byte length.
An encoding failure publishes neither an identity nor a length.
The byte limit applies both to the
input and to its compact encoding, which can grow during exponent normalization.
Checking an existing JSON value borrows its tree. The shared walk checks
Tool decimal rules and structure while measuring the compact bytes needed
for admission. A standalone string fits immediately when even a sixfold
expansion plus both quotes fits. Traversal space depends on the bounded
nesting depth, independently of the number of siblings.

`ToolDefinition` and `FreeformToolDefinition` establish their bounds during
construction and deserialization. Their fields are immutable outside this
package. Copies share the name, description, schema tree and grammar text.
Attaching a validated grammar or setting local execution metadata changes
only the receiving definition. A wire decode admits its own values. Typed
consumers can reuse the schema's admitted node count and the combined
encoded bytes of the schema and optional quoted grammar. The complete
declaration length uses these sizes with the name and escaped description.
Measure descriptions and grammars while checking their text. The compact
wire length excludes execution metadata. Every JSON value counts once,
including the root at depth zero and excluding object keys. Catalog
registration still owns its scheduling, timeout,
uniqueness and aggregate limits. Narrower capabilities retain their own limits.

`validate_model_tool_name` exposes the same name admission used by definitions
and calls so narrower durable authorities do not maintain a second grammar.
A protocol with its own name and schema shape can check borrowed inputs with
`validate_tool_description` and `validate_json` before materializing any
selected definitions. The description check returns its quoted byte length.

A `ToolResult` admits the canonical value, bounded content and metadata,
context, spill references, conclusion flag and process evidence together.
Native code can inspect its fields. Changes to a valid result must preserve
those bounds. The Tool owner checks only the affected fields when adding
references or replacing content. A durable decode admits the complete
result independently. Application `ToolOutput` cannot supply process evidence.

A successful Tool result may carry `concludes_turn: true` to waive the
otherwise expected model follow-up for its batch. The marker travels with the
retained result, including after receipt recovery. An error result cannot set it.

A result may also carry a bounded JSON object in `metadata`. Producers can
record namespaced diagnostics and presentation data there. The exact object
travels with the retained result and its Fact. Only canonical values supply
program output, and only the content and error flag supply model output.

`bounded_json_fragment_page` owns UTF-8 fragment selection under a 1–16 KiB
complete presentation budget, including the caller's label and encoded envelope.
Callers retain exact-result/revision authentication and envelope metadata; the
helper rejects out-of-range cursors, oversized metadata and zero-progress pages.
It returns ordinary canonical Tool JSON plus ordered text, without changing the
consumer's wire fields.

A prepared process may carry fixed foreground and execution limits. The
approval owner can read those limits without obtaining the process or asking
the producer to resolve defaults a second time. A remembered process rule
binds both the original request and the effective timing, so a changed
default or a caller surface that allows background work requires a fresh match.

It contains no registry implementation, policy, approval, durable logging,
provider wire, or plugin lifecycle. Tool start carries the exact sandbox
planner and an optional typed Jobs scope supplied by the orchestrator; these
are invocation authorities, not registry-owned services or ambient lookups.
An orchestrator may also supply the claim's sealed `ExecutionLease` through the
typed extension map. A Tool start admits that exact lease and retains the operation
through body settlement. Workspace reads and the matching Files reader come from
that tuple; a native provider is used only by native-only embeddings without a
lease. Remote process calls cannot use the legacy native confinement method.
Non-capacity native Sandbox preparation failures retain the same `ToolError::Sandbox`
whether the Tool uses an Execution lease or a direct native embedding. The
lease adapter preserves the requested mode and planner diagnostic instead of
reclassifying them as unavailable admission. Capacity, retirement, and unknown
outcome retain their distinct scheduling and no-replay categories.
`ToolExecution::workspace_read()` asks that same pinned Sandbox generation for
an immutable workspace read scope using the resolved policy. It accepts no model
paths or mode overrides, rejects already-cancelled execution, and adds no process
stamp to the enforcement collector. It changes neither Tool admission nor approval.
Its opaque typed extension map may also carry a Tool-layer lane-parking
authority. A blocking orchestration Tool explicitly parks before waiting and
must reacquire the same bounded executor admission before returning a result.
Reacquisition observes the Tool execution's cooperative cancellation: a
cancelled wait may return `Cancelled` without admission, while no successful or
model-visible error result may cross the parking boundary until admission is
held again. Model arguments cannot forge or discover that authority.
The same typed extension seam carries `ToolEvidenceBudget`, an optional-data
allowance supplied by the orchestrator. It bounds encoded evidence rather than
the mandatory result ledger; zero permits only the tool's omission marker.
It is not a model argument or a Portable capability.

The caller admits a `ToolInvocation` with one bounded invocation ID and a
validated call. Each call holds one immutable `ToolArguments` value. Constructing
it from JSON checks the argument limits. Preparation, policy, publication,
middleware and the executor share the admitted value. A Tool can borrow its
fields or deserialize its input directly. It needs a separate JSON tree only
when another owner needs to change or retain that tree independently.
A source owner may bind an invocation to one slot of its private
`ToolArgumentIssuer`. A proof checks only whether the owner issued those
arguments for that slot. Possessing a proof does not grant issuance. The
binding shares the argument allocation across clones, has no wire form and
does not participate in JSON equality, policy or approval identity.
The invocation owns the canonical request digest. Catalogs forward it unchanged. The selected
provider consumes it to bind the registration owner and obtain the call and
retained identity. Middleware borrows the same admitted request, including
when the provider has no native plan. The Portable `ToolCall` carries only
the call fields.
Durable orchestrators use their own effect identity; the Tool layer does not
guess session or turn structure from a model-produced call ID. Copies of a
`ToolResultIdentity` share immutable fields across the provider, caller and
Facts. Adding a `short_circuit_contribution` creates a distinct identity when a
pre-intent policy hook short-circuits native execution, binding `ToolIntent`,
`ToolStarted`, `ToolResult`, and cold-recovery receipts to that deciding hook.
Once a Tool body and its middleware settle, `PreparedToolCall::start`,
`ToolRuntime::query` and `ToolRuntime::wait` share the same immutable
`Arc<ToolResult>`. A retained failure likewise owns one shared diagnostic.
The execution owner can retire its handle after commit. Portable consumers
still receive a bounded Tool result by value.

Every definition also carries process-local scheduling metadata. `exclusive`
is the default; only a Tool whose owner explicitly marks `parallel_safe` may
overlap adjacent calls from one model response. This metadata is not serialized
to providers and therefore cannot be asserted by model output. An
`exclusive_final` Tool is also an ordering barrier and additionally requires
the call to be last in provider source order; this is the scheduling contract
for a Tool that may park its executor lane while it waits.

A catalog stage admits at most 1,024 Tool registrations. `ToolRegistrar` is the
write-only staging interface; `ToolRuntime` is the immutable execution
interface; `ToolCatalogProvider` creates bounded stages whose `seal` operation
publishes no partial state. A registration lease withdraws its exact batch only
while that stage remains open. After sealing, releasing or retiring the lease
is a no-op: the immutable catalog owns its executors and calls until catalog or
provider teardown. Retained identities are valid only for that catalog
lifetime. Dropping it cancels active calls and reclaims settled capacity
immediately; an active body keeps its provider-wide invocation admission until
true settlement, and an outcome produced after catalog withdrawal is
discarded. Starting above the provider-wide admission bound returns
`ToolError::Capacity`; starts after shutdown begins return
`ToolError::ShuttingDown`. Human interaction requires `exclusive_final`
scheduling; interaction and deadline are independent as specified above. The current result includes canonical value, presentation content, outcome and
execution evidence plus optional typed cache references and context; image
content contains a durable `MediaRef`, not an inline blob or status envelope.
All text blocks in a result share one `MAXIMUM_TOOL_TEXT_BYTES` allowance.
Admission checks each block against the remaining bytes before scanning it.
Model-facing text rejects DEL and C0 terminal controls other than tab, carriage
return and newline. `safe_tool_text` decodes UTF-8 lossily, returning clean
text directly and replacing each disallowed control with U+FFFD.
`is_lossless_tool_text` tests whether this would leave the bytes unchanged.
`safe_tool_chars` applies the same rule when formatting UTF-8 directly
into bounded output. Byte-source Tools retain exact bytes separately and identify altered
display text. This helper neither archives output nor grants content trust.
The removed v0 status/blob tool-envelope shape is not forward-compatible and
has no migration reader.


## Portable contributions

`portable` owns the version-4 `rsi.tools.portable` duplex byte protocol, including
typed Spill references on results. The linked
bridge requires one explicitly named Portable supply and the exact Local
ToolRegistrar. Describe returns a nonempty atomic batch of at most 64 bounded
definitions with owner-declared finite timeout of 1..=600,000 milliseconds
and scheduling. The required sibling `requires_full_access` field preserves
trusted approval metadata independently of the model-visible definition. Describe contains
no registration callback or authority; the bridge registers the entire validated
batch through the ordinary unpublished stage. Sealing and generation ownership
retain their existing meaning.

Each Execute sends one validated ToolCall and its orchestrator-pinned execution
policy. The provider may request Confine with only program and argv; the bridge
uses that invocation's existing ToolExecution::confine, preserving Sandbox
identity, mode, cwd/workspace and the host-owned enforcement collector. The reply
contains the actual process plan, with lossless platform-tagged OS strings.
Mismatched platform strings fail closed. Process spawn remains trusted native
code; this protocol is not a sandbox around the plugin itself. It transfers no
Jobs scope, extension map, credentials, media bytes, or arbitrary Local service.

One Result closes the exchange; success requires exact clean Portable terminal.
Results may not assert enforcement stamps; the existing Tool runtime attaches
host-collected evidence. Approval and model policy run before this executor;
neither Describe nor Execute offers an approval bypass. A pre-cancelled call
never opens a Portable call. Cancellation cancels and drains the existing Meta
call; native callback failure retention remains the Native Loader's authority.
No bridge response establishes that a failed foreign callback has ceased work.

Each JSON frame uses the canonical Tool JSON decoder (including duplicate-key,
depth, node and exact-number checks) and is bounded to 256 KiB before decode or
during encode. The encoder grows its output buffer geometrically up to that
same limit. Tool content variants reject unknown fields. Each
execution admits at most 256 Confine requests. These are this wire's limits;
linked Tool values retain their own wider bounds. Oversize, unknown fields,
extra messages/capabilities, wrong variants and missing terminal fail closed.

## Output declarations

`ToolRegistration::output` optionally declares the canonical successful result
using a contract ID, positive version, JSON schema and SHA-256 schema digest.
The digest covers compact JSON with recursively sorted object keys; declaration
decoding verifies it. The declaration belongs to the immutable exact-name Tool
catalog, outside model-facing `ToolDefinition` and durable `ToolResult`.
Object constants and enum values compare without regard to property order;
validation must not rewrite the producer's result or exact number spelling.
Only declarations comparing object literals, including objects inside
array constants, need a sorted validation view. Ordinary schemas validate
the borrowed value directly.
An absent declaration means opaque JSON, not an inferred schema. Error results
retain their existing shape and do not assert the successful output contract.

Schemas use a bounded Draft 7 subset: scalar types, objects, arrays, properties,
required, additionalProperties, items, enum, const, non-empty `oneOf`/`anyOf`
unions, and annotations. Boolean schemas are allowed. References, regular
expressions, and other schema combinators (`allOf`, `not`) are unsupported, so
importing a declaration neither retrieves resources nor follows recursive schema
graphs. Construction validates the complete bounded grammar synchronously and
defers compiling the runtime `jsonschema::Validator` until first value
validation (`OnceLock`). Each declaration is at most 64 KiB, with schema depth
32 and at most 1,024 schema nodes; a catalog admits at most 2 MiB of declarations
including exact tool names. Batch admission checks the aggregate before mutation.

`TypedToolOutput` serializes one Rust result, checks its JSON bounds and
declaration before rendering model content from the same result. Assembling
the result checks the rendered content without rechecking the unchanged
canonical value. It has no UI
dependency. Portable imports validate successful foreign values before returning
them to the Tool runtime. Consumers replaying persisted output must obtain the
declaration from their saved composition baseline, never a replacement catalog.

Program eligibility is a sealed Local definition property, independent of model
schema and scheduling. Unavailable is the default and the only decoded/Portable
value. Callable permits the Agent executor to dispatch an internal program call;
Coordinator permits the outer program to request such calls. This metadata is
never a model-authored field, and it does not extend the Portable ABI. Policy,
approval, durable provenance and run ownership remain Agent responsibilities.

Settlement transfers the enforcement stamps to the result when the collector
has sole ownership. If an execution handle survives the body, settlement takes
one snapshot. The surviving handle keeps its original stamp limit and cannot
change evidence already attached to the result.

Process-producing Tools implement a bounded preparation callback. The orchestrator
runs it after policy admission and before Approval. Preparation resolves the exact
program and complete environment, fixes one opaque process plan, and returns
non-authorizing execution review metadata separately from the request digest.
Only a Local lease or a standalone native call polls the contribution's
native program and environment resolution future. A remote lease resolves its selector on the target.
The prepared call retains that plan. Before reserving a result, bind the
start to the reviewed mode, exact path spellings and original execution
[workspace grant](../../rsi-execution/core/README.md), or the identical native
Sandbox when no lease is present. A bound start still needs a live operation
admission at execution. All clones of a started execution share one consumption of
its reviewed plan and record one enforcement stamp under the same lock.
Only process-producing calls allocate a process slot. A standalone Runtime caller that omits explicit
preparation gets the same preparation before body execution.
Sandbox-owned temporary-directory selection is applied before the complete
environment is frozen, including standalone native preparation. The Tool
body receives the opaque plan and supplies only I/O options. It cannot
substitute an environment after review.
No process is spawned during preparation. Jobs may retain the move-only plan
and consume it exactly once through its original tuple.

Tool runtimes expose borrowed definition visitation as their catalog primitive;
the default owned enumeration clones that same visitation. Pre-copy admission uses it for schema-weight measurement
before owned copies and exact-name lookup for scheduling. Scheduling does not
clone JSON schemas. Scoped catalogs visit and clone
only their selected definitions; enumeration does not allocate the unselected
catalog. Providers preserve the same immutable catalog authority for visitation,
discovery and preparation.

Fragment cursor selection measures a borrowed serializable envelope with a
bounded counting writer. The caller can build its typed page once at the selected
UTF-8 boundary; Tool-result callers also use this selector before final encoding.

Admission validates a call and streams the compact UTF-8
object with `arguments` then `name` into SHA-256. Object keys sort lexically
at each level. Arrays and scalar spellings retain their serde_json encoding.
The argument byte bound applies to that same stream, excluding the envelope.
Neither the call ID nor execution metadata participate. Preparation freezes
the lowercase hex digest in `ToolResultIdentity` before Stage 1 policy
evaluation. The Tool and reviewers receive the original object order.

`ToolDecision` distinguishes pre-start `Denied`, policy-only
`Proceed` (with optional `verified_request_sha256` re-check when no `AroundTool`
body wrapper is installed), `Ready` (and `ReadyWithVerifiedDigest` re-checking
`request_sha256` after human approval before installing an `AroundTool`), and
pre-intent `ShortCircuit` (carrying `contribution_id`, `ToolResult`, and an
optional `ColdToolReceiptSink` invoked before result publication).

## Prepared effects

`ToolPreparedEffect` describes only the exact operation retained for start.
It defaults to `RequiresReview`. A native capability can declare `ReadOnly`
or `LocalWorkspaceMutation` with every target of a confined, non-deleting
change. Only the capability can establish that all endpoints stay inside
the retained workspace write boundary. Preparation must not create files
or directories. Local read-only inspections and changes confined this way
can use the [response review](../../rsi-agent/auto-review/README.md) shortcut.
Remote calls, shell commands, coordinators, escalation and externally supplied
implementations always require review. A classification grants no authority
and never substitutes for the Tool policy, approval or sandbox checks.

PreparedStepMedia is a read-only capability for the exact images of the producing language request. Tool start supplies it only after authenticating the invocation. It exposes neither a general CAS reader nor a Session lookup.
