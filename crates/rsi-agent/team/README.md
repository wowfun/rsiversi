# rsi-agent-team

The root Session owns one `rsi.team` domain. New roots and independent forks
start with no work and use the current `rsi.team.default_enabled` setting
(default false). The draft can override it. Once submitted, the board owns
the selection and later settings changes affect only new roots. A root operator selects the mode through
a Session command. Disabling hides the tools and guidance on subsequent Steps
and retains the board. A mutation admitted while enabled can finish. A later
mutation must see Team enabled at its own predecessor.

## Authority and transitions

The live Agent tree is the roster. A Tool uses the exact started Tool caller.
The Kernel resolves the root from its Header and binds the member identity to
the command. Tool arguments cannot supply a caller. The root is the lead.
Reassignment resolves its target against the current tree, including nested
continuable descendants. Neither a historical owner nor a task title confers
membership. Existing Agent messaging, waiting and interruption are independent
of Team. Task changes do not start a Turn or wake an Agent.

Any member can add a pending task or claim a ready one. A task is ready when
all its dependencies have completed. The owner or lead may edit the task or
its dependencies, release or complete work in progress, reopen completed work,
or delete a task with no dependents. Only the lead may reassign pending or
in-progress work. Assignment to a member requires readiness. Clearing an
assignment returns the task to pending. Completion retains the owner. Release
and reopen clear it. Owners release individual tasks at their current revisions.
Ending or interrupting a Turn does not release work.

Each edit names the task and expected revision. The Session command compares
the complete board predecessor at commit and owns the durable request receipt.
Lead activity outside the board does not invalidate a member's claim.
Concurrent claims can produce only one winner. Retrying the same request
returns its original outcome even after later edits. A new request using a
stale revision cannot replace the winner. No secondary queue, roster, task
journal or receipt store participates.

## Representation

Codec v2 stores up to 256 tasks including deletion markers under the ordinary
domain byte bound. A deletion retains just its ID and advanced revision.
A get reports `deleted` while the marker exists. Lists, dependencies and
counts exclude it. Creation at capacity evicts the lowest deleted ID, and
the high-water mark prevents reuse. The domain refuses other codec versions. Owner Session IDs are typed durable references.
Subjects and descriptions are trimmed nonempty text of at most 200 and
16,384 Unicode scalar values respectively. Dependencies name existing tasks
and form an acyclic graph. Write scopes are workspace-relative path prefixes.
Each task stores unique prefixes ordered by path components. Two scopes
overlap at an exact path or a component boundary. A pending or
in-progress task may warn about overlapping work in progress. A hint never
locks a file or rejects an otherwise valid action. Readiness and overlap are
derived when requested and are never stored.

## Integration

The application command `rsi.team.mode` takes a boolean at the current root
or draft revision. The internal command `rsi.team.mutate` accepts only a
Kernel-bound Tool call. The root projection `rsi.team.view` reports mode,
total and completed counts, and summaries while enabled. Work in progress
comes first, then pending tasks in creation order, then completed tasks in
reverse creation order. Each row carries its task ID and revision. A pending
row shows a blocked flag only while a dependency is incomplete. If the summaries exceed the Session projection byte
bound, the view retains the first 16 and the full counts. This prefix fits
even for fully escaped subjects and owners. Descriptions and path lists stay
out of the live Session view. A child projects no local board. The
[Session read](../../rsi/session-protocol/README.md) selects descriptions
by task ID and revision in one pass over a single board snapshot.

A Step uses the captured root mode, or reads that one domain on behalf of a
child. Off mode narrows the Tool set. On mode cannot restore Tools excluded
by the preset or another contributor. The four Tools are `team_task_create`,
`team_task_update`, `team_task_get` and `team_task_list`.
Owners use the Session IDs returned by Agent listing. The list accepts an
exclusive numeric task ID cursor (`after`) and a page size of 1–100 (default
20). Only ready pending tasks can be claimed. Task views report intersecting
in-progress task IDs. Update and create replies use the committed receipt,
including after a lost acknowledgement.
