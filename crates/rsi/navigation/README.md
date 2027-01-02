# rsi-navigation

Workspace membership is an explicit relationship between a registration and a
Session. An execution directory identifies where the Agent operates. Sharing
that directory does not enroll a plugin-created Agent in a chat workspace.
Attaching a Session checks its stored execution coordinates and the caller's
access, then prepends its ID to the registration's shared account. Repeated
attachment leaves its order and the durable revision intact.

The account stores its latest membership change time alongside its ordered list
of Session IDs. Concurrent attachments share one wait for the writer and commit
their prepends and former-account removals in arrival order in one transaction.
Each caller retains its metadata admission through commit and receives its own
validation result. Moving the last member out of a retired registration removes
its account. Unchanged moves and ordinary Session activity preserve the time. Position is
independent of activity, pin and archive state, and device-local ordering.
Moves require both the member and its anchor to belong to that registration
and the same pin and archive partition at commit. A changed partition makes
the anchor ineligible without writing the account.
Self moves and already-positioned moves preserve the metadata revision. A
replacement registration at the same directory starts empty. Explicit attachment
removes the selected Session from a former registration in the same transaction.
Reordering changes only the selected account. Enrollment resolves a Session against earlier changes in the
batch, then against the committed membership index. Only accepted
changes affect the final order.
Discovery intersects the account with the caller's visible Store identities.
Sidebar pages, pins, complete manual order and exact summaries admit selected
identities in bounded Store batches. Each batch observes protection and first-Turn
state together. The reader holds all granted protection leases through publication.
The complete order seed supplies the caller-visible position in each account.
The membership index shares each registration's immutable Workspace ID
with the account. Ranks count from the end so prepending new members
leaves every existing rank intact. After commit a writer can extend
an exclusively held index with just the new members. Reordering, removal
or a reader holding the old index leaves the next membership lookup to
build a fresh index. Metadata edits continue to share the index.
Exact summaries carry the same current registration in requested order. Both
join by registration identity, execution location and explicit membership. With no enrolled Session
in the metadata revision, pages, pins, seeds and summaries skip the registration
join. Explicit Workspace filters still require an authorized registration.
Catalog discovery is independent of the maximum size of one atomic reorder
operation.
Unattached identities remain available through authorized global and exact reads.
A single coordinate can therefore contribute both registered and unattached rows.

The navigation writer owns the [automatic title](../auxiliary-models/README.md)
attempt. An absent `title_attempt` is unclaimed. A claim stores the first
Turn ID only if the stored title and attempt are both absent. A prompt-derived
label is a display fallback and does not count as a stored title. The same
writer changes a matching claim to settled, retaining any intervening user
title. A manual edit settles an outstanding claim even if it later clears the
title. Pin, archive and membership edits preserve attempts. Purge removes
them. A claim left by a crash is never replayed. Older domain versions are
rejected before decoding any row.

The Navigation writer commits membership and order changes before publication.
The Session and Workspace indexes retain the Domain's immutable metadata
and account records. Retaining a reader across an edit preserves the
previous revision. The writer replaces only the changed records.
Navigation retains at most 8,192 Workspace Session references.
A newly registered Workspace has no account row until its first member is
attached. Removing its last member retains the Workspace's latest account
change time and an empty list. That record contains no removed Session ID.
A replacement registration starts with its own creation time.
Deleting the Workspace discards its account. Navigation also reconciles retained
accounts against the registry on mounting, including after an interrupted
deletion or a period when Navigation was disabled.

Purge cleanup removes only the completed operation's selected Session metadata
and account-order references.
Status is read-only; cleanup is idempotent and preserves unrelated records. Writer
capacity refusal leaves the document unchanged and permits explicit retry. A
pending durable purge cannot authorize navigation removal.

Reading state belongs to the live Host. Devices authorized to see the same
conversation share its read position and explicit unread flag. A new native
Turn completion advances the reminder even when no client is observing.
Opening historical Sessions after restart starts with their history read.
Reading changes write no storage. Acknowledging a rendered cut preserves an
explicit unread flag. Marking it read clears that flag and advances only
through the observed cut. Both use the caller's current Session visibility.
Reading a zero cut or clearing its last manual flag retains no per-conversation
entry unless the Host has a completion or a read position to remember.

The [attention contract](../navigation-api/README.md) projects the first
pending interaction kind and active descendant count from the authorized
Session activity cut, without opening child transcripts or resolving a tree.

Pending targets precede running, unknown and unread idle activity. Two
nonqueued request slots bound concurrent attention operations. A finite read
starts on first poll and retires on abandonment or shutdown. An accepted mark
settles even if its caller disconnects. Neither operation hydrates a Session. The live feed coalesces reading changes and
rechecks visibility before publishing each replacement. Cold reminders are
resolved in identity order in batches of at most 64. Higher-priority entries
reserve their places first. Once enough reminders and one further visible
row establish the page and its truncation, no more identities need checking.
Unread residents compete with cold reminders in the same identity order. The Host
uses the bounded identity widths and pending request lengths to skip JSON
measurement when the whole page fits even under maximum escaping. Only exact
encoded sizes may cause a cut, including the envelope and separators. The [attention contract](../navigation-api/README.md) covers the case where the first row alone exceeds the limit. It also samples
the other activity owners for changes in running work, access or human interaction.

Storage failures use the [Domain API projection](../../rsi-storage/domain/README.md).
Unknown commit outcomes close query and mutation admission until Host restart
reloads durable truth; a known pre-commit failure leaves admission available.

This ordinary Host plugin joins durable Session summaries with navigation
metadata. Domain schema 4 stores a global revision, a `metadata` table and an
`orders` table. It requires atomic batches (SQLite or single JSON); per-record
JSON is refused before activation. The Domain enforces the 8,519,808-byte
limit on its stored records. Navigation admits at most 8,192 metadata records,
8,192 order references and 64 pinned Sessions. Cold loading validates the
stored rows and seeds the pin and membership counts for subsequent edits.
Only affected records and the revision are encoded and committed in one batch
(including coalesced concurrent `attach_workspace_session` mutations).
History labels come from the same committed metadata. This local read
requires a page of already authorized native Session IDs. It supplies
only the display title and archive flag in caller order. A missing saved
title falls back to the first prompt through one indexed activity batch
for the affected IDs. If that read fails, saved titles and archive flags
remain usable. The caller retains visibility and protection leases and
rechecks them before disclosing a label. Labels confer no access.

Directory observers subscribe before reading their first page. The same
process-local watch coalesces committed metadata edits and first-Turn
publication. An idle subscription combines a first Turn and new Workspace
membership in either order when they arrive within one frame (16 ms).
More signals of the same kind cannot extend the wait. A shared blank with no
first Turn and a conversation whose enrollment failed still appear.
Initial reads, other metadata edits and visibility changes do not wait for a frame.
Archive observers wake only when archive membership changes.
Publication follows durability. Readers retain immutable snapshots; a concurrent
reader can require a copy of the in-memory index at publication, but an uncontended
edit does not clone that index. Failed writes publish no part of the change.
Navigation reads the authoritative immutable Header directly from the Session Store. It admits metadata writes using the execution location and protection grant of the actual caller.
Unpublished drafts cannot acquire Host navigation metadata. The Host owner may archive or restore. Ordinary device metadata edits preserve archive membership. Archiving checks the Session and its owned activity under the navigation writer. Active linked reminders and reusable Workspace tasks appear in that confirmation. The Schedule timer observes archive changes to hold delivery until restoration. An idle archive sets the archive flag and clears the pin in one revision. When the owner confirms stopping active work, archive membership is durable before cancellation begins. A stop failure leaves the archive in place. Restoring clears only the archive flag. Both preserve the latest title. The extension receives caller-visible archives in archive order. A single-Session Web action receives only that Session's resulting metadata. Repeated intents leave the revision unchanged. A local operator may clear a stale archive after its Session is gone.

Every endpoint forwards its actual origin. Each finite request captures admitted
location visibility and retains the grant gates until settlement. Store queries
apply this selection before pagination and ordering budgets. Exact summaries
return null for inaccessible identities; pins omit inaccessible identities and rows whose missing Header prevents
authorizing their location or product protection, including Local callers. Metadata edits
admit the selected Header location; configuration grants confer no SSH Use.

Queries select at most 256 indexed activity rows and return at most 64 matches
by default (or an explicit optional `limit` up to 256 within that same 256-row scan).
Delegated subagent child Sessions are excluded from sidebar pages and order seeds
so subagents remain inside their parent's agent tree instead of appearing as
top-level conversations, while independent conversation forks stay listed.
The ordinary unfiltered directory requests its page size plus the number
of pins, up to 256 rows. Archive-only, workspace and text filters can scan
the full 256. Excluded rows can shorten a page. Continuation still advances
past them. Activity supplies display fields. All navigation surfaces use
the Store's batched access projection for protection and inherited-history
blank status. Inbox state has no bearing on visibility.
An unchanged registration uses the coordinate/activity index. Registrations
with folder edits can have members in several directories, so their filtered
queries intersect visible activity with the registration account. Search covers
title, canonical workspace path and exact SessionId without loading transcript
content. Continuation uses the last scanned row, even when there are no matches;
changing metadata, Host generation or query parameters invalidates the cursor.
Activity changes do not invalidate continuation. The page carries the newest
activity key from the same Store snapshot so clients can offer an explicit refresh.
It is absent when the newest indexed identity cannot be authorized, even on a
nonempty page; omission never exposes that hidden identity.
Authorized directory entries, pins and workspace catalogs use the saved user
title when present, otherwise the Store's first human text label. Clearing a
user title restores the automatic label. Publishing the label uses the same
Session visibility and protection grants as publishing its directory entry.
Workspace grouping resolves exact registered identities without filesystem access
or registration side effects. Each page, pin list or exact-summary request shares
one lookup per enrolled registration. Account selection looks ahead at most
four rows. Only new registrations enter the read queue. Unenrolled rows
skip lookup, and repeated rows share the page result, including an unknown
registration. A slow later read cannot hold up an earlier result.
An ordinary page reads access for at most its remaining
match capacity at a time. It reuses a granted entry when publishing the newest key.
The [wire contract](../navigation-api/README.md)
owns external fields, bounds and client validation.

Navigation admits up to eight requests. Title edits and full replacements wait
for the same writer as pin and workspace-order changes. It compares the
expected title or revision when the edit reaches it.
Finite query, pin, order-seed and summary reads use the caller ownership and
first-poll retirement contract above. The writer owns
global expected-revision CAS and holds the accepted operation through durable
commit and publication if its caller disappears. Requests register for
draining before taking a slot. Retirement closes the slots, cancels reads
and waits for admitted work. An abandoned read closes its reply channel,
so even a parked caller does not hold up shutdown. Authenticated devices can edit navigation without a configuration
grant. Archiving hides the Session and suspends future scheduled deliveries to
it. The executor checks this committed membership before each new model attempt,
including retries, compaction, manual sends and background wakeups. Subagents
inherit the archive state of their ancestors. Independent conversation forks
retain their own archive state. Already admitted work keeps its identity.
Restoring the Session permits subsequent attempts and makes its outstanding
reminder eligible again. Profiles without navigation admit requests normally.

The metadata records retain the pinned field and bounds owned by the
[wire contract](../navigation-api/README.md). Missing activity may remain explicit when the Header still authorizes the read;
queries never clean up metadata. Missing-Header records may also be explicitly
cleared by replacing them with default metadata, whether pinned or not, under
the same revision CAS. This cannot create metadata for an unpublished Session.
Ordinary pages exclude pinned entries.

Workspace filters explicitly select all, one registered identity, or unregistered
Headers. No matching row is not proof of exhaustion when a cursor remains.

The first page selects up to 64 pins from the same immutable metadata as ordinary
rows. It reuses activity summaries already in the scanned page and reads any
remaining identities in one Store batch. Continuations skip pin discovery.
Both partitions share registration lookups and access batches. The newest
identity may reuse an admitted result from the same read.
Ordinary and pinned listing authorize immutable Headers and do not decode transcript bodies. Available pins follow the order in which the user pinned them, newest first. Repeat pin requests keep their position. Records written before pin order was retained follow explicit pins in activity and identity order; absent activity retains explicit missing entries only when its immutable Header
authorizes the caller. Metadata edits continue to check durable existence separately.

Cache availability follows [Storage generation health and recovery](../../rsi-storage/core/README.md).

Manual membership reads the Store's complete bounded identity snapshot and joins
one immutable metadata revision. A seed includes both pin and archive partitions,
so filtering a view cannot silently remove a device's saved members. Exact summary
reads preserve the requested order and metadata revision; missing rows stay null.

Protected Session scope is read from its immutable Header before navigation,
pinned summaries, complete manual membership or exact summaries are published.
The actual caller must hold the product scope's View grant. Unprotected Sessions require no revocation lease. Unknown scopes are
hidden; revocation ends the finite read lease. Candidate indexes remain bounded
and no transcript is read. This adds bounded Header authorization reads to the
metadata query path; identities and stored titles alone never authorize a row.

Public scan cursors use an opaque process-local token instead of publishing a
skipped protected Session identity. The owner retains at most 128 cursor cuts,
with at most eight per principal and a five-minute lifetime. A successful
continuation replaces its predecessor; completion releases it. New scans may
evict only that principal's oldest token. A full book rejects another principal
with Capacity rather than evicting somebody else's continuation. Expired tokens
require an explicit refresh. Cuts bind the caller, query and metadata revision.
A token locates a scan cut and grants no source
access; every new page applies current Header scope policy again.

Header lookup failure propagates as unavailable; an absent Header or denied
protection scope is omitted. Storage failure cannot be presented as a hidden row.

Completed Session purge operations have an independent, idempotent navigation
cleanup receipt. Cleanup resolves the original completed Store selection and
removes only those metadata records and account-order references, preserving all
unselected records. Failure
leaves canonical purge complete and is retried through the same operation status;
absence of this owner is reported as unavailable rather than successful cleanup.

The live first page uses the same scoped scan as finite reads. Each publication
acquires a read slot before resolving the caller's current visibility and
releases it before delivery. An idle connection holds no scan permit. A newer
directory or visibility signal supersedes a pending scan. Reconnecting always
gets an authorized page, even if the last change happened with no subscribers.

The owner-local persistence gate covers both navigation metadata and account
attention. It records serialization schemas and exact raw
Domain mutation bytes from `tests::persistence::capture_current_writer`. Capture
requires a new `RSI_NAVIGATION_CAPTURE` directory; it never replaces an existing
corpus. The retained gate requires current-version writer evidence, validates its
actual codecs, and opens older versions through the real Domain to verify explicit
refusal without writes. No old schema is inferred from the current structs.

Membership survives changes to a registration's main directory. The account
identifies the registration by ID and the Session's original directory remains
visible in its summary. Enrollment from another directory requires the original
Session binding on the same execution location. Registration deletion detaches
its existing members.

Delete is an owner operation on an unprotected root. Release the Navigation
writer before requesting [tree deletion](../session/README.md#interactive-tree-deletion).
Keep the operation identity across an uncertain reply. A durable tombstone
wins over saved order, search and workspace projections.
