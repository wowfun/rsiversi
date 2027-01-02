# rsi-session-export

[Imported exchanges](../../rsi-agent/session-protocol/README.md) keep their
question, reply disposition and available answer, including readable
reasoning only on request. They supply no provider diagnostics.

For a published Session, export binds the authorized Header and durable Fact
watermark to one [Store summary](../../rsi-agent/store-protocol/README.md).
A blank reservation cannot supply a published export. An admitted Session with
only queued inputs can still export its Header at Fact sequence zero.
`All` follows the immutable ancestor selection;
`Last(n)` and `None` stop that chain, matching Context. It never resumes execution,
contacts a provider, refreshes tools or reads current workspace instructions.
An unpublished draft exports its frozen Header at local sequence zero. A fork
also exports its selected ancestor intervals, up to their captured boundaries.
Every section reads the same captured intervals. A diagnostic uses the parent
Header validated at capture and cannot consult history outside its selection.
For an inherited request it replays only the captured chain ending at that
request's own Session, followed by the local Facts preceding the request.
A missing ancestor or skipped local prefix makes reconstruction unavailable.
Reading either kind of draft leaves it unpublished.
Every section selection, including last-request/response diagnostics, is valid for
a draft; absent provider calls produce explicit unavailable diagnostics.
The Session owner authorizes access and admits at most two simultaneous exports; this library consumes the mechanical Store.

Markdown and JSON select `header`, `messages`, `reasoning`,
`provider-input-evidence`, `last-provider-request`, and `last-provider-response`.
Short include names are `h`, `m`, `r`, `pie`, and `lpr`. The default is messages;
reasoning implies messages. The wire decoder rejects an empty set or reasoning
without messages. Typed options always carry a valid selection. Unselected sections are absent. Header metadata
excludes instruction text. Messages preserve persisted conversation and Tool
content, optional readable reasoning, media references and partial output; they
exclude injected instructions and opaque provider reasoning state. Each record
retains its source Session and Fact coordinates. Internal compaction output is
not an Assistant answer. Child Sessions are exported separately.

Conversation inputs appear at their final `StepInputsPrepared` Fact in the
order selected for entry. Each user row identifies that Fact and its zero-based
`input_index`. An unchanged or replaced input also retains its original
`claim` coordinate. Authored content has a `content_offset` within the
preparation Fact. Repeated entries and empty user messages are preserved.
Markdown quotes human input text in message order. Attachments and the source
coordinates stay with the same row. JSON retains the structured content blocks.
Unentered claims, rejected input and developer guidance produce no user rows.
The exporter retains at most one page of recent claim bodies and rereads an
older referenced Fact within the same immutable interval and Turn. It keeps
the last such reread for reuse. Entries are rendered one at
a time, including when the final list repeats a large original message.

At the first requested diagnostic, one backwards scan selects the latest
completed Conversation effect within the accepted watermark. It supplies the
intent and settled response directly. Only semantic reconstruction needs
earlier Fact pages. Within one evidence record, sections referring to the same
original Fact share a single read. Each must match its original section,
digest and byte length independently. The [default Context projection](../../rsi-agent/context/README.md)
uses recorded options and the recorded language profile. It excludes provider-private
reasoning. Combining the projected conversation with recorded system and developer
messages requires checking the new message relationships and aggregate size.
The diagnostic identifies this approximate reconstruction and its limitations.
Missing evidence or reconstruction capacity produces an explicit unavailable
diagnostic, never fabricated input.
Shared-pool pressure is transient: the same accepted watermark can yield an
unavailable request diagnostic under pressure and an approximate reconstruction
after capacity is released. Persisted sections retain the same watermark and
content; the diagnostic does not replace historical evidence.
Missing historical language profiles likewise make reconstruction unavailable;
export never consults a current provider or invents historical image capability.
Response output is reconstructed from normalized durable events, not raw HTTP.
Neither diagnostic contains credentials or claims exact provider wire replay.

Export retains bounded Store pages and emits at most 64 KiB UTF-8 per chunk,
under consumer backpressure. Start fixes the source Session ID, inclusive Fact
sequence and options. Complete
reports the total UTF-8 byte length. Consumers require contiguous chunks, the
matching final length and EOF immediately after Complete. These checks detect
gaps and truncation. Equal-length content substitution is undetectable at this
layer. Missing completion, changed identity and oversized chunks are failures.
The stream has no
whole-artifact byte limit. Cancellation yields one error then EOF, releasing the
producer, pending reads and validation leases; it never emits a successful completion.
The native sink writes a unique temporary file beside the destination, creates
parents as needed and replaces the destination only after verified completion.
Before final persistence, explicit cancellation removes the temporary file and
returns `FileWriteError::Cancelled`. The last token check after file synchronization
is commit admission. Once admitted, persistence runs to its actual success or
filesystem failure; late cancellation does not change that result. Dropping an
admitted wait future loses confirmation and cannot promise that no file was saved.
Application owners retain their worker through completion. Stdout cannot retract
bytes already delivered and reports failure separately.

Tests exercise this public stream and sink with isolated deterministic Stores,
including selection, inherited history, request evidence, concurrent append,
large artifacts, backpressure, malformed streams and interrupted file output.

Native facts preserve Model and Program Tool origins and the sealed program role.
Program evidence remains exportable even though its internal Tool results are
excluded from provider Context. Human-readable projections label that origin
without fabricating a model request for an internal program call.

Diagnostic request reconstruction receives the service's shared Context budget.
It retains admission through speculative reconstruction and serialization rather
than opening an independent pool alongside executing or parked Sessions.
Pressure at any reconstruction stage reports `context_capacity`; semantic failure
reports `semantic_reconstruction_unavailable`. Neither is a historical request.

Evidence resolution uses conservative workspace for recorded text, decoded sections
and metadata. Reconstructed requests separately account for their typed
projection and JSON output. The exporter writes the pretty diagnostic once,
admitting output buffer growth before allocation. Only Markdown looks for runs of backticks and adds
a longer fence in the same buffer. A failed reservation discards the partial
render and reports `context_capacity` before yielding any diagnostic body.
The producer releases reconstruction workspace when rendering finishes and
holds credit for the output buffer until the consumer advances past it.
Evidence and request workspace factors provide policy headroom and cannot
establish allocator bounds or predict RSS.

Inherited intervals use the [descendant authority](../../rsi-agent/store-protocol/README.md) for every page, including after an ancestor retires.
