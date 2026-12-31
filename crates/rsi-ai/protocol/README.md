# rsi-ai-protocol

An explicit account check produces a `ProviderQuota`. A reported balance
preserves the provider's decimal text and unit, together with its decision
on whether funds suffice. Unsupported services, unavailable results and
rejected credentials carry no numeric value. This observation is transient
and independent of usage counts or model context limits.

Language completion with `max_tokens` or `cancelled` may close still-open content
as partial evidence. It never makes partial Tool arguments executable. Natural
Stop and ToolCalls continue to require every content block to be explicitly closed;
the Agent's settlement projection decides whether partial safe text enters context.

`LanguageProfile::input_capacity_tokens` validates the finite generation cap and
the exact model limit, then owns the request input-window calculation:
the context window minus the larger of the default output reserve and the explicit
request output cap.

Finished(MaxTokens) assembles as LanguageAssemblyError::Incomplete, carrying
bounded partial output and usage rather than a successful LanguageOutput. The
event grammar remains strict; the terminal event closes any remaining blocks,
so empty content and unfinished Tool arguments remain valid incomplete evidence. No caller
may use incomplete content as Tool execution authority. A request's explicit
output cap is validated against the actual prepared model profile before
credential or Media access; capability reserves never supply request defaults.

This package is the authoritative provider-neutral semantic contract for the
Language and Image `rsi-ai` capabilities. It defines closed validated requests, normalized
events and results, strict assemblers, safe provider errors, locator-free media
descriptors, and prepared-call facts. Exact request JSON shapes live in
the [product schemas](../../../schemas/rsi-ai/README.md); aggregate and temporal
invariants remain enforced by this package.
Retry policies validate their limits and unique failure kinds at construction
and decoding. Prepared snapshots reuse the typed policy.
A provider may configure 0–16 retries, up to 16 distinct failure kinds, an
initial delay of at least 1 ms, a maximum delay up to 60,000 ms no
smaller than the initial delay, and jitter of 0–1,000 per mille. By
default only proven non-dispatch is eligible. Language regeneration
must be explicit to allow uncertain or known dispatch.
An empty kind list authorizes no kind on its own. A live prepared Language
call may also supply [exact provider codes](../provider/README.md) from its
deployment. They describe the active registration, never a durable right
to repeat a call. The Session records the actual failure and scheduling
decision without copying deployment code lists into every model intent.
Optional provider request IDs follow the identifier bound. A malformed ID
leaves the original failure facts intact.
Message construction and decoding validate the role and every content block.
Assembling or decoding a Language request checks the messages' aggregate limits
and Tool call relationships once. Changing request options reuses those checked
messages and checks the new controls and total size. An explicit `LanguageRequest::validate`
also rechecks the individual messages. Canonical JSON writes use the validated
encoded weight and recursively sorted object keys. Sorting preserves length.
The writer streams message bodies and only sorts individual metadata values
that need key ordering. A failed sink reports an encoding error.
Nested Tool results admit the Tools protocol's complete content array plus one
text block for retention notices. Outer message, media and request byte limits
remain independent; Context never drops legal images to make room for a notice.

`TokenUsage` totals are inclusive: input includes cache-read/cache-write tokens,
and output includes reasoning tokens. The disjoint cache buckets cannot exceed
input together; reasoning cannot exceed output. Constructors and deserialization
reject impossible or overflowing counters. Missing counters mean unknown, not
zero. Concrete adapters own wire normalization; semantic consumers never add
cache or reasoning subsets to the totals.

Exact model-capacity facts are stored in `LanguageModelProfiles`, a bounded
map shared by concrete adapters. The bulk constructor adopts the
configuration map after checking the same count and identifiers as
individual insertion. Model identifiers must be explicit; an
unknown model has no inferred or family-based fallback capacity.
Reasoning effort uses an adapter-owned ASCII identifier of 1–32 bytes rather
than a neutral ordinal enum. A generation-pinned `LanguageProfile` declares up
to 16 unique supported identifiers and an optional declared default. Absence
means the provider default is unknown; it never implies medium. Prepare rejects
undeclared choices before I/O. Discovery candidates use the same identifiers
and optional display-name bounds as configured models. They confer no effort
authority and may advertise a maximum output equal to the context window. That is a
provider limit, not an execution reserve: configured `LanguageModelLimits` still
require a maximum reserve strictly below the context window to leave input room.
Remote model catalogs retain connection failures through `ModelsError::Api`.
Their bounded pages validate count, strict order and exclusive continuation at
the client boundary without acquiring provider invocation authority. Both
`LanguageModelPage` (via an optional sparse `display_names` map keyed by exact
deployment and model within that page) and `LanguageModelDescription` (via an
optional `display_name`) may carry an operator-configured UI display name of
1–256 UTF-8 bytes (non-empty after trimming, no Unicode control characters).
Display names are presentation metadata omitted on the wire when absent and
never enter `LanguageProfile` or persisted session replay identity.

`rsi-tools-protocol` owns freeform grammar and `rsi-media-protocol` owns
locator-free image/audio metadata validation. This package imports those
validated values into Language and Image requests and adds capability-specific
aggregate and relationship limits without defining competing grammar, MIME,
digest, size, or dimension semantics.
`MessageContent::File` retains a locator-free verbatim `FileRef` and the caller's
`local_execution` fact. Files are model-facing handles, not provider file uploads.
The provider SDK resolves a path from its frozen optional file reader only for
local execution and formats it with `file_handle_text`; absent or nonlocal access
produces an explicit unavailable handle. The execution fact grants no authority.
No provider reads or uploads the complete file, and a file reference does not
imply image/audio capability or filesystem authority.
Decode a normalized Language event directly into its typed fields in any
order. Reject unfamiliar field names before consuming their values. Only
terminal events can carry replay state, including explicit null. A content
start is a closed object. Text and reasoning carry only a string tag. A
Tool call also requires its ID, name and syntax. Syntax and finish reason
are strings. Each normalized event exposes the same context-free field
validation for durable envelopes. `LanguageStreamValidator` owns ordering, aggregate bounds,
and terminal grammar across the stream. It retains block states and counters,
not content, sources, warnings, replay payloads, or provider errors. A valid
Failed, MaxTokens, or Cancelled stream is admissible evidence; validation alone
never authorizes Tool execution. `push(Finished)` checks terminal relationships
before accepting the terminal event; `finish()` verifies terminal presence.
Both the validator and assembler accept a borrowed run of consecutive deltas
for the same open block. The caller may use any stable string storage that
dereferences to UTF-8 text. Neither operation requires converting the run to
owned strings. A run must contain at least one fragment. Every
fragment makes nonempty progress and the whole run fits the same assembled
byte bound as individual deltas, including when fragments share storage.
A rejected event or run leaves the accepted prefix intact. A caller replacing
a rejected event with a failure terminal may continue from that prefix.
`assembled_bytes()` reports the prefix's admitted UTF-8 bytes across content
fragments, Tool IDs and names, source fields and warning fields. It excludes
JSON framing, replay state and terminal errors.
`LanguageStreamValidator::push_deltas` returns the admitted run's UTF-8
byte count. `LanguageAssembler` uses it to reserve space once for the run
before appending fragments directly to the destination block. Its serialized
state is diagnostic.

For parsed JSON, `validate_json_structure` applies the AI protocol's depth
and node limits in the [shared walk](../../rsi-meta/contract/README.md).
`validated_compact_json_len` also measures the compact encoding
during that traversal, using each parsed number's spelling and the
UTF-8 widths of escaped keys and values. `json_escaped_str_len` includes
the two string delimiters. `json_escaped_char_len` measures a character
within them. A length that exceeds `usize` saturates at `usize::MAX`.
`validated_compact_json_fits` compares that length with a caller's limit
during the same structural walk. A key or string whose raw bytes already
exceed the available space needs no escape scan. Structural errors still
take precedence over the byte decision.

`ProviderExtension` is a construction- and decode-validated closed value. Its
namespace, version, JSON value, and exact encoded length are immutable and
shared across clones; callers receive borrowed accessors rather than mutable
fields or the internal `Arc`. Admission measures the envelope during the
value's structure check. Debug output identifies the format and byte count
and omits the payload, including private Tool continuations. The JSON object
shape and field order remain the durable wire contract.

This package is also the sole authority for deferred
status, checkpoint, and batch types. Checkpoint clones share frozen call and
operation identity while advance validates only the new monotonic transition.
Creating or decoding the closed
extension performs its full identifier, JSON-structure, and size validation;
trusted in-process checkpoint clones and batches do not serialize or revalidate
that immutable state per event. Serialization preserves the existing six-field
wire.

Language tool declarations always retain a bounded JSON function schema and
may additionally carry one bounded provider-neutral Lark freeform projection.
Language admission applies the narrower AI name length and node limits to
imported Tools. [Tools](../../rsi-tools/protocol/README.md) owns the name
grammar, schema node count, depth and encoded schema and grammar sizes.
Request admission checks aggregate sizes and distinct names. A specific
choice must match a declared name exactly. Raw call and response format names
use the same grammar with the AI length limit. Constructors and wire decoding
enforce generation settings before request assembly. The full options envelope
is measured with the selected definitions.
Adapters that cannot preserve freeform semantics reject the request during
Prepare; they must not silently downgrade it to a function call. Every
normalized tool call records whether the provider emitted function or freeform
syntax, so retained history keeps the matching provider wire type even if the
current tool catalog changes. Tool-call identifiers are conversation-wide
unique. A Tool message contains exactly one result, that result follows its
retained assistant call, and a call has at most one result; adapters may
therefore project historical wire kind without guessing from an ambiguous
global identifier set.

Deserializing a language profile, provider extension, message, complete request,
deferred checkpoint, independently public request setting/tool/format, media
descriptor, capability request, or provider error performs the same semantic validation as its public
construction boundary. Every successful complete-request constructor and
builder additionally enforces aggregate relationships, at most 256 media
occurrences, at most 256 MiB of declared raw media across those occurrences,
and canonical encoded size. Recursive JSON limits belong to each external JSON
field, not the enclosing typed request. Canonicalization trusts that closed typed
invariant, sorts owned object keys in place without changing array order or number
text, and checks the actual output length; it does not impose a second admission limit.
Invalid wire, durable JSON, or public construction cannot create one of those
invalid typed values.

An Image request with a mask is an edit and therefore also contains at least
one image input. Adapters reject unsupported edits during Prepare and never
silently route a mask-bearing request to generation.


## Portable provider transport

The `portable` module owns framing for versioned native provider business
protocols. A logical JSON control packet or binary body is fragmented across
Meta Messages of at most 64 KiB payload plus a 9-byte header: kind (0 JSON, 1
binary), little-endian u32 total length and u32 offset. Fragments have exact
contiguous offsets, unchanged kind/length, no zero progress except a sole empty
packet, and no trailing bytes. JSON packets admit at most MAX_REQUEST_BYTES plus
256 KiB of provider metadata; binary packets use MAX_BINARY_CHUNK_BYTES. Receiving
can narrow its JSON ceiling for metadata-only phases, and reserves the complete
declared packet against the caller's explicit ByteBudget
before allocation. Each decoder owns one incomplete packet; malformed input
permanently closes that decoder and releases unfinished storage. Completed
packets retain byte ownership through clones until the final owner drops.

The framing preserves full validated request sizes without increasing Meta's
per-Message limit. Credential values and Media bodies use binary packets and
never enter JSON envelopes. Packet Debug reports only kind and retained byte
length. Frame lengths are byte-retention bounds, not RSS promises. Semantic
Language/Image DTO and terminal validation remain with their existing owners.


The version-4 `rsi.ai.portable` control protocol uses closed Describe,
PrepareLanguage/PrepareImage and StartLanguage/StartImage requests. Describe
provides exact bounded model declarations, including the features usable during
synchronous compatibility checks. Unsupported declared features are rejected
before credential/media access. Prepare sends the caller's redacted snapshot
and validated request; its response preserves that entire snapshot and returns
at most 64 KiB of transient provider state. Start receives that frozen request
and state exactly once through the consuming provider adapter. No native token
table or pointer is persisted by this contract.

Only Start admits Credential and Media requests. Their replies are binary
packets. A Media request identifies a descriptor already present in the frozen
input and a bounded offset/length; the bridge uses the original PrepareContext
resolver, so complete request-weight admission and digest validation remain
unchanged. Native errors carry only kind and dispatch status, without arbitrary
provider diagnostic strings. Language events use their existing typed schema;
Image headers carry output index/sequence/MIME and are followed by a separate
binary packet for each output chunk. A final semantic event and clean Portable
terminal are both required; extra events or EOF without terminal fail closed.

Control JSON must preserve its typed serialization shape. This rejects unknown
fields silently ignored by nested serde unit variants without changing the
existing Language/Image public Rust shapes. Opaque provider state stays bounded
by the normal AI JSON structure limits as well as its smaller byte ceiling.

`LanguageRequestOptions` freezes validated non-message controls and caches their
exact message-byte allowance at construction. Its budget and complete request
serialization share one wire representation. Measure the envelope with empty
message and Tool arrays, then include the [admitted Tool lengths](../../rsi-tools/protocol/README.md)
and array separators without serializing schemas again. Decoding a request or
changing its controls uses the same calculation and reuses measured Message
sizes when available. Reading the allowance is infallible and does not encode
the controls again. `LanguageRequest::new_with_options` checks
message structure, cross-message relationships and encoded message bytes against
that allowance without revalidating the frozen controls.

Image assembly derives the `MediaId` of each complete output directly from
its binary body. The digest stays typed through descriptor construction.

Each `Message` shares its immutable content blocks across projections and
requests. Construction and deserialization enforce the same role and content
bounds. An image or audio block checks its kind against the immutable
[descriptor](../../rsi-media/protocol/README.md). Each occurrence still counts
toward its request's byte and media limits. Invalid nested content reports its
indexed path. Successful validation does not allocate diagnostic paths.
`Message::without_reasoning` returns unchanged messages in their original
ownership form and drops reasoning-only messages. A filtered assistant
message contains only surviving validated blocks, in order. It retains
neither the original private blocks nor the original encoded length.
An owner measuring a message for retention uses `Message::measure_retained`.
That exact size follows the immutable message through clones. It is excluded
from equality and the wire. One-off messages need no advance measurement.
Request admission and projections use the same array measurement. Both reuse
known lengths. A single text block needs only its role, fixed JSON structure
and escaped text length. Other content is measured by the canonical encoder.

A caller that must inspect the size of a projected message list before emission
can use `MeasuredMessages`. It owns the ordered list of borrowed and owned
messages and its exact JSON array length. Measurement uses the retained size
of each message where available and includes the array brackets and commas.
Admission consumes that list, checks
the request relationships and the selected options' byte allowance, and reuses
the measurement. Callers cannot supply a length. A replacement pass remeasures
the array once if any message changed.

Complete requests remain closed; independent
`with_*` updates and deserialization retain their validation.
Consuming a request can transfer its validated messages without cloning them.
Reassembling changed messages still crosses the complete-request constructor and
its aggregate relationship and byte checks.

The Tool dialect identifies the selected route's projection. Responses,
Chat Completions, Anthropic Messages and Gemini function declarations are
distinct. An adapter advertises freeform and image-result support separately.

A Language request may carry an opaque in-process retention owner. This owner is
excluded from serialization and semantic equality and survives provider prepare
until the prepared request is dropped. Retained requests cannot use unchecked
mutating builders or consuming message extraction; callers construct a separately
admitted request when copying or extending it. A uniquely owned request can
narrow an existing output cap in place before dispatch. This can only reduce
its encoded weight. Estimate input from cached canonical bytes at four bytes
per token, leave a quarter of the remaining room (up to 32,768 tokens) for
estimate error, and never lower the cap below the lesser of 1,024 and its
configured value. Absence stays absent. A shared request stays immutable.
Retentions accumulate in a flat shared collection. Clones retain their captured
owners; attaching another owner preserves existing owners without building a
recursive destruction chain.

Validated request options and requests share immutable Tool definitions across
clones and context planning. Constructor and wire decoding still establish their
own request aggregate limits; the composition catalog may
include additional tools omitted from a request.

Portable `LanguageInput.request` preserves the caller's original settings. For
translation, its explicit output cap wins; otherwise the captured
`LanguageInput.snapshot.language_settings.profile.default_output_tokens()`
supplies the declared default. The prepared snapshot identifies the call by ID.
The Portable provider also carries the frozen `file_handles` for local
file references. Provider authors use `LanguageInput::file_handle` when translating
file blocks. The original request remains unchanged; handles contain
only model-facing text, and resolving them requires no dependency RPC or file I/O.

An ordinary live Tool follow-up can carry the previous replies' bounded
provider replay through its invocation origin. The origin owns at most one
extension allowance for this purpose. A prepared call must match the Session,
deployment, model, endpoint, credential source, provider generation and
protocol before the adapter receives it. Auxiliary and summary calls receive
none. The Executor moves Tool continuation data outside the profile's
accepted extension formats into that live origin before publishing any
attempt page. Such data never enters the request, its hash, the HTTP origin
metadata, or the Session log. Declared replay formats retain their ordinary
normalized terminal evidence.
