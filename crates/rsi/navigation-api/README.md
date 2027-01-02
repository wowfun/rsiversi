# rsi-navigation-api

A registered group uses its current main directory for all-coordinate ordering.
An exact-coordinate group uses the requested directory. Complete groups carry
their execution coordinates and optional current registration
ID together. A member carries its registration only after explicit enrollment.
One coordinate can have a registered group and a separate unattached group. Clients consume
this mapping instead of deriving registration identities from paths.

Navigation entries and manual-order members carry `blank: true` while the
Session is before its first Turn. Complete membership and exact summaries
include these Sessions so each client can apply its own selection to the list.
Text queries omit them from ordinary and pinned results.

Wire version 9 exposes each complete member's `account_position`: its zero-based
position in the caller-visible shared Workspace account. Positions are contiguous
within each group and independent of pin/archive state and later activity. Device
manual views may retain their own order; Workspace clients use this Host position.

The separate `attention` operations expose at most 136 current-owner conversation
candidates, each with at most 32 exact interaction targets. Both the read and
follow operations return the longest authorized prefix within the 256 KiB JSON
page limit and the row limit. If even the first row cannot fit, it carries
the longest prefix of complete targets that fits. Native request identifiers
follow the [Session routing contract](../session-protocol/README.md).
A page reports truncation if the source or the page omitted candidates or
interaction targets. A waiting row's `waiting_kind` names the first pending
interaction (`approval` or `question`). An external permission is an approval.
A native root with active descendants carries `running_subagents`, the count
visible to this caller in the resident cut. The field is omitted for zero.
A root with active descendants remains visible while idle.
Pending interactions
sort before running work, unknown ownership and unread idle activity. Reading
positions use lossless decimal epoch and sequence coordinates. An external
sequence counts settled live prompts in its replay epoch. A caller can
mark an accessible conversation unread, explicitly read an observed position
or acknowledge it after display. Positions belong to the live Host and apply
to every caller with access. Acknowledgment preserves a manual reminder.
Future positions and positions from a replaced source or Host are rejected.
A subscription starts with the caller-visible attention page. Each later frame
replaces that page. Reading mutations, native admissions and new native completions wake connected
clients. Equivalent visible pages produce no frame. A 256 KiB page cap can
truncate rows. A mark returns one position and reserves 512 bytes of response
capacity. Polling never opens a Session or starts a peer.

Authenticated callers can read visible Sessions and edit their titles and pins. Only the local operator and the current managed Host browser can change archive membership. Query pages advertise this capability. An archive request with active work returns the running turn, jobs, subagents and active scheduled tasks for confirmation. A `schedule` activity lists the affected reminder IDs and display titles. Archive holds future deliveries until restoration. Explicit stop-and-archive publishes the archive before stopping work. Restoration preserves the title. Titles
are at most 256 UTF-8 bytes. A listed Session without a user title can show its
first-prompt label. A complete metadata replacement sets the supplied title
explicitly. Clearing a title restores the first-prompt label in subsequent
directory reads. The rename operation takes the Session, the title the editor
observed (or null), and its new title. The writer compares the visible title,
including the first-prompt fallback, and changes only that title. Concurrent
workspace, pin and archive changes are preserved. A conflicting title leaves
the edit unapplied. Renaming to the current title succeeds without a write unless the user
confirms a fallback while an automatic title is pending. That action pins
the confirmed text against the outstanding attempt.
The response is `applied` or `conflict`.
The pin operation takes only the Session and the desired pin
state. It preserves the stored title and account order. Repeating an applied
pin preserves its rank and revision. An archived Session cannot be pinned.
Search accepts up to 500 UTF-16 code units without control characters.
Match the lowercased query within the lowercased Session ID, visible title
or path. Only ASCII fields can be ruled out by their original byte length
alone because Unicode lowercasing can expand a field. A query scans at most
256 indexed activity rows and returns at most 64 matches by default, or up to
an explicit optional `limit` (`1..=256`) within that same 256-row scan (wire v21). Its continuation carries an opaque process-local scan token, the exact query,
archive/workspace filter, Host generation and metadata revision. The owner keeps
at most 128 caller-bound cuts; an evicted, altered or foreign cursor requires an
explicit refresh. Tokens do not disclose skipped protected Session identities. A separate optional
last-visible activity key preserves client-side ordering checks; an empty filtered
page carries only the previous visible key. A protected newest key is omitted. Empty pages can have a continuation. Activity changes never invalidate a continuation. Rows that move ahead of the
cursor appear after refresh; a query is not a Store-wide snapshot. Each page
returns the newest activity key from the same read snapshot.

Grouping resolves the current WorkspaceId through an exact coordinate-key registry
lookup; equal paths on different machines remain distinct. Missing registrations remain unregistered; reads never create
workspaces. Metadata replacement uses an exact global revision and one complete
title/archive record. Setting archive membership identifies the Session and the
desired action. The Host returns the resulting metadata and revision, or the work
that needs confirmation. Other Sessions' edits do not invalidate the action.
Clients do not replay writes after unknown outcomes.
`navigation/archive-workspace/1` bulk-archives all active, caller-visible
unarchived Sessions in one registered Workspace in a single atomic metadata
commit under the same archive-owner credential requirement; when any member has
active work and `stop_activity` is false, it returns the active sessions and
activities without mutating metadata.
`navigation/reorder-session/1` moves a durable Session before an optional anchor
Session inside its shared registered Workspace account. An anchor must still
be in the same pin and archive partition as the moving Session at commit.
The reply is `applied`, `unknown_workspace`, or `invalid_member`.
`navigation/observe/2` takes JSON null and returns `{host_epoch, page}`.
Each frame replaces the first active page and its pins, using the default
`navigation/query/6` filter, limit and caller authorization. Subscribing or
reconnecting reads current state. Further frames coalesce changes to navigation
metadata, first Turns and execution visibility. The same metadata revision can
therefore carry a new row or title. Use the page's cursor for continuations.

The archive filter is tri-state: false selects active conversations, true selects
archived conversations, and null selects both. Default queries remain active-only;
pins, workspace groups and continuation identity use the same exact filter.

Navigation exposes immutable execution location and activity time.
Query and metadata replacement requests have a 4 KiB envelope bound;
summary batches have 32 KiB and coordinate-bearing order-seed requests 128 KiB.
The version-1 durable metadata document accepts a missing `pinned` field as false;
new records always write it. At most 64 records may be pinned. Archiving clears
pinning in the same revision CAS. The first `navigation/query/6` page returns
matching `pins` at the same metadata revision as `entries`. Pins do not count
toward the ordinary row limit. Empty pins are omitted, including on continuations
and archived-only pages. The response fits the 64 MiB API bound even for
256 ordinary rows and 64 pins with two fully escaped 16 KiB paths each.
Listings authorize immutable Headers before exposing summaries, coordinates or
continuations. They do not decode transcript bodies. Unknown protected scopes
are omitted; exact protected summaries are null without View authority. Pins apply the same
query/archive/workspace filter. Order seeds carry the optional decimal `partition_revision` at which a Session entered its current pin or archive partition. Pins sort newest first, followed by unranked pins in descending activity and SessionId order. Archives sort oldest first, with unranked archives preceding them in SessionId order.
Missing activity remains disabled only when the retained Header authorizes the
read. Missing-Header metadata stays durable but is omitted from listings; it may
be explicitly cleared under revision CAS.
other read failures remain errors. Queries never clean up metadata. Ordinary
pages exclude pins. Query, pin and summary rows include `working_directory`
when a local Session has a recorded directory change. Workspace membership follows the registered identity across main-folder changes.
The `path` field uses the original coordinates. External rows must contain valid machine/path coordinates,
canonical nonzero decimal timestamps and strict descending activity keys.

Workspace filters explicitly select all, one registered identity, or unregistered
Headers. No matching row is not proof of exhaustion when a cursor remains.

Manual ordering reads an `order_seed` for all coordinates or one exact coordinate.
Search text does not remove members. The single Store membership snapshot includes
at most 1,024 identities; the complete wire seed including pin/archive partitions
must fit 128 KiB. `too_large` pauses manual mode without replacing saved order.
Coordinates hidden by Session protection do not consume the published byte limit.
Malformed membership remains an error; only encoded-size overflow is downgraded
to that explicit capacity result when adding the wire envelope.
The response binds the immutable scope, Host epoch and metadata revision. Clients
reconcile complete membership first, then use `summaries` for at most 64 distinct
identities in requested order under that metadata revision. An exact lookup
independent of a seed omits `metadata_revision` and receives the revision of
the current snapshot. Both forms return null for missing or inaccessible rows
and leave Sessions detached. A manual order needs a fresh seed after a metadata
change. Neither coordinates nor seeds grant execution authority.

The seed dictionary contains complete execution coordinates; each member's group
index selects its exact workspace even in a flat view. Moves must preserve this
group and the shared pin/archive partition. Dictionary groups and IDs derive from
the same Store transaction; they are not assembled from later summary pages.

Each member also includes its exact decimal last-activity timestamp. Clients
creating a device-local order seed all members by descending activity/identity.
Clients presenting the shared Workspace order use `account_position` within
each partition and can reuse existing authorized rows from the same directory
publication. Neither form seeds positions from just the visible page.

A visible active conversation in the Host owner's list or summary read
can carry `schedule`, the earliest armed task's identity, optional explicit
title, source (Workspace or Session) and UTC deadline. The clock mark grants
no ability to mutate a task. Archived conversations and inactive tasks have
no mark. It is absent on a Host without the scheduling service.

Version 26 exposes delete-session/1 mutation and delete-session-status/1 read.
Both use operation_id and session. Status is NotAdmitted for an unseen operation,
ConfirmedRefusal for a rejected selection, InProgress during admission,
RetiredCleanupPending after durable admission and Completed after settlement.
The operation remains bound to the original selection and authorized caller.
