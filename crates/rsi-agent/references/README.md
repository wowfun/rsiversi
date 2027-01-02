# rsi-agent-references

An [imported exchange](../session-protocol/README.md) exposes its
question and completed answer as different roles at the same Fact.
Reasoning and omitted replies are excluded.

Recorded reference reads accept original Human claim Facts and authored content
in `StepInputsPrepared`. For prepared input, `content_index` addresses the ordered
flattening of replacement and added message blocks; unchanged claim entries add
no blocks to that Fact. Bounds come from the selected validated Fact rather than
a single-message constant. Existing Session and inherited-interval authority
checks remain the read boundary.

This owner captures, verifies and reads immutable human-selected conversation
references. It consumes mechanical SessionStore operations and the Agent-owned
wire values. The Context builder consumes only their inline previews; it never
calls this service or reads CAS. Product Session admission supplies the actual
target Header, and the model Tool obtains it from AgentCallerAuthority.

Version 3 envelopes separate native immutable Header bindings from product-owned
observations. Capture provenance is either the existing bounded suffix or one
exact selected record/content field, UTF-8 byte range, full original text digest
and source cutoff. For a native selection, the capture context supplies the
source binding. References reads one forward window under the Store budget,
matches the indexed full field length and digest, then slices on UTF-8
boundaries. For an observation, the product owner rereads and authorizes
the original before the trusted in-process capture boundary. References checks
the digest against those bytes before slicing. Native reads and capture use the
same window and export-field checks. A reader may borrow the original for the
duration of the window and return just the requested slice. An indexer
consuming a validated Fact can take ownership of decoded human and imported
text and uniquely held Tool display text. Both projections retain identical
content indices and exclude the same private fields. Project assistant
text directly from validated packed text runs. A single fragment stays
borrowed. Join fragments within the same block in stream order and expose
blocks in source index order. An exact selection joins only its own block.
Reasoning,
raw provider requests and arbitrary Tool JSON are never reference exports.
Only direct human text, conversation assistant text, and explicit Tool text
evidence can be selected. Source growth does not change an already frozen CAS
envelope. A source identity or original-text mismatch rejects capture.
Suffix, selected native and observed captures consume a non-serializable capture context
issued by the product after independently admitting source reading and target
mutation. It binds complete source coordinates and identity, the shared receiving Header and
both admission lifetimes. This owner verifies that binding and source integrity;
admission must remain current before reading, before CAS publication and at
delivery. Keep both admissions with the result until the waiter rechecks them
and registers the capture. A revoked result releases its reservation and CAS
lease even when the worker finished before revocation.
Host grant policy stays with the product. Protected sources and targets cannot
be captured. Equal path spellings on different machines do not share a workspace.

Capture uses at most 1,024 Facts and 16 MiB of encoded suffix bodies, exporting
only direct human text and visible conversation assistant text. Walk visible
fields newest first until the 1 MiB limit, including block labels. Retain the
newest complete UTF-8 characters of the oldest included field. Emit the
selected text in source order with one label per block. Explicit metadata
records omissions and exact retained Fact coordinates. CAS stores the canonical envelope. Pending captures retain a
publication lease until explicit removal, successful acceptance or owner retirement,
with at most 256 captures globally and four per target Session. Verification binds
the complete frozen descriptor to its original target and returns a publication
lease held through submission or queue replacement. Cancelled attempts may release
that lease; canonical commit still rejects missing or deleting CAS objects in its
writer transaction. Explicit reads select a
recorded reference in the current Session or an authenticated inherited
interval. The Fact owner's Header binds the recorded descriptor. An inherited
read also matches that Header to the immediate child's frozen parent digest at each hop. Human draft previews use the same
envelope verification with the actual original target Header.

Fresh capture validates its immutable envelope and encodes it once for CAS.
The [protocol field bounds](../session-protocol/README.md) cover canonical JSON
size. Descriptor construction consumes the unchanged metadata and preview and
checks the returned CAS reference. External descriptors and durable envelopes
retain complete validation at their respective read boundaries.

The owner retains the two most recently verified immutable CAS envelopes. Cache
hits still check the exact snapshot length, target Header, metadata and preview;
current publication ownership is reacquired from bounded Store metadata even on
cache hits. On a miss the Store verifies the retained object's length and digest.
The reference owner decodes those bytes and validates the envelope. Eviction affects no durable state.
Two cached envelopes and at most two admitted workers bound decoded retention.

One service generation admits two finite workers. A dropped or timed-out waiter
cancels further steps, while an already dispatched Store operation retains its
worker permit until it returns. The owner drains those tasks at retirement.
Check observed text digests and extract selected bytes within the same finite
worker limit as native reads. Undelivered results release their owners.
Releasing a Session closes its current reservation generation, so an
already running capture cannot publish into that released generation.
Each target owns its in-flight slots and delivered captures together. Releasing
a capture looks up its target and removes just that ID. Releasing a target
detaches its entire generation. The registry releases its lock before dropping
Store publication leases, including on shutdown.
Worker failures remain distinct from caller cancellation and storage failures.
Existing Store validation preparation remains a separate integrity operation;
the suffix capture limits begin after that preparation. Responses contain at
most 64 KiB of text and an 8 KiB preview. Native fixtures test source exclusion,
limits, CAS tampering, exact retry stability, lineage and cancellation.

Every capture returns a unique `capture_id` in its snapshot descriptor. Equal
content still shares CAS bytes, while each capture retains its own publication
lease and slot. Release is idempotent by target Session and capture ID; it cannot
release another capture of the same content. The ID grants no read or execution
authority and remains harmless after submission or owner retirement.
