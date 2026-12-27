# rsi-pty

Failed native reaping retains the terminal in its scope. A nonempty scope cannot
be reported empty or reused merely because a close waiter received an error.
Repeated close retries settlement without admitting new input.

An ordinary plugin over the native Process PTY contract. The provider admits at
most 256 scopes and 256 retained terminals. Aggregate reservations are 256 MiB
for screens, 64 MiB for snapshots, and 64 MiB for follower queues. Screens reserve
64 bytes per cell across normal/alternate visible grids and 1,000 scrollback
rows, plus 64 KiB overhead. Resize admits a complete replacement reservation
before changing native size or parser storage. Snapshots reserve 160 bytes per
visible cell plus 16 KiB before serialization, capped at 16 MiB.

Each follower retains at most 2 MiB of live output plus its admitted snapshot.
An operation observes retirement and selects its terminal under one scope
lock. A phase query returns only the requested lifecycle state. It does
not copy the terminal status list or acquire a controller.
The generation admits at most 32 followers; detached shells need no follower
reservation. Follower reclamation follows the [family lease contract](../README.md).
Pages coalesce consecutive ready native chunks into at most 64 KiB of UTF-8
bytes. Interactive echoes never wait for a timer. A subscription receiving
a partial bulk page (at least 2 KiB) can collect more data for up to one
millisecond before publishing the page. A full page, reset or exit releases
the batch immediately. The UTF-8 filter borrows ordinary text directly and
discards application strings except for candidates for the [OSC
allowlist](../README.md). Only the latest terminal appearance is retained.
A changed appearance wakes waiting readers even without printable bytes.
Each reader gets the complete appearance on change, reset or stream restart.
An ordinary output page neither clones nor encodes it. Server-side `vt100`
screen emulation catches up lazily from a bounded 2 MiB unparsed queue before
snapshot serialization or resize so active live output streams do not pay eager
double-emulation under the state lock. Finite reads wait at most
200 ms. Each read tests readiness and collects a ready page under the same
terminal lock. The lock excludes other readers while a page can return
immediately. Reads that must yield or wait hold the only extra reference
to the attachment's reader token until completion or cancellation. Only a
reader holding the terminal lock can take that reference. Short fragments
can coalesce for up to two scheduler yields. A subscription keeps a weak reference
to its original scope and owns the two identifiers. Each demanded page resolves
the live terminal and borrows those identifiers. Closing a terminal, detaching
the follower or retiring the scope makes subsequent reads unavailable. Overflow
starts a new snapshot stream epoch. Neither transcript acknowledgements nor a
browser's claimed controller state participates in this data path.

There is at most one admitted native input per terminal and 32 retained receipts.
A new sequence appends a pending receipt. Only the newest receipt can be
pending. It owns the write slot through native settlement, even after detach
or cancellation of the waiter. The write task publishes its result there and
wakes a close waiter after the reader stops. Settling a write alone never
wakes output readers. Losing the task leaves an unknown
receipt. Only retries and receipt queries search the retained history. A
retry under the same controller with the same sequence and bytes returns
the retained result. Conflicting bytes fail. Takeover and detach invalidate
old controller epochs. A pending write blocks takeover. An unknown receipt
never re-executes its input. Provider retirement closes every live native handle and
waits for the screen reader to settle before releasing ownership.

Close and close-all share one scope cleanup gate. A repeated close cannot report
success while the first admitted close is still reaping its process. This gate
also orders scope retirement after already admitted close work.
Cleanup retains terminals until native reaping finishes. Cancelling a close
waiter leaves that ownership available to the next close or retirement call.

Create retains a scope-owned task through asynchronous native admission and
publication, independently of its waiter. Resize reserves replacement capacity
before asynchronous native I/O and publishes the new parser size only after ACK.
One pending input or resize excludes another controller effect and takeover.
Detach remains available; the admitted resize still settles and updates the
actual terminal dimensions. New attachments and expired-cursor snapshot renewal
report Capacity until resize settlement; ordinary output pages remain readable.
No synchronous state lock spans native I/O.

A location-bound terminal retains an Execution resource, not a permanent input
view under its creator's grant. Its private bounded output pump continues as part
of the admitted terminal lifetime. Each input or resize acquires a view from the
operation's current lease, requiring the original provider and connection epoch.
Native-only scopes retain their explicit Process path. Approval, Session identity
and caller grant selection remain outside this projection owner.
