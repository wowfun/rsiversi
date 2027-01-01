# rsi-process-local

The public batch, duplex and PTY entry points validate request framing once
before admission. Private platform launchers check their operating-system
requirements. Adapting duplex options to the shared pipe launcher preserves
the validated program, environment and bounds.

The local provider spawns each process as the leader of a new Unix process
group, drains stdout and stderr concurrently into exact-capacity byte tails,
and reaps the direct child. A leader that exits while
descendants remain causes the provider to close the group before publishing a
terminal outcome. Opaque plan resources are released at settlement before
publishing that outcome; retained output handles keep capture ownership, not an
already-settled native plan. Tail reads copy only the requested suffix through
at most two contiguous slices. `terminate` is idempotent and sends TERM to the managed
group, waits the caller-supplied grace, then sends KILL if the group is still
live. Provider retirement closes admission, waits for every in-flight spawn to
publish into provider ownership, starts termination for every live group, and
waits for complete group settlement under a finite provider bound.
Retirement joins every admitted child before returning the
first resource-settlement failure in PID order. An output error or nonzero exit
does not imply a failed resource receipt; failures of already retired children
are not latched into later shutdowns.
If that bound expires, provider retirement reports the timeout while its
detached cleanup task retains the sole service and child ownership through
TERM, delayed KILL, pipe-task joins, direct-child reaping. The timeout is
therefore an honest lifecycle failure, not permission to abandon the managed
group.
Registry retirement, liveness probes, and TERM/KILL delivery are
identity-checked: a late completion or timer for an older process never
observes, removes, or signals a newer managed owner if the operating system has
reused the same numeric PID. A permission-denied group probe still means that a
group exists; it is not treated as clean settlement.

Once the direct child is reaped, group disappearance is also finite. A member
that survives TERM, the request grace, KILL, and 10 seconds of post-KILL
observation makes `wait` return `SettlementTimeout`; the provider releases the
active slot only after aborting and joining its pipe tasks. This is an honest
failure, not a claim that the kernel removed an unkillable task.

On Unix and Windows the batch supervisor closes empty stdin immediately.
It delivers nonempty input alongside group settlement and closes the pipe
after writing. Settlement drops any unfinished write before publishing the
outcome. A child may close stdin without consuming all bytes.

Batch stdout and stderr and duplex stderr drain in
bounded chunks independent of how few bytes the caller retains. The spill
sink receives each raw chunk before the in-memory tail discards older bytes.
Each stream reserves its full bound before spawn. A silent stream allocates
no storage for bytes. Storage grows with output up to the reserved bound.
Once full, the ring reuses that allocation, including when a single chunk
replaces the entire tail. The total byte offset and bound determine the
retained range even after a wrap.

Windows pipe execution requires an explicit native executable. Batch-file paths
are refused; callers must explicitly select `cmd.exe` to execute a batch script.
It starts the executable suspended, assigns an
unnamed non-inheritable Job Object before any user code can run, then resumes its
returned primary thread directly, without a system-thread snapshot. Pipe I/O
uses the Tokio I/O driver and direct-child waiting uses Windows wait registration;
neither occupies a Tokio blocking worker. The Job forbids breakaway and uses kill-on-close.
Termination forcibly closes the whole Job; Windows advertises no Unix TERM or
console-control delivery. Direct-child reaping, zero active Job members and pipe
joins precede settlement. An empty Job needs no further polling or timer.
If descendants survive their leader, the provider terminates the Job and waits
for zero active members before publishing its outcome. Startup and retirement retain
the same active/capture admission budgets; failures are not cleanup receipts.
Windows pipes accept either an explicit unconfined plan or a Windows ACL plan
with its retained primary token. The exact token is borrowed for native creation;
Process retains the Sandbox owner through Job settlement. ConPTY remains
unconfined. ConPTY shares the active
process and capture budgets, bounds output buffering and input admission, and
limits each input write to 500 ms. Cleanup drains console output while closing
ConPTY, joins I/O and reaps the client and its Job before releasing admission.
The two-second output delivery grace is not a deadline for the synchronous native
console-close call. If Windows does not finish closing it, the provider retains
ownership and admission; shutdown reports its timeout instead of claiming cleanup.
As with Windows pipe execution, termination kills the Job immediately; the
Unix TERM-to-KILL grace does not apply to ConPTY.
Other non-Unix targets compile but reject spawn as unsupported. The
provider does not claim to contain a descendant that deliberately leaves the
managed process group; restricted Bubblewrap execution provides the stronger
PID-namespace boundary when native behavior tests establish it. The same
boundary distinction applies to abrupt host death: Bubblewrap plans use
`--die-with-parent` and a PID namespace, while an unconfined process group has
no process-external supervisor and therefore no crash-containment guarantee.

`capture_output` optionally requires the shared Spill provider and supplies its
generation-scoped sink for all nonempty streams of batch calls without an
explicit sink. On Unix and Windows, an empty stream never opens a capture.
For [conditional capture](../core/README.md), the unwritten prefix already
resides in the tail. The first overflowing chunk sends that prefix and the new
bytes in order, before the ring wraps. No second buffer is reserved. Settled
tails keep only the published reference and release the sink and writer.
Queue pressure, disk errors and
stream overflow abandon only the complete capture; command outcomes and tails
remain available. After successful pipe settlement, publication waits at most
250 ms independently of pipe-drain grace. Failed settlement abandons both captures.
Spill owns the worker, storage lease, free-space floor and cleanup; its dependency
lifetime outlasts admitted Process work. Protocol duplex and PTY output do not
enter best-effort Spill capture.

The same provider also publishes the sibling duplex capability. Both spawn paths
use the same validated confined-plan admission, process registry, capture budget,
identity-fenced TERM/KILL and reaping mechanics. On Unix and Windows, duplex
stdout charges the queue for unread bytes. The reader may observe child exit
and EOF before consuming output that fits below the byte limit. Filling the
queue backpressures the pipe until the consumer makes room. A silent child
does not allocate the queue's full storage. The explicit stdin port serializes
one write and closes on termination or direct-child exit. Unix and Windows use
the same input owner: one bounded command retains admission through its write,
releases it before acknowledgement, and waits through pipe backpressure
until completion or process cancellation. Its task, not the RPC waiter, owns any
accepted input. Closing stdin flushes accepted bytes and drops the pipe before
acknowledgement. Writes report the pipe adapter's accepted prefix; they do not
establish that the subprocess consumed it.
The stdout task publishes
its own EOF or error promptly, independently of child and stderr settlement.
Task cancellation or panic publishes a stream error after buffered bytes;
whole-process failures remain observable through `wait`. The reaper retains
capture ownership through pipe settlement. Protocol streams do not enter the
best-effort completed-output cache.

Linux PTY masters use nonblocking I/O. A single input write waits at most 500 ms
for writable capacity and returns the exact accepted prefix, or an error without
leaving a native write running. Cancellation likewise leaves no deferred write.
This deadline does not terminate the shell; the terminal owner records an uncertain
receipt on error and requires explicit takeover before further input.
The master has one nonblocking descriptor for read and write readiness. The
supervisor drains available output into the bounded queue while waiting for
the blocking child waiter and group cleanup. It sleeps until readiness or
cancellation and retirement interrupts a full queue as well as an idle read.
After reaping, input settlement allows at least the native write deadline,
independently of a shorter termination grace. Later drain failures preserve the
first settlement error. Capture reservation covers retained output and its active
read buffer. Borrowed input bytes remain charged to their caller.

Pipe drain settlement retains each join result independently. A grace deadline
aborts and joins only unfinished drains; concurrent clean completion remains
success, while cancellation, panic and I/O failure remain observable. A joined
stdout is never polled again while waiting for stderr.

The duplex supervisor publishes its separate resource-settlement receipt only
after reaping/group observation and all pipe-task joins. An intentional stdout
cancellation can leave `wait` as an output error while `wait_settlement` confirms
resource cleanup. Group-settlement and native-wait errors remain errors in both.
An interrupted duplex supervisor transfers its child, pipe joins and capture
ownership to a recovery task that terminates and reaps the group. `wait` then
reports the supervisor failure; `wait_settlement` reports the actual recovery
receipt. If recovery itself is interrupted, waiters receive a failed receipt,
new process admission is fenced, and the registry retains the unsettled plan
and active reservation. Runtime destruction cannot establish native cleanup.
If a still-running supervisor subsequently supplies an actual settlement receipt,
it replaces the provisional interruption receipt and releases reaped ownership;
the generation remains fenced against new admission.
For PTY output, an acknowledged reader error changes the outcome but confirms that
the reader released its I/O resources and capture reservation pin. A missing acknowledgement or drain timeout
also fails settlement, preserving any earlier settlement error.

Windows ConPTY fixtures use PowerShell's native console readers with direct .NET
file receipts. Receipt creation and descendant startup must not depend on optional
PowerShell module discovery in the deliberately minimal child environment.
PowerShell fixture cases share asynchronous admission so cold shell startups do
not compete with unrelated cases for their readiness budget. Case-owned input,
backpressure, cancellation and descendant checks retain their concurrency.

On Linux a piped launch applies any directory descriptors retained by the
Sandbox owner before spawn. Only the forked child makes those descriptors
inheritable. Ordinary single-root plans retain no additional descriptors.
