# rsi-service-host

Startup provenance may identify a validated installation id and canonical prefix.
The process publishing owner metadata resolves its own
[installation origin](../installation/README.md#installation-authority)
on first use and retains the result for its lifetime. A detached child
derives this independently of its launcher.
Two installations can share all three homes and a build. Lifecycle consumers
distinguish them by the admitted installation identity. They preserve older metadata
without provenance and require explicit consent before assuming its origin.
Reusable graceful-stop coordination fences the process start token, never silently
escalates to force, and reports PID and operating-system recovery guidance.

Linux Host processes and their Desktop clients can release cold startup
memory once, at the application's first idle transition. The shared operation
trims glibc's free arenas and releases read-only pages still backed by the
running executable. A newly installed file can still be dirty in the kernel's
page cache. The process must have no private copy, including swapped pages.
Eligible mappings must be private and precede all writable and RELRO segments
in the running ELF image. Incomplete or unreadable mapping evidence leaves
pages alone. Each application owns the trigger. Releasing memory never
installs a sampler or changes listener ownership.

This package owns the upper local API publication, HTTP diagnostics, Meta
ownership/lifecycle plugin factories, and approval/question brokers for the
standard product. It depends downward on
[`rsi-service-lifecycle`](../service-lifecycle/README.md) — the sole
authoritative owner of `owner.json` schema 4, `HostOwnerLease` /
`HostStartupLease`, local endpoint naming, stale-endpoint cleanup, and the
typed Lifecycle v1 control protocol — and re-exports those lifecycle types so
product callers retain one import surface while offline maintenance tools avoid
linking HTTP or Host composition. One HostOwnerLease exclusively protects configuration, data and
state homes for embedded and daemon execution. Each home retains its own
`session-host/owner.lock`; changing only one home cannot open another writer for
the shared home. Acquisition orders canonical directory identities and releases
every partial acquisition on failure. Startup coordination uses distinct
`startup.lock` files under the same three authorities. A failed directory preparation
leaves subsequent homes untouched. The child acquires its own
owner leases before provider activation; no inherited standard stream acts as
an ownership capability. Linux and Windows provide resident daemon endpoints.

The identity codec's schema-2 corpus is bound by `persistence-contract.json` and
checked by the `persistence` library tests for structural shape and exact bytes.
It contains a synthetic endpoint identity; no device credential belongs here.
Native identity checks fence process generations; foreground embedded ownership
remains available to library embedders.
Home lease retirement explicitly unlocks before closing its file, so an unrelated
child paused between fork and exec cannot extend the parent's ownership through
an inherited close-on-exec descriptor.
The local-stream API compiles on Unix and Windows; resident product daemon
admission remains restricted to Linux and Windows.
The owner lease binds the canonical config, data and state roots used
for acquisition, in that order even when two refer to the same directory.
The Lifecycle identity and Spill partition share that binding. Discovery
uses the reader's current selection. Publication checks the selected roots
against the lease before writing, including before the first publication.
Moving an alias cannot transfer the lease to a new set of homes. The launcher
can test availability under startup coordination without issuing an identity.
On an accepted
Profile revision change, the supervisor updates only the revision in the live
record and releases the Profile read guard before publishing. The file is a
discovery record for other processes. Its contents do not select the running
daemon's identity. A reload reply reports convergence independently of this
asynchronous publication. Retirement checks the current file's Host epoch before
removal.

Windows ownership creates a TokenUser-owned protected private directory
through Native Files. The singly linked owner or startup lock also keeps
the directory nonempty. Both the lock and directory exclude delete sharing
through cleanup. Neither acquisition nor metadata publication needs a separate
guard file. A missing lock is created private. An existing lock can have
its DACL repaired only for the same owner.
Contention refuses another owner; compatible clients attach to its endpoint.
Deleting its lock is never a recovery action. Published metadata records the
canonical config/data/state authority set. A reader selecting a different set
cannot attach to or stop the owner merely by reusing its state home.
Embedded metadata publication flushes its staged file before replacement and
synchronizes the pinned private directory through Native Files on Windows.
It does not use a plain file open for a Windows directory or ignore flush errors.

Linux lifecycle checks compare the process start token after the kernel's
parenthesized command name. The name can contain arbitrary bytes, including
closing parentheses. Only the fields after it affect generation checks.
An exited, unreaped zombie is no longer a live owner. A foreground owner's caller may reap it only after
`host stop` returns; retaining `/proc` metadata is not evidence that the service
is still running. A process disappearing while `/proc` is being read is also
an exited owner; other read failures remain errors. Signals still use a pidfd
and recheck the exact start token.

`ServiceOwnerFactory` publishes the actual lease and fresh HostGeneration before
durable providers activate. Process startup can inject its preacquired lease
and epoch; standalone compositions acquire explicit paths during activation.
Construction and Profile preview perform neither acquisition nor identity
generation. The owning Scope retains the lease through cleanup.

`ServiceIdentityFactory` depends on that owner and Storage. It publishes
EndpointIdentity from the typed global in schema-2 Storage domain
`rsi.service.identity`, with one slot and at most 128 encoded bytes. A new identity is durable before publication.
Initialization closes its temporary Domain before returning either an endpoint or
an error, so publication does not retain its storage slot.
Malformed or conflicting records are rejected without replacement. The lease
serializes initialization and pins its first backend and endpoint for this
process. Initialization has an independent task owner and plugin cleanup drains
it, including when the activation waiter disappears. EndpointId survives restarts;
HostEpoch is generated for each running owner and is not stored in that record.

`LocalApiFactory` publishes an owner-only Unix socket or authenticated Windows pipe for the
[shared API HTTP codec](../../rsi-api/http/README.md). It requires the owner lease,
API dispatcher and connection description. Startup supplies a validated launch
key, from which it derives the opaque LocalCompatibilityKey. This key is neither
authentication nor a whole-build compatibility test. Native peer credentials
supply authentication.
The listener capability exposes its socket, diagnostics and stop result without
shutdown authority. Cancelling a stop waiter does not stop serving.

The listener retains its lease, stages the socket and hard-links the verified
inode into place. A live socket cannot be replaced; stale removal requires a
failed liveness probe and unchanged device/inode.
The probe is nonblocking: a full connection backlog still means a live owner.
A socket that disappears during stale cleanup needs no removal; a replacement
with a different identity is preserved and rejected.
Socket mode is 0600. The [lifecycle owner](../service-lifecycle/README.md)
checks the private runtime directory at bind. Cleanup rechecks the published inode and preserves
a replacement. At most 128 connection tasks remain live; completed tasks are
joined during ordinary serving. Meta cleanup cancels transport waiters, drains
or aborts their tasks within one minute, and removes the socket. The API registry
independently drains admitted mutations.

Domain endpoints register their own DTOs and limits. The listener contains no
Session operation switch, draft table or composition pin. The
[API contract](../../rsi-api/README.md) owns admission and mutation supervision;
[native UDS client](../../rsi-api/uds-client/README.md) shares the same negotiated
connection and finite/binary/SSE decoders as the other transports.
Readiness completes the bounded description and operation-catalog exchanges,
without creating or attaching a Session.

Transport epoch checks precede negotiation;
owning APIs then compare generated protocol descriptors for the operations a
client consumes. Independently built executables can attach when their required
interfaces match. An optional Application catalog does not define home ownership.
Accepted Service source revisions are republished after Profile convergence
without changing the home authority, process epoch or existing attachment identity.

The persistent lease, strict owner metadata and detached log live below
`<state>/session-host/`. A detached launch appends stdout and stderr to
`owner.log`. The Host path owner opens a private regular file with one link
and returns an append handle. A new launch preserves preceding startup and
shutdown diagnostics. An alias must fail before a permission change or write.

Owner metadata schema 4 records the process start identity and mode, launch key,
EndpointId, HostEpoch, daemon endpoint and any admitted installation provenance.
Host readiness requires the selected process and negotiated interfaces.
Readers take one bounded snapshot from the opened no-follow regular file.
Concurrent publication can replace the name while a reader still holds
the preceding snapshot. Readers may observe either complete generation.
Only a lease must still identify the file named in the directory after
acquisition. Unix leases open without following the final component. After
locking, the opened file must be regular, have one link and match the device
and inode of the directory entry. Directory and lock permissions are repaired
only when they differ from 0700 and 0600 respectively. Process identity and
interface checks still apply to each attachment or lifecycle operation.
The reader accepts the diagnostic build field from older owners while they
finish serving. Lifecycle v1 reads its own stable subset across upgrades. Compatibility
checks are separate from structural validation, so a rebuilt lifecycle client
can still stop an older exact process generation. Linux signals open a pidfd
and recheck the recorded process-start token before signaling that descriptor.

Ordinary startup places the socket in the protected state home. If the Unix
socket address cannot contain that path, the Host uses a private directory
under `/tmp` named for the effective user and the state-home digest. Both
locations are independent of the login session. The state home still owns the
lease and owner metadata. Embedders may explicitly supply a different runtime
directory. The published absolute endpoint remains authoritative;
metadata discovery does not require a bindable client runtime directory.

The diagnostic handle combines native socket acceptance, peer identity,
connection capacity, service/task failure and forced-drain counters with the
shared [HTTP diagnostics](../../rsi-api/http/README.md). Each owner maintains its
own monotonic, saturating counters without retaining payloads. A native
failure or HTTP anomaly wakes the reporting owner. Ordinary accepts and
successful requests require no scheduled sampling. The standard daemon
groups failures for up to five seconds from the first signal and flushes
pending counts at listener replacement and shutdown. Each nonempty report
includes the connections accepted since the previous report or the start
of that listener. Omitted anomaly counters are zero.

An admitted request has a 30 second foreground deadline. Both brokers use
a monotonic clock for arbitration and publish the corresponding Unix
`deadline_ms` for display. A hold before expiry clears that deadline for
all clients until answer or cancellation. Repeated holds of a live request
succeed. Answers and holds check the same clock under the pending registry
lock. At or after expiry the approval resolves to Deny and the question
ends unanswered. No draft, hold or deadline is restored after restart.
The original waiting future drives expiry without a polling task or a
timer per subscriber.

The approval and question brokers expose the same identity-only projection to
[Session activity](../session-protocol/README.md). It joins the visible Session
selection to live registry keys in order. Neither payloads nor settled receipts
enter this view. Dropping, cancelling or settling a waiter removes its route with
the request. Each pending entry owns the only sender to that waiter. Settlement
removes the entry and sends the result under the same lock. Even after receipt
eviction and identity reuse, a cancelled waiter can withdraw a request only
while its own sender is still pending.

Each broker admits up to 1,024 subscriptions. Each holds one pending change
and a wake handle. The registry groups tree selections together and orders
single-Session listeners by identity. A change visits the matching single
listeners and checks tree membership against the same ordered selection
used for reads. Stopping the broker signals each nonempty selection once.
A subscription coalesces route changes for its selected Sessions until polled.
Answering an absent request or retrying a receipt leaves the view unchanged
and does not wake its observers. Dropping a subscription releases its routes.

`ApprovalBrokerFactory` owns the standard Host's one waiting approval answerer,
its answerer registration, and the injected Session approval control. It
installs control, response fallback and broker access together in
[one generation](../../rsi-meta/docs/subsystems/supplies-and-capabilities.md#local-and-portable-supplies).
Pending requests are live process state rather than Facts. Every capable client attached
to the same Session may observe them; the first valid answer wins, later answers
observe settlement, and cancellation, Host shutdown, or dropping the waiting
answer future removes the request.
The broker admits at most 1,024 requests and 16 MiB of aggregate encoded request
bytes per Host generation. The broker charges the [admitted request length](../../rsi-approval/protocol/README.md)
on registration and releases that charge on answer, waiter drop, or stop.
This bounds aggregate compact JSON even when several clients share the same
prepared review. Heap usage depends on the in-memory representation.
Settled answers retain a bounded Host-generation receipt: an identical retry
succeeds, a different decision conflicts, and an evicted or cancelled request
is unavailable. Receipts are live transport evidence, not durable approval
Facts, and never recreate a request after Host restart.

The same broker owns one [response fallback](../../rsi-agent/turn-protocol/README.md)
per waiting Session. Only the Host owner can see or answer it. A live claim
and its model effect identify the entire choice. The foreground deadline
applies without holds or settlement receipts. Dropping the waiter or stopping
the broker withdraws the choice. Existing interaction listeners wake on both
publication and withdrawal.

For an [answer with a saved decision](../session-protocol/README.md) the
broker hands the original prepared review to the first successful sender.
Only this delivery carries a one-shot release. The waiting future still
observes cancellation and Host stop while the Session attempts its command.
Completion, command refusal or dropping the Session operation releases the
answer. No registry lock or deadline spans the command, and ordinary answers
need no release. An identical settled receipt never grants another save.

`QuestionBroker` is an ordinary Base plugin scoped to one Host generation. It
admits at most 256 live requests and retains a separate FIFO of 256 settled
answer receipts. Requests and answers follow the
[User Questions contract](../../rsi-user-questions/protocol/README.md).
Pending readers share immutable requests, including the prompt and choices.
Answer matching uses the admitted document. The critical section covers
matching, delivery and receipt publication without re-encoding the answer.
Cancellation, waiter drop, and Host shutdown remove pending questions. Restart
never recreates them. Waiter cleanup removes only its own registration, even
after receipt eviction allows another request to reuse the identity.
Identical answer retries succeed while their receipt is
retained; conflicting answers fail.

Session interaction snapshots, subtree approval routing and immutable message
reads belong to the [Session API](../session-api/README.md). Workspace, Models,
Settings, Output and Media remain independent services. Media publication and
later message acceptance retain their separate failure semantics.

Persisted and selected Unix socket paths must be absolute and accepted by the
host standard library Unix address constructor, including its native length
limit and NUL rejection. Linux address width is not assumed on other Unix hosts.

The independent Lifecycle v1 listener accepts status and graceful-stop requests
for one exact HostEpoch before product API compatibility is considered. It uses
the same native peer-authentication boundary, a 16 KiB length-prefixed JSON frame,
a three-second exchange deadline and at most 32 concurrent connections.
Outbound encoding rejects excess JSON while measuring it, before allocating
the encoded payload or writing the length prefix.
`LifecycleFactory` accepts null config. Activation binds the listener to the
leased Service owner, its HostGeneration and the current native process.
Each reply uses that identity for the listener's lifetime. The discovery file
is client input only. The plugin publishes a read-only stop-request signal to
the process owner. Acknowledging stop precedes cancellation of the
Service lifetime. Client disconnection does not itself request shutdown.
Lifecycle discovery reads a fixed bounded identity projection from `owner.json`:
PID, process start token, HostEpoch, mode, endpoint and canonical home authority.
Owner and Lifecycle readers share the same bounded process-token grammar:
native numeric tokens, or `process-PID` for embedded-only unsupported platforms.
Those fallback tokens do not enable native daemon liveness or signalling.
It ignores product fields and product metadata format revisions. The Lifecycle v1
response contains only this identity and shutdown status; it never embeds the
evolving product metadata schema. Product compatibility is a separate optional
status diagnostic. When a caller needs both, discovery decodes the product
from one publication and projects the stable identity from those same bytes
if the product format is unknown or invalid. A home mismatch or an invalid
lifecycle identity always rejects discovery. Force-stop remains native
process-handle control.
A graceful stop reports whether it stopped a live daemon. A generation
already gone is a no-op. Liveness is checked once before each exchange.
The client still verifies the answering generation and waits for the
observed process to exit after a stop.

`LocalServiceListener` lets a product plugin bind a named sibling stream while
retaining the same owner lease. It validates the native peer before returning a
stream; the plugin owns framing, bounded connection admission and shutdown.
Clients use the recorded owner identity and verify the live native server.

Offline purge holds startup and dual-home owner leases before endpoint cleanup.
The owner accepts only a validated, stopped lifecycle identity bound to the same
home authority. On Unix it probes and removes that record's product/control
sockets, never enumerating the surrounding runtime root. Unknown runtime entries
remain; missing legacy home authority does not authorize external cleanup.

Graceful stop allows the drain timeout plus 15 seconds for native exit, preserving
the CLI shutdown budget. A Host derives its installation origin from its own
executable and the installation record at that prefix when it first needs the
identity. This distinguishes same-build installations sharing homes.
Older owners lacking provenance require confirmation during ordinary uninstall.
