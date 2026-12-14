# rsi-acp

The AgentBackend configuration method dispatches validated select assignments,
with the native owner retaining mutation and cleanup lifetime. Returned full
configuration state and preceding notifications cross the router-owned writer
drain barrier; a configuration backend need not add another barrier.

This ordinary connection driver consumes the validated ACP wire contract. Each
peer owns at most 32 pending requests, 8,192 queued incoming messages and independent
8 MiB encoded-payload budgets for each direction (16 MiB combined). Incoming
retention cannot spend the capacity needed for permission replies or cancellation.
Incoming saturation retires the peer; it cannot block response correlation behind
unconsumed notifications. Local frame, byte or write-queue admission failure is
inert before dispatch. Once a request is queued, cancellation means unknown delivery.
Each ordered reader returns its last chunk to the transport for reuse.
The driver consumes borrowed records before the next read. A process
transport can supply its own storage without copying. Connection byte
permits follow queued frames and replies. Consuming a response transfers
the result or error to its caller and releases that permit.
Outbound envelopes borrow the method, request parameters and reply values
while encoding directly into the bounded frame. The queue owns the encoded
bytes through flush. It retains neither the input tree nor a second copy.
Notifications omit the request ID. A reply preserves the ID type and carries
exactly one of result or error, even for a null result. A large string fragment
can reserve room for the remaining JSON syntax and LF. Spare vector capacity
does not increase the frame or direction limits. Only external bytes
use the untrusted-input decoder.

Writes are serialized and acknowledged only after flush. `try_respond`
synchronously admits an exact reply and returns
a `ResponseWrite` receipt. Capacity means temporary byte/write-queue saturation;
Protocol rejects an unencodable or oversized local frame, and Closed means the
writer is unavailable. Local rejection leaves the incoming request intact so a
corrected reply can be admitted. Dropping
the receipt relinquishes observation only, not the admitted write. `respond`
combines this same admission with waiting for flush. A drain waits for
write-queue capacity, with connection cancellation ending that wait. A drain barrier passes
all earlier writes and is required before a load response. Request cancellation
or response timeout retires the connection: delivery is then unknown and never
automatically retried. Unknown response IDs and malformed frames also retire it.
An already flushed permission request is the exception: abandoning its local
waiter retains its exact correlation slot until the peer replies or disconnects.
The existing 32-request limit includes these slots. Late permission replies are
discarded and cannot authorize a cancelled prompt; no request is resent.
Prompt deadlines belong to the application; initialize uses ten seconds and
control calls thirty seconds. Cancellation settlement/drain uses thirty seconds.
Incoming messages have monotonic connection-local ordinals. Each correlated
response records the preceding incoming-message horizon; consumers must process
through that horizon before publishing replay completion or a prompt's final
projection. Correlation alone does not mean a consumer has drained its queue.

`PeerHandle::abort` synchronously closes wire admission and signals both driver
tasks through the short frame/drain admission lock, recording Closed when no earlier failure exists. It cannot retract an
already accepted transport prefix; the Peer owner still joins transport cleanup.

`Peer` owns the reader and writer tasks. Its explicit close cancels, joins and
closes transport; dropping the owner cancels transport work. Detached product UI
controllers retain the Host-owned Peer rather than owning its lifecycle.
The Process adapter retains `ManagedDuplexProcess`; Process performs termination,
pipe shutdown and reaping. The driver neither starts ambient commands nor owns
an alternate subprocess mechanism.

`server::run` dispatches stable agent methods to an application-owned backend.
It requires initialization, rejects unsupported methods and validates raw setup,
prompt and cancel parameters before DTO conversion. It admits at most 32 handler
tasks, bounds initialize/control operations to ten/thirty seconds, and leaves
prompt duration to native execution policy. Load backends must finish complete
frozen-horizon replay before returning; the router then crosses the writer drain
before sending the response. Backend shutdown owns cancellation and settlement
of admitted native work, even when a caller or handler future disappears.
Clean EOF may cancel a handler still observing a delivered response. Its Closed
receipt does not make retirement unhealthy when the peer has already closed
without a driver failure. Protocol, capacity, driver and cleanup failures remain
explicit; response delivery is never retried.
Writer completion racing with an already published clean close preserves that
retirement result, including transport cancellation reported as Closed. A writer
failure while admission remains open retires the connection; transport cleanup
failures remain observable after admission closes.
A flush receipt lost while admission is still open retires the peer. Losing that
observation after clean close preserves the existing retirement result.

Transport close reports settlement failure. In particular, a Process wait error
cannot become a successful peer close or a Closed external conversation. Retiring
a connection still joins both driver tasks and attempts the transport cleanup;
a driver join failure remains a close failure even if transport cleanup succeeds.

Handler first polls follow incoming wire order before concurrent continuation.
A prompt backend must synchronously admit or reject its operation before its first
await. Consequently a following cancel observes that admission even on a
multithreaded executor; task scheduling cannot invert these protocol effects.
