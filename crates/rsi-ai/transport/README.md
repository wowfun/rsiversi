# rsi-ai-transport

This internal support package provides injectable bounded HTTP transport,
successful/error body collection, incremental SSE decoding, streamed JSON
request encoding, and bounded extraction of large JSON string fields or object
array items. Provider semantic translation remains in the owning provider
package.

Catalog decoders accept named JSON objects for both the page and its rows.
Decoding stops at the first row beyond the discovery limit, even if the
provider would filter that row out before presenting the catalog.

Cleartext HTTP provider endpoints are permitted on localhost and IPv4 or
IPv6 loopback addresses. Other provider endpoints require HTTPS.

Failures while delivering response bytes remain transport errors. Once a
provider returned a successful response, exceeding a configured body, JSON
envelope, item, or nesting bound is output validation; malformed JSON shape or
encoding is a protocol error. Shared mappers keep that distinction consistent
across providers. The shared OpenAI-compatible context-limit classifier changes
only the provider-neutral kind and preserves every already-validated status,
provider code, phase, dispatch fact, retry hint, request ID, and safe summary.

SSE decoding requires the provider to select a finite frame ceiling within the
transport's absolute bound. The production HTTP transport normalizes upstream
body chunks into items of at most 256 KiB before the decoder can retain one
across a yielded event; injected transports must honor the same item contract.
Larger wire frames remain valid when delivered as multiple bounded items.
Delta-oriented protocols use a 16 MiB default frame ceiling. A single
transport item is still limited to 256 KiB.
OpenAI Responses uses a larger bounded ceiling because a terminal event may
carry the complete response; normalized event-count and output-byte limits
remain separate semantic gates. The decoder admits retained bytes in 256 KiB
units. Each unfinished frame begins with one unit and grows only when the
process-wide claim set remains safe: all unfinished frames can reach their
declared ceilings and finish in some release order. Registered claims with no
allocated units are waiting for admission and do not participate in that
completion simulation, except for the candidate being granted. Empty transport items do
not alter cross-item CR/LF framing state. Decoding is invariant under byte-chunk
partitioning, including split UTF-8 and mixed CR, LF and CRLF endings; the CR
flag describes only the last consumed byte. A delivered `data` value owns
its actual units until the consumer drops it. Cancellation removes a queued
growth claim, and no admission lock is held while waiting for bytes or capacity.
Frame storage grows geometrically up to the provider ceiling within already
acquired admission. A complete first line can use its actual length. The
decoder compacts data in place, validates all fields and charges the retained
capacity. It only requests a shrink when that can release admission units.
An uncontended claim whose declared maximum fits alongside all other claims
needs neither a wait ticket nor a completion simulation.
At most 1,024 unfinished claims exist. Admission state changes run one bounded
scheduler that wakes only the waiters it actually grants; waiter tasks do not
repeat global safe-state simulations after a broadcast wake-up.

Text-only JSON requests encode a borrowed serializable value directly into
one bounded buffer with a `Content-Length`.
Requests containing binary media stream base64 from retained bytes without an
encoded full-body copy. Each JSON Pointer must refer to a distinct `null`
slot, including a possible root slot. Resolve the slots against the same
immutable template being serialized. Write each escaped prefix in place,
record where the stream continues with media and leave unrelated keys,
values and nulls untouched. At most 256 slots are admitted. The transport
checks the exact projected length before returning a body. Concrete providers
cap it at 384 MiB. Raw base64 chunks are a multiple of three bytes except
possibly the last chunk of each insertion.

The streaming response extractor owns JSON string/key escaping, nesting, total
body, retained envelope, and extracted-item bounds. It replaces an extracted
string with `""` or each extracted array item with `null`, then returns that
bounded normalized envelope for the provider's typed semantic validation. Each
object-array item is syntactically validated before it is emitted; later
envelope validation remains terminal for the whole operation. Slice admission
scans until the next event without buffering later items, avoiding a public
per-byte call on very large bodies.

Small typed control projections are deserialized from a bounded body stream
without retaining ignored provider fields. Every selected top-level string has
a declared decoded-byte bound that is enforced before `serde_json` can retain
the field in its parser scratch space. Projection parsing has a fixed
process-wide admission bound, and caller cancellation disconnects the parser
rather than leaving a queued background task.

The production client performs one request with redirects disabled, a 10-second
connect timeout, and a five-minute whole-request timeout. Callers that need
different finite deadlines can construct it with `ReqwestTransport::with_timeouts`.
Language providers may instead select `with_streaming_timeouts`: a bounded
connect and response-header wait, with no total body deadline. The SSE decoder
then enforces its selected idle allowance across network reads. Only a complete
valid event or heartbeat resets that allowance; empty chunks and incomplete
frames do not. Time spent waiting for local frame admission or a downstream
consumer is excluded. DeepSeek selects 10-second connect and 300-second header
and SSE idle waits; other providers retain their existing policy.
Stream failure codes enter provider diagnostics only when they satisfy the
provider error token contract; invalid codes cannot panic error mapping.
HTTP rejection errors preserve the actual dispatch status. A 413 payload
rejection is an invalid request. A 429 with the exact provider code
`insufficient_quota` reports exhausted quota. Other 429 responses report
rate limiting. The adapter selects the ordered error-code
fields for its dialect. A Language rejection retains a valid request ID
from `request-id`, `x-request-id` or `x-amzn-requestid` in that order.
An integer `retry-after-ms` takes precedence over `Retry-After` (seconds or
HTTP date). Only positive delays become hints. The frozen Language policy
owns all retry decisions.

For a successful HTTP response followed by a direct Language stream failure,
only the bounded request ID follows the stream. The success status and
retry headers do not become failure facts. An absent ID leaves the decoded
stream unchanged.
Error-body collection has a 64 KiB byte limit and a five-minute absolute read
deadline, including for streaming transports. An unreadable, oversized or timed-out
error body falls back to the safe summary while preserving the received HTTP status.
Cancellation is observed both before response headers and while the response
body is being consumed. Bearer headers are constructed through temporary
zeroizing storage and marked sensitive before entering the request header map.
The request map and HTTP client necessarily own ordinary header bytes while the
attempt is live; they do not provide a zeroization guarantee and must not be
used as a credential cache.

One immutable admission selection builds at most one sorted active-claim
simulation. Candidates with an identical rejected allocation shape reuse that
result only within the same selection. A grant or release starts a new selection;
there is no persistent safety index. Growth priority, ticket order, sealed-byte
accounting, and the completion-safe grant rule remain the admission contract.
Small-state equivalence and contended operation counts guard this optimization.
