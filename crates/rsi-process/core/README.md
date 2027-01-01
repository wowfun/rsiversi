# rsi-process

Observers may subscribe to changes of a captured stream before sampling its
retained bytes. Native and SSH captures publish changes after appending bytes.
Execution-bound reads and subscriptions use the same pinned provider. A
slow observer can coalesce notifications and read the current bounded tail.

`ProcessOutput::peek_tail` copies only the requested newest raw bytes, within
1..=32 KiB, under the capture lock. It preserves whole-stream offsets and the
best-effort completed-output identity without waiting or changing process state.

The Process contract accepts an already confined invocation plus explicit
stdin bytes, a complete child environment, per-stream capture reservations,
and termination grace. Spawn either fails before publishing a process identity
or returns one `ManagedProcess` that owns its process-group lifecycle and two
raw byte readers.

A native program kept for later launches must have a bounded, absolute,
NUL-free invocation path. This check does not resolve files or rewrite
the invocation. The confined executable, working directory, and argv are revalidated at this
boundary against process-API NUL restrictions and the shared 4,096-item and
1 MiB sandbox-plan ceilings, including platform-native encoded path and
argument bytes. The complete environment accepts platform-native names and values, but names
must be nonempty, unique, and contain neither `=` nor NUL; values must not
contain NUL. These process-API invariants are rejected by the platform-neutral
request contract before any provider admission.
Each environment has one name identity rule. Windows uses the process API's
ordinal case-insensitive comparison, including native Unicode names. POSIX
names remain case-sensitive. Strictly increasing POSIX names prove uniqueness
without an auxiliary set. Other orders retain the same duplicate check. Pipe, duplex and PTY requests share this rule.
Process checks borrowed name and value pairs before native conversion and at
spawn admission. The same pass measures the encoded bytes, including two
framing bytes per entry, for callers with an aggregate command limit.
For a native environment, validation also supplies the retained size of
the names and values alone, excluding that launch framing.

This is a trusted in-process Local capability. A `ConfinedProcess` is a typed
plan, not an unforgeable authorization token: its holder must forward the exact
Sandbox-produced plan. Process validates spawn framing, not the authenticity of
the issuer or the truth of a caller-supplied enforcement stamp. Untrusted callers
must enter through the policy-owning product boundary, not receive Process.

Preparation through a local Execution adapter preserves Sandbox failures as
`ProcessError::Sandbox`, including the requested unsupported mode and the
planner's diagnostic. Sandbox capacity remains `ProcessError::Capacity` so
admission can retain its existing scheduling semantics. These preparation
failures precede spawn and do not imply a child or an unknown effect.

Readers use monotonically increasing whole-stream offsets. Each stream retains
only its requested tail: a read older than the retained window is marked
lossy and begins at the oldest retained byte. Reads preserve arbitrary bytes;
UTF-8 decoding and split-sequence handling belong to consumers. Process
outcomes contain only exit code or signal. Callers own timeout and cancellation
classification.

`OutputTail` owns the raw byte ring and offset arithmetic for Local and SSH.
It grows only as bytes arrive, up to the admitted window. A forward gap
discards the old prefix. An overlap or offset overflow leaves the current
window unchanged. Reads copy just the requested suffix in at most two spans.
The provider owns synchronization, stream errors and optional Spill publication.

One provider generation admits at most 256 active managed groups, at most 4 MiB
per stream, at most 1 MiB of aggregate environment names and values per
request, and at most 64 MiB of aggregate capture reservation. Capacity is
checked before a process identity is published. An outcome is terminal only
after stdin delivery, the direct child, captured pipes, and every process still
in the managed group have settled. After the direct child is reaped, a group
that survives TERM, the caller's TERM-to-KILL grace, KILL, and a fixed bounded
post-KILL observation returns `SettlementTimeout` instead of a false terminal
outcome. That failure releases active-process admission; it does not claim that
an unkillable host task was contained. Capture remains reserved while the
owning `ManagedProcess` and its readable tail are retained, even after
settlement or failure.

Batch requests can supply a scope-bound [Spill sink](../../rsi-spill/core/README.md)
for all nonempty streams or just those the caller cannot reproduce inline.
In the latter case the caller supplies a pure test of one complete retained
stream. Process forwards the original bytes before the first tail truncation,
or at EOF if the complete stream fails that test. A completed reference is
available only after the stream closes. Its absence says nothing about the
number of bytes produced.
Process owns no cache paths, Session scope, retention policy or read authority.

`DuplexProcess` is a separate Local contract for ongoing byte protocols. Its
request has no batch stdin. It retains a bounded lossless stdout queue, a bounded
stderr tail and explicit persistent stdin. Reads consume stdout once in order;
queue saturation backpressures the child instead of dropping bytes. Each read or
write is at most 64 KiB; overlapping reads/writes on the same stream reject as
capacity rather than creating unbounded waiters. An admitted write waits through
pipe backpressure without a provider-imposed deadline; the protocol owner may
terminate the process when its own operation expires. Acknowledgement releases
write admission before waking the caller, so sequential writes do not compete.
A write reports actual bytes accepted and must not be blindly replayed after
cancellation. Dropping its waiter does not cancel the provider-owned write or
release its admission early. Closing stdin is
explicit. Dropping the final managed duplex handle starts termination; clones
share one handle lifetime, while retained byte ports remain readable through
settlement without keeping the child alive. JSON framing and RPC identity belong to the consumer.

Providers exposing a complete received frame via `DuplexRead` consume the
remaining owned bytes or copy just the requested prefix. A frame carrying
EOF publishes it only as the final suffix is delivered.

For line protocols, `DuplexLines` consumes one LF-delimited byte slice at a
time. A complete line borrows the current input. Split lines alone require
storage, bounded before each copy by the caller's limit excluding LF.
Scratch up to one duplex chunk is reusable. Larger completed allocations
are released unless the same input already begins another split record. Consumers own CR handling, record validation and
incomplete EOF policy.

Duplex stdout EOF means that the pipe closed and its buffered bytes have been
delivered; the child and stderr may still be alive. Stream failure follows any
already buffered bytes and never becomes successful EOF. Whole-process `wait`
independently reports reaping, stderr and drain failures. A stdout half-close
does not itself terminate a generic child or release process admission.

Duplex and batch processes share the same provider's 256-process and 64 MiB
capture admission. Output capacity remains reserved while handles/readers retain
it. Termination and provider retirement unblock protocol pipes, terminate the
managed group and reap the direct child. A pipe that cannot drain within the
explicit grace reports an error, never lossless EOF. The same Unix process-group,
descendant-escape and host-crash limitations apply to both contracts.

PTY intent is explicit, typed and process-local. Ordinary pipe execution rejects
PTY plans. The Linux local PTY path consumes the
[restricted Sandbox PTY plan](../../rsi-sandbox/README.md).
portable-pty establishes setsid and TIOCSCTTY before executing that wrapper.
Windows accepts an explicit unconfined PTY plan through ConPTY. This is a
separate supported enforcement stamp, never a fallback for a restricted plan.
Process owns native I/O, resize, termination and reaping; live terminal state
belongs to [PTY](../../rsi-pty/README.md).

PTY request validation checks framing and the supported enforcement stamp, not
the authenticity of an arbitrary Rust-constructed plan. The trusted consumer
must obtain the exact plan from Sandbox; neither a stamp nor an opaque plan owner
constitutes proof of confinement.

Duplex `wait_settlement` separately confirms direct-child reaping, managed-group
disappearance and pipe-task joins. It does not claim lossless stdout EOF. Protocol
owners use it after intentional termination; they must still propagate settlement
failure. `wait` retains its stronger output-completeness result and may report a
drain error even when resource settlement succeeded. Neither operation fabricates
success for a surviving group or an OS wait failure.

Process, Duplex and PTY admission are asynchronous. A provider must retain each
accepted start through publication or cleanup even if the awaiting caller is
cancelled. A returned error must distinguish refusal before execution from an
unknown effect outcome. PTY resize is asynchronous and acknowledges the target
size before an upper-layer screen publishes it. The local provider completes
its native spawn/resize admission without yielding; its registry retains the
child independently of the returned handle.

`OutcomeUnknown` means dispatch may have started but its effect or settlement
cannot be established. It is distinct from rejection before dispatch and from
a known nonzero exit. Callers preserve this category and never replay the
request automatically, including after cancellation or a lost acknowledgement.

Batch, duplex and PTY requests each carry a single prepared plan. For native
providers `NativeLaunch` pairs the exact Sandbox `ConfinedProcess` with its
complete child environment. Location-aware execution owns both in its opaque
plan. A request has no second environment field. `try_map_process` moves the
plan into the provider representation without copying stdin or environment
or changing bounds.
Native validation runs after the owning execution lease has checked its plan.
