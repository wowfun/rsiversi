# rsi-agent-program

The foreground `run_code` Tool runs TypeScript in a Node process with the
calling Turn's shell-equivalent authority. Both editions use the
[Node runtime](../../rsi-node/core/README.md). A null program runtime config selects automatic
discovery. The program owner shares one lazy probe across Local callers,
retains the successful selection, and retries failures after five seconds.
Dropping an individual waiter does not cancel the shared probe. The owner
joins it on retirement. An explicit executable or shared runtime keeps
activation-time validation. Only Local preparation evaluates discovery.

## Execution

The input contains `code` (up to 64 KiB UTF-8) and `description`. Optional
`timeout_ms` is bounded by the 600-second foreground deadline. Escalation uses
the ordinary Tool `sandbox_permissions` and `justification` fields. Plan mode
denies the coordinator. The executor uses one sealed claim to prepare the
[Sandbox plan](../../rsi-sandbox/README.md) and approve that exact invocation.
Local execution uses the approved executable and complete child environment.
SSH uses the target's configured selector and environment.

[Process](../../rsi-process/README.md) owns launch and reaping. The
[Jobs request](../../rsi-jobs/core/README.md) transfers the reviewed plan
and completion sender to one execution. Its spawn future stays unpolled until
the caller opens the start latch. Cancellation before that point launches
no worker. One publication settles the result, cancellation decision and
bounded stderr tail for all observers. Losing the publisher without settlement
leaves the outcome unknown. Result readers share the same JSON value. The
coordinator reports the Job at the stderr end cursor and releases its control
before transferring the value into the Tool result. Readers asking for actual
diagnostics still receive the retained bytes at whole-stream offsets. The
script, tool definitions, RPC handler and scope belong only to the execution
and its admitted calls.

Node starts with `--max-old-space-size=512`. This limits V8 old space, without imposing a
whole-process memory limit. The VM supplies a scoped REPL for a single Agent. Top-level bindings with
JSON values survive successful invocations while the Agent is resident.
The worker's final value and bindings stay provisional through process and
RPC cleanup. Only successful, uncancelled settlement publishes the bindings
for the next invocation. Late cancellation discards the provisional value
and bindings. Uncertain effects retain their unknown outcome.
The [native prompt registry](../prompt-assembly/README.md) includes the
coordinator's REPL guidance only on Steps that offer it. A concrete read
example requires a Callable read binding on the same Step. Each RPC returns
the [Tool result](../../rsi-tools/protocol/README.md). It separates the
`value`, ordered `content` and `is_error`. For a successful text read, the
numbered lines are in `content[0].text` and the line count is in
`value.total_lines`. Custom prompt owners still receive the syntax in the
Tool declaration.
Top-level `await` works. A top-level `return` is a syntax error. To report
the result of an SDK call, end with the expression `await tools.name(args)`.
The final expression supplies the JSON result. The worker reserves its
original stdout for frames. JavaScript sees the diagnostic stream on
`process.stdout` and `process.stderr`. Native console methods keep Node
formatting and write to that stream. Writes directly to file descriptor 1,
including output inherited by a subprocess, can disrupt the frame protocol.
Non-JSON locals and oversized scope snapshots are discarded independently
of that result.
If restored state cannot fit the next request frame, the call starts fresh.
No worker remains running between calls.
It offers no security isolation. A changed execution authority or workspace,
cancellation, worker failure, or Host restart may drop transient bindings.
The Host never rebuilds them by rerunning earlier scripts. A completed
subcall stays settled even if a later subcall is cancelled. Explicitly
backgrounded and promoted shell jobs can outlive both the program and
its Turn in the authenticated Session scope.

## Nested Tools

The PTC catalog exposes the coordinator to the model. Eligible Local Tools
are callable as `await tools.name(arguments)` in the worker. The exact Step
selection governs both dispatch and schema visibility. Direct model requests
for SDK-only names are unknown. A script cannot grant itself another tool by
changing its bindings. Each accepted subcall passes through ordinary Tool
policy, approval and effect settlement. Each approval belongs to the
Session that owns that request. Recursive coordinators, human interactions
and Portable calls are unavailable. Only the curated program value returns
to model context. Nested Tool provenance remains visible in history.

The Host admits at most 10 outstanding subcalls. Parallel-safe Tools can run
concurrently. Exclusive Tools run alone in submission order. An
invocation receives `floor(timeout_ms × 1,024 / 60,000)` attempts, counted
before dispatch. The default 120-second timeout permits 2,048 attempts.
The runtime takes the executor's [dispatcher](../turn-protocol/README.md)
directly. A definition lookup happens before Job admission. The start frame
writes only the names from that shared catalog. The writer serializes each
shared Tool result directly into its reply frame. Script errors and unknown
effects keep separate paths. A callback panic during lookup prevents admission,
and a panic during a call leaves its outcome unknown.

RPC uses length-prefixed big-endian JSON on the duplex process with a 1 MiB
frame limit. The receiver checks the length before allocating the body.
Each private worker message has one envelope key. The receiver reads
the variant before its payload. Call arguments and the result are Tool
data. The optional bindings object goes back only to the next identically
confined worker. Keep it as one validated JSON fragment without expanding
its members in the Host. Omit a non-object snapshot. A start with a null
snapshot can save new bindings. An absent snapshot disables that work.
One writer reuses its frame buffer from startup through the last reply.
While a reply is blocked, continue consuming requests within the outstanding
call limit. This lets a worker finish a synchronous burst before it starts
reading replies. Keep the partial write alive through each read. Reuse the
buffer only after the exact remaining bytes have been accepted. The result is limited to 256 KiB
of encoded JSON, the stderr tail to 64 KiB and error text to 4 KiB of UTF-8.
The child receives only the admitted script and callable SDK for this Step.

Cancellation closes admission and starts process termination immediately.
The foreground owner joins the process and every admitted callback before
settling. Dropping a waiter cannot repeat or abandon an effect. A callback
panic or uncertain outcome interrupts the coordinator and is never offered as
a recoverable script exception. A normal refusal can be handled in the script.
The Jobs producer retains cleanup through retirement. Its bounded retirement
wait reports failure if a callback does not settle.
