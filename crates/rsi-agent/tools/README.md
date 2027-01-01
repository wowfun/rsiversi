# rsi-agent-tools

`rsi-agent-tools` is the thin model-facing adapter for the Agent control plane.
The catalog exposes seven Tools. They are also callable from a foreground
program when its Step selected them. Lifecycle, authorization, durability
and scheduling belong to the [Turn service](../turn-protocol/README.md).

- `subagent` creates a child with fresh history. Give it a self-contained task.
- `subagent_fork` includes entered context through the [producing Step's cut](../session-protocol/README.md).
  Both Tools require `task_name` and `message`. Optional `role`, `model` and
  `reasoning_effort` follow the [child model selection order](../turn-protocol/README.md#child-model-selection).
  The shared model field explains how omission selects a route.
- `list_subagent_models` reports the producing selection and one ordered
  page of configured routes authorized by the [child model policy](../turn-protocol/README.md#child-model-selection).
  Apply the policy before pagination, including when a whole provider page
  is excluded. If more exist, pass the last route as `after`.
- `list_agents` lists the root and descendants of the caller's tree, including itself.
  Address a listed Agent by its exact Session ID. `running` and `limit` report
  [shared child capacity](../kernel/README.md) excluding the root.
- `send_message` steers another member of the same tree or wakes it when idle.
- `interrupt_agent` cancels the current Turn of a strict descendant.
- `wait_agent` waits for new input at the caller's next Step and returns
  `{timedOut}`. Input stays in the mailbox until the Step claims it. Repeated
  waits in one program ignore already reported pending messages.

Configuration accepts `roles` for inline definitions and `markdown_agents: true`
to discover editable files. The standard preset enables Markdown definitions.
At most 32 inline roles and the workspace source's bounded file listing are
shown (at most 64 names combined); the workspace source detects inline-name
collisions in that same directory walk. Listings retain metadata only.
An exact preview returns the selected source text. Only admission of a fresh
named child materializes and hashes an inline seed. Exact-name resolution
also reads files outside
that listing. A file/inline collision remains unavailable even outside the file
listing. Persona text is bounded to
32 KiB. Each allow or deny set accepts up to 1,024 exact Tool names.
The Runtime's aggregate prepared-state limit applies to the retained roles,
including persona and Tool names. A role does not reserve space for absent
content. Omitted allow
keeps the current catalog, while an empty allow keeps no ordinary Tools. Unknown
configured Tool names fail spawn. These restrictions do not grant permissions:
the canonical workspace, Sandbox and approval policy retain parent inheritance.

Direct Human mentions use the [pre-Step input cut](../composition-protocol/README.md).
Current inputs are borrowed. A missed preparation reads only the gap
through the last prepared Human input.
A generation-local cache holds up to 32 cursors keyed by the claim's shared
Header allocation, Turn and acceptance sequence. It keeps a weak reference to
the Header and up to 4,096 distinct names per cursor. The cursor follows the last input.
Steps without newer inputs share the immutable name set. New names are added
outside the cache lock. Empty or entirely unavailable catalogs need no
mention scan. If a role later appears, the next contribution recovers any
missing input from authoritative Facts, as it does after Header replacement,
a rewind past the cursor or eviction. Each contribution filters against the
freshly loaded catalog. The cache confers no authority or durable state.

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
including any `multi_select` suggestion prompts before parking through the Kernel's human-wait seam
and invokes the Host-generation User Questions contract until answer or
cancellation. It requires exclusive-final scheduling, so no Tool siblings
remain active when its executor and tree admission are released. The [delegation policy](../session-protocol/README.md)
omits this Tool for children. They send questions to their parent.
Malformed question arguments are invalid input; broker capacity and identity
conflicts are execution failures. A delivered live answer does not authorize
Tool-result publication before the Kernel confirms durable wait resumption.

The trusted Turn service retains its structured-result reader for application
contracts. Model delegations return ordinary child Completions.

## Markdown definitions

The [workspace definition source](../workspace-context/README.md#agent-definition-files)
owns file discovery, precedence and syntax. Inline/file name conflicts are errors. File edits affect the next fresh spawn, including in existing Sessions.
Only a final Step selection containing `subagent` or `subagent_fork` needs role
guidance. At the [delegation depth limit](../kernel/README.md), the guidance
asks the Agent to complete the task directly. Neither case of unavailable
delegation needs workspace discovery or a mention scan. Otherwise each
new model request series receives the current nonempty catalog through
[Tool instructions](../composition-protocol/README.md#staged-beforestep-contributions).
An empty listing contributes nothing. The
Kernel still decides fresh spawn admission against live Settings.
The catalog, Human mention guidance or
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
exact configuration equality. Supplying an effort requires an explicit model.

Ordinary child replies follow the bounded public Completion contract in the
[Kernel](../kernel/README.md). Returning a final answer requires no extra Tool permission.
