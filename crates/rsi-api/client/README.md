# rsi-api-client

This shared Rust library owns negotiated connection lifetime and API decoding for
native and browser connection plugins. It owns no socket, browser handle,
credential store or domain state. `ClientConnection` requires an explicit
Execution and a transport, verifies the connection description and exact operation
catalog and admits up to 4 control, 4 data and 16 subscription calls without
queuing. Each call holds one slot in its lane through completion, including
the lifetime of a returned stream's driver. Close fences all three lanes and
waits for those same slots to drain. Input, receiving and completed responses
have independent byte pools. Each pool has a separate 2 MiB control or
64 MiB data/subscription limit.

Reads reserve receiving bytes after validating response headers, using
the declared payload length when available; an unknown-length finite body still
requires its complete ceiling before body polling. A large read ceiling cannot
occupy the receiving pool while waiting for the server. Mutations retain their
maximum reservation before exchange, so receive admission cannot reject their
execution after dispatch. A retained image or page does not consume another
call's receiving pool. Completed retention can still reject a reply when the
application holds too much data. Domain clients consume the resulting ApiClient capability.

`ConnectionTransport` owns one exchange's I/O, exact generation headers,
deadlines and delivery uncertainty. It receives reserved mutation storage or a
bounded read receiving pool, a destination budget for completed responses
and the connection's cancellation signal. Dropping the exchange or stream
releases the corresponding local I/O. The shared connection supervises
one-item delivery. Admitted mutations survive response-waiter drop.
Connection retirement fences admission and cancels local exchanges. It
never stops the remote deployment or undoes a remote mutation.

Finite decoding acquires its response reservation before polling body bytes.
Shared HTTP response validation checks single-valued identity, content type and
length headers before body decoding. Native and browser transports supply header
values; neither owns an independent interpretation of those response fields.
The validated finite head carries encoding and length; HTTP status remains the
source for classifying a typed domain error.
JSON receives within admitted capacity; binary replies consume a fixed 16-byte length
prefix and reserve the exact combined payload before allocation. Metadata and
binary slices share their original allocation's lease. At finite EOF the decoder
compacts storage, acquires completed-retention admission and moves that allocation
before releasing its receive lease. The two pools may both be occupied during
handoff; no payload escapes its byte owner. Declared lengths, trailing
bytes, invalid JSON and premature EOF are errors.

SSE decoding consumes one frame at a time without an event queue. It accepts one
optional fixed `: ready\n\n` opening comment before any events, without allocating
domain storage. Other comments, repeated or misplaced openings are invalid. Only the API's
single-line `item`, `error`, `domain-error` and `end` frames are accepted. Domain
payload storage is admitted before copying, up to the operation's frame maximum.
A complete payload line in one chunk requests its exact length. For a line split
across chunks, the [protocol accumulator](../protocol/README.md) admits growth
and controls compaction. Common errors and framing use fixed small buffers.
Each pool charges allocated capacity, including any spare space. Completed items
acquire retained storage before releasing receiving ownership. Either pool can
reject excess storage without waiting. Retained clones and slices keep the
completed payload's lease.
JSON stays as raw Rust-validated bytes, preserving exact numbers.
Error frames require the explicit terminal `end`; EOF alone is never success.
The adapter must continue through body EOF and call `finish`, rejecting trailing
bytes after `end`. A decoder error poisons the decoder and releases partial state.

Tests split frames and binary prefixes at every byte boundary, exercise malformed
and truncated input, and verify retained capacity and last-slice ownership.

The shared response driver consumes a stream of immutable byte chunks supplied by
the transport. It handles finite/common/domain replies and explicit-end SSE,
including the five-second EOF deadline after an end frame. Native and browser
adapters retain I/O cancellation and the overall finite-exchange deadline; they
do not duplicate body decoding or error-status classification.

A non-HTTP transport that has already authenticated and negotiated its provider
may construct `ClientConnection::from_negotiated` with that exact immutable
connection description. The constructor validates the shared wire version; typed
clients discover optional operations explicitly and admit each call against the
current registration. The transport owns the
proof that those values belong to its captured provider generation. It uses the
same call slots, receiving/retained pools, owned mutation jobs and unpolled-stream
retirement as ordinary connection negotiation. Portable adapters use this seam;
they do not create another client admission or lifecycle implementation.
