# rsi-agent-tools

`rsi-agent-tools` is the thin model-facing adapter for the Agent control plane.
It registers `spawn_agent`, `send_message`, `followup_task`, `wait_agent`,
`interrupt_agent`, and `list_agents`. Lifecycle, lineage authorization,
durability, fork selection, and scheduling remain owned by the Turn service.

Configuration accepts `roles` for inline definitions and `markdown_agents: true`
to discover editable files. The standard preset enables Markdown definitions.
At most 32 inline roles and the workspace source's bounded file listing are
shown (at most 64 names combined); the workspace source detects inline-name
collisions in that same directory walk. Exact-name resolution also reads files outside
that listing. A file/inline collision remains unavailable even outside the file
listing. Persona text is bounded to
32 KiB; allow/deny sets each contain at most 64 exact Tool names. Omitted allow
keeps the current catalog, while an empty allow keeps no ordinary Tools. Unknown
configured Tool names fail spawn. These restrictions do not grant permissions:
the canonical workspace, Sandbox and approval policy retain parent inheritance.

Direct Human mentions are scanned incrementally at the captured Fact horizon.
A generation-local cache holds up to 32 cursors keyed by the claim's shared
Header allocation, Turn and acceptance sequence. It keeps a weak reference to
the Header and up to 4,096 distinct names per cursor. A new Header allocation,
an earlier horizon or eviction rescans authoritative Facts. Reading an unchanged
horizon shares the immutable name set. New names are added outside the cache lock.
No execution authority or durable state is inferred from this cache.
Names are filtered against the freshly loaded catalog on every contribution.

The child Header freezes the role identity, persona, normalized configuration
digest and effective Tool-name set. Descendants intersect ancestor restrictions;
cold resume intersects the current catalog with the frozen set. Discovery and
prepare use the same claim-scoped view without changing the shared catalog.
Hidden or unknown calls retain the existing `tool.not_found` Turn failure before
ToolIntent, ToolStarted or I/O. Ordinary ToolPolicy denials keep ToolRejected and
`policy.denied` semantics.

Every operation requires an unforgeable caller authority injected by the
executor through the generic Tool execution-extension seam. Model arguments
never carry or select that authority.

The separate `QuestionToolsFactory` contributes root-only `ask_user`. It
constructs a [bounded request](../../rsi-user-questions/protocol/README.md)
before parking through the Kernel's human-wait seam
and invokes the Host-generation User Questions contract until answer or
cancellation. It requires exclusive-final scheduling, so no Tool siblings
remain active when its executor and tree admission are released. The [delegation policy](../session-protocol/README.md)
omits this Tool for children. They send questions to their parent.
Malformed question arguments are invalid input; broker capacity and identity
conflicts are execution failures. A delivered live answer does not authorize
Tool-result publication before the Kernel confirms durable wait resumption.

`send_message` has a timing-independent next-Step horizon: it is injected at a
running target's next safe boundary and remains held if the target is idle.
`followup_task` always queues a waking next Turn, including when another Turn is
currently running. The caller's observation timing therefore cannot change a
durably accepted message from steering into starting a new activation.

`read_agent_result` takes the exact child/activation/Turn/Fact coordinates from a
successful Completion. The Kernel authenticates the immediate parent, verifies
that exact durable Completion, and reads and validates that single result Fact.
It never selects a latest result. `spawn_agent.output_schema` supplies an optional
initial-activation contract through the existing finite local Draft 7 validator.
Model-authored schemas are at most 8 KiB and cannot contain schema annotations
(`title`, `description`, `default`, `examples`); task instructions belong in
`message`. Property names and enum/const data are not schema annotations. The
contract neither changes child permissions nor applies to follow-up activations.

`read_agent_result` registration is opt-in with `read_structured_results: true`
in this contribution's trusted configuration. The standard preset enables it.
The model reader accepts raw compact-JSON byte `offset` and encoded presentation
`maximum` (1–16 KiB, default 8 KiB). It returns a UTF-8-safe fragment, exact
locator, schema/value digests, total bytes and next offset. The complete rendered
envelope and data label fit that budget, including JSON escaping. Fragments are
data, not instructions, and only their complete concatenation is a JSON value.
The trusted Turn-service reader retains the complete validated value and exact
result reference. UI previews retain their independently owned bounds.

## Markdown definitions

The [workspace definition source](../workspace-context/README.md#agent-definition-files)
owns file discovery, precedence and syntax. Inline/file name conflicts are errors. File edits affect the next fresh spawn, including in existing Sessions.
Each new model request series receives a current bounded catalog through
`BeforeStep.instructions`. Its successful observation, Human mention guidance or
catalog-unavailable diagnostic replaces the preceding Step's guidance instead of
appending a historical context input. The prepared instruction retains its
producer identity, participates in existing Step bounds and checkpoint recovery,
and expires when that Step closes. Transport retries reuse that preparation.
Catalog descriptions and route fields are rendered as plain text, so JSON
escaping cannot multiply their source byte bounds inside the shared instruction
budget. No names or descriptions are silently truncated to fit that budget.
`@name` in direct Human text asks the main
Agent to delegate and summarize; it does not create a child by itself.
Catalog availability means the definition is valid and readable; Tool-name
existence remains a spawn-admission check. Source Capacity and Closed preserve
their typed contribution errors and map to Capacity and ShuttingDown for spawn.
Only invalid or failed observations become catalog-unavailable context.

The trusted adapter passes a named resolver to the Turn service. Under child
admission the Kernel checks for an existing accepted spawn before resolving a
fresh definition. The child Header records the complete normalized seed and
original request digest. Exact retries and cold child resume use those saved
values, even after the file changes or disappears. Inline role retries retain
exact configuration equality. Explicit model overrides definition defaults;
definition defaults override the actual producing model request. Effort requires
a model, and explicitly switching models clears inherited effort.

Ordinary child replies follow the bounded public Completion contract in the
[Kernel](../kernel/README.md). Returning a final answer requires no extra Tool permission.
