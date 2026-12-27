# rsi-host-control

The product management protocol carries explicit reload and configuration-watch
leases over the authenticated native `manage` sibling stream. It is separate
from the frozen Lifecycle v1 stop/status protocol. Every request carries the
active Host epoch and generated interface descriptor. Frames use a big-endian
32-bit byte length followed by strict JSON, bounded to 256 KiB before allocation.
One outgoing frame owns its length prefix and payload together. The encoder
enforces the limit as it writes and hands the complete frame to the stream
once. There is no shared byte pool or preflight pass for this private reply.

Before Host stop, restart or a core update, the initiating CLI can ask
`host/active-work-summary/1` for counts of resident open turns and active jobs.
This is one observation of the same published daemon epoch. It uses the live
kernel and job registry without Store reads, watches, new leases or persisted
results. Counts can overlap. No work identities or content cross this channel.
The advisory reply neither locks admission nor changes Lifecycle v1 stop
authority. A missing or incompatible observer cannot block an authorized stop.

A watch request acknowledges one observation lease and then retains it until
EOF, unexpected input or Host shutdown. It neither changes the Profile nor
authorizes source compilation. Multiple clients share the existing Profile and
native-addon observation policy; only the last lease disables automatic work.
Reload returns the actual bounded convergence outcome. Disconnecting a reload
waiter does not cancel an already admitted update.
`partial` reports retained successful leaves and an incomplete desired graph;
clients must not present it as fully applied or rolled back.

Source-build requests carry an explicitly trusted, frozen recipe and the caller's
scrubbed environment. They own a connection lease, separate from configuration
observation. Identical recipes share one build loop; overlapping output directories
are refused. The last disconnect cancels and joins the managed process tree.
The initial and subsequent replies report building, publication or categorical
failure. Output and environment values never enter these diagnostics.

Only a `parity-counters` build admits `parity_counters_snapshot` on the
authenticated management stream. It requires the matching Host epoch and
the `rsi.host.parity-counters` version 1 descriptor. The request carries one
boolean `reset`. The reply carries the process ID and the eight process
[counters](../../rsi-counters/README.md) in fixture order. Management framing
and this observation are excluded. The operation has no watch or build lease
and creates no files. Ordinary builds reject the command during decoding.
