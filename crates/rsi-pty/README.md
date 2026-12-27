# rsi-pty

This family owns live terminal scopes, bounded ANSI/VT100 projection, attachment
streams and explicit controller transfer. The Process family owns native PTY
allocation, I/O, resize and reaping; Sandbox owns the confined plan. Session
identity, authorization and workspace binding belong to the standard product.

Each scope admits at most eight terminals. Dimensions are 1..=500 columns and
1..=200 rows, with at most 1,000 scrollback rows. Screen and snapshot reservations
are admitted before allocation against aggregate byte bounds. Screen admission
uses each terminal's maximum observed rows and columns until retirement, because
vt100 retains old-width scrollback and row capacity after shrinking a window. Each attachment
has a bounded 2 MiB output queue; input is at most 64 KiB. The stream is separate
from transcript acknowledgement. Slow followers must reconnect to a fresh
bounded snapshot; they cannot grow retained output indefinitely.

Before either Rust's parser or the browser sees output, one incremental UTF-8
and control-sequence filter withholds incomplete sequences, caps each at 8 KiB,
and discards oversized sequences through their terminator. No OSC, DCS, APC,
PM or SOS string reaches either parser. The filter accepts only these complete
OSC commands into a terminal's transient appearance.

- `0` and `2` set a plain title of at most 120 Unicode scalars without
  controls. An empty title clears it. Manual names take precedence.
- `4` sets index and color pairs (indices 0–255). `104` resets the specified
  indices, or all indices when empty. Colors use X11 hash notation or
  equal-width `rgb:r/g/b` channels of one through four hex digits.
- `10`, `11` and `12` set foreground, background and cursor respectively.
  Additional color arguments apply in that order through the cursor.
  `110`, `111` and `112` restore the corresponding defaults.

A malformed command, invalid UTF-8, query, hyperlink or clipboard payload
has no effect. No command generates a response. UTF-8 continuation bytes
are distinct from C1 controls. An unterminated control string suppresses
subsequent output until its terminator or CAN/SUB cancellation.
Screen reconstruction covers the supported
ANSI/VT100 visible screen and input modes, not arbitrary xterm application state.

Only a trusted Local opener chooses an Agent origin. Its reserved attachment
is held by the original executor. Manual controllers cannot adopt that
identity. `HandBack` takes the current human controller's attachment and
epoch. The PTY returns control only to the original attached Agent, while
running and free of pending input and resize. Both transfers advance the
epoch and restart input sequencing. Losing the Agent seat is permanent.

The creator controls input; additional attachments begin read-only. Explicit
takeover increments a controller epoch. Stale writes, resize and detach cannot
affect a newer controller. Serialized input uses sequence identities and bounded
receipts reporting accepted bytes, never command completion. An unknown receipt
must not be blindly replayed. Detach releases follower queues and snapshots even
while an admitted native write is pending. That write retains its old-epoch
receipt and admission until settlement; takeover remains blocked until then.
Request controller and stream epochs, and input sequences, are positive.
Input `Capacity` refusals, including contention with resize, consume no sequence,
retain no receipt and perform no native write. That exact refusal permits another
attempt with the same epoch, sequence and bytes; an unknown receipt does not.

Explicit close/close-all and scope or provider retirement terminate and reap
PTYs. Pane closure and follower disconnect only detach. The standard product
retains a scope across Kernel residency changes and retires it with its Session
service generation. Process restart leaves old terminal IDs unavailable.

Create and attach reclaim followers only when attachment, queue or snapshot
capacity is exhausted. Per-terminal exhaustion scans only that terminal; shared
queue or snapshot exhaustion may scan the bounded generation. Followers that
have not read output for 60 seconds are eligible when no read is in progress.
An attached observer waiting for new output remains active. Disconnecting
releases its read permit. Reclamation releases the snapshot,
queue and controller authority without killing the shell or discarding pending
input receipts. A suspended client may need to reattach and explicitly take control.

Input requests carry exact byte arrays, rather than UTF-8 strings, because
a successful native write can stop within a multibyte character. A receipt
reports only the accepted byte prefix. No shell completion is inferred.

Creation reserves capacity under short registry locks, then spawns outside those
locks. In-flight creations count toward capacity; retirement fences new creations
and waits for admitted spawns before reaping every resulting child.

Each attachment owns its snapshot. On queue overflow only the affected
reader needs a new stream epoch. Renewal reuses the existing reservation,
acquires any additional space before changing the stream, and releases the
old text before serialization. A refused reservation leaves the cursor and
retained output intact. Resize publishes dimensions in output order without
replacing snapshots or resetting live readers. A new attachment starts from
the current bounded Host screen.

Creation requires an entered Tokio runtime. The provider checks this before
reserving a screen or starting the native child and reports unavailable otherwise.

The provider generation's 64 MiB follower queue reservation admits at most 32 attachments
at 2 MiB each, independently of the per-terminal and per-scope limits. Admission
returns Capacity when any of these bounds is exhausted.
Detached shells still count toward the independent 256-terminal generation bound.
Closing a group terminates every member before awaiting their reaping concurrently.
