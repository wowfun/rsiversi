# rsi-pty-protocol

Terminal status includes the Sandbox mode actually used to create the process;
consumers must not infer it from an Agent's settings or the browser's platform.

`Creator::Agent` reserves the `agent` controller within this terminal.
The marker identifies a role and is never a client input credential.
A takeover receipt may indicate `can_hand_back` while that seat is live.
Session authorization can narrow the hint. The [transfer rules](../README.md)
are checked again on the operation itself.

Typed live terminal scope, bounded operation and attachment contracts. Scope
possession is trusted in-process authority. Product adapters authenticate and
narrow Session targets before using it. No type here is a durable Session record.
An owner can read one terminal's phase in process without enumerating a
scope or attaching a follower. An exited terminal still has a phase until
removed. A missing ID yields no phase. A retired scope is unavailable.
Remote terminal and attachment identifiers use 1–64 ASCII letters, digits,
hyphens or underscores. Adapters check borrowed identifiers on receipt.

Read cursors count UTF-8 bytes in one attachment stream epoch. The receiver
checks each page's byte extent and matches the terminal, attachment and
starting cursor. A reset starts at zero in a strictly newer epoch. The optional
`wait_for_output` flag makes an idle read wait for data, changed metadata,
a reset or exit.
A scope output stream takes the admitted read coordinates once. Each successful
page supplies the next epoch and cursor. Subsequent reads wait for a change
and the last empty page after exit ends the stream. Between pages, the stream
owns neither the live scope nor an attachment read permit.

Render each page at its `terminal.size`. A page never combines output from
different grids. A size change can arrive without text, at the same cursor
and epoch. A stream resumed at a nonzero cursor also reports the grid even
if it has no pending text. A resize does not clear scrollback or require
replacing the renderer. New attachments start with a snapshot of the current
Host viewport, without another attachment's scrollback.

An output page may carry an `appearance` snapshot of the terminal's
[OSC overrides](../README.md). The snapshot replaces all earlier overrides.
Indexed colors are a map from byte indices to RGB triples. Missing foreground,
background, cursor and title overrides revert to client defaults. A missing
snapshot leaves overrides unchanged. A metadata-only page advances no text
bytes.

Snapshot pages precede live output. Epoch changes reset the cursor and presentation.
Stale or expired output cursors require a fresh snapshot. Input epochs are independent
controller authority. An input sequence is submitted at most once and its
bounded receipt distinguishes accepted bytes, pending work and an unknown result.
`PtyError::OutcomeUnknown` preserves a lost effect acknowledgement or worker result,
including creation and resize. Refresh live state or the original input receipt
before deciding whether to submit another operation; the error never authorizes replay.

The local scope exposes an infallible, non-I/O emptiness snapshot, including
in-flight creations and terminals still owned for cleanup. Product owners use it
after the last admitted operation to release empty scopes, including after a
failed or cancelled close. It does not reserve the scope against concurrent creation.

Native embeddings create from their explicit native plan. Location-aware products
use `create_execution` with the opaque prepared plan. `execute_with` supplies the
current caller's exact lease for input and resize; the resource checks that it
belongs to the original provider before native I/O. Scope possession remains the
trusted authority for bounded projection, attachment and cleanup operations, so
products must admit those operations before dispatch, including while offline.
The process-local scope owner can relinquish an exact attachment at the end
of its owner lifetime. The wire detach operation still requires its controller
epoch. Releasing a reader leaves the current writer alone.
