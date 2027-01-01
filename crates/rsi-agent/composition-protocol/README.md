# rsi-agent-composition-protocol

The [output catalog](../composition/README.md) is immutable. Composition
reserves its name when freezing the Domains. The [Tool limit](../../rsi-tools/protocol/README.md)
applies to the declarations and names together. A catalog saved in a Session
must also fit [one Domain state](../session-protocol/README.md).

Registration writes the admitted catalog through the bounded Session
encoder. Each schema in the resulting JSON must equal the declaration's
validated schema. This catches values that change representation during
encoding. It preserves the admitted declaration digest without rebuilding
or hashing the schema a second time.

The catalog has two read boundaries.
Recovery validates the complete baseline, including aggregate limits.
At generation sealing, Composition compares the saved seed with the current
catalog's validated snapshot. Matching declarations need no second schema
decode or digest. Historical output catalogs have no reference edges, including
after the last Tool retires. Object key order has no bearing on
a Tool output schema. A changed historical catalog is validated in full before
it can be replaced.
Read-only inspection of a saved result checks the catalog codec and the
declaration at the exact Tool name. It never materializes other Tools or
treats this lookup as validation of a complete generation.

Draft readers, command callbacks and first-publication attempts share the
immutable Header of the selected preset. A successful preset change installs a
new Header and outstanding readers retain the one they captured.

Fresh admissions and drafts carry the optional Workspace identity through
preset selection and freeze. Forks and children inherit the source binding.

A fork supplies its captured baseline directly for fresh admission. The
baseline must belong to the exact pinned catalog and the Header must match
the pin's preset. The submission retains the source owners through the
write. Only a new Session without a prepared baseline freezes defaults.
When a fork changes preset, each captured snapshot must pass the new catalog's
codec and reference checks. A change of generation alone shares the original
immutable commit. Any added domains contribute their validated defaults in
name order and the expanded commit must fit the publication bounds.

A pin holds a single shared binding across drafts, callbacks, projections
and running requests. Cloning it retains one handle regardless of the number
of providers. A request that changes its preset, Tool view or prompt detaches
its binding on the first change and retains the exact generation owner.
The generation's validated source digest is also the
default executable selection. An explicit selection can differ without
changing the source or the generation owner. A Session's creation preset and
Tool restrictions stay local to its binding. Only the opaque owner determines
whether two pins retain the same live generation. A provider can borrow its own
private owner type from a pin to compare the original executable inputs after
its preset cache has moved on. The owner type stays private to the provider.

Session resource readers receive the immutable Session identity and the working
coordinates at the Host's last committed move. After a pre-Turn preset change,
projections and resources use the selected generation and validate the Header
against the creation preset to which that generation was bound. Replies keep
the original Header fingerprint. Listing or reading a resource does not move
the Session or enqueue model input.

`PreparedFreshSession::initial_commit` includes the selection digest and complete
initial Domain set, even when empty, together with held command inputs. Kernel
owns atomic publication. Pins retain immutable executable owners, not durable
reconstruction bytes. `pin_session` resolves current plugins and validates saved
state through their typed boundaries; no exact historical code is promised.
An application-only generation carries its input-owner requirement on the pin.
The executor checks that owner before model admission, including after application
retirement. A native generation with equivalent compiled entries has its own identity.

Hot replacement first asks the composition owner for a prepared candidate. An
unchanged source returns none, so Kernel need not read or copy durable Domain
state. A candidate retains one frozen source. Consuming it acquires bounded build
admission and builds with the current state from a settled boundary;
dropping it abandons that preparation. Construction does not commit a Session
selection or authorize replay of prior effects.

A `GenerationValidator` contribution receives the Session Header and the complete
candidate Domain updates, including their proposed revisions. Kernel invokes these
callbacks in captured order after typed validation and before returning a prepared
replacement. They may rebuild private plugin memory and reject unsupported state;
they must not execute business effects or publish durable state. Cancellation or
failure preserves the old selection. A proposed revision is not a commit receipt:
each validation must load its supplied state even if private memory already has
that revision from an abandoned candidate. Following successful publication,
ordinary execution may reuse the loaded state at the now-committed revision.

## Native prompt preparation

Native and standalone assembly share the same borrowed literals. Header
and delegation defaults are supplied only when a named section has not
replaced them. Native registrations, Step instructions and external sections
must have distinct explicit names. External orders and section bounds are
checked before resolving native section providers. The [prompt registry](../prompt-assembly/README.md)
owns provider ordering and transforms. The [executor](../executor/README.md)
records contributor attribution on the resulting sections.

An optional `PromptAssembler` is captured with the immutable composition generation
and its exact scope. Its borrowed input contains the Header, actual model selection,
ordered native guidance, admitted Tool names and a lookup of their program
roles. For presentation order the lookup includes hidden names from a delegated
claim's unrestricted source. A section that describes a Tool also checks the
admitted names for this Step. Schema payloads stay with their owner. Providers run outside framework locks with request cancellation. The result
contains resolved sections, ordinary runtime-context inputs and a Tool ordering
rule. Omission requests canonical name order. An explicit order is a permutation
of the zero-based positions in `PromptInput.tools`. Each admitted Tool
appears exactly once. Invalid permutations fail before publication.
The assembler has no domain writer, Tool executor or new Tool authority.
Execution uses the independently intersected [Step selection](../session-protocol/README.md#step-tool-selection).
SDK routing and dispatch test membership in that same sorted set. Provider retries retain
the same preparation and definitions, including their model-facing order.

The native assembler and an explicitly configured application input source are
distinct request owners. Capturing an application catalog selects that application's
preparation and append-to-Header prompt; native assembly is not invoked around it.
An extension-Agent preset selects its existing BeforeStep owner and omits the native
assembler. Owner selection never depends on listener counts, package hashes, empty
text or connection failure. An earlier native rejection skips new assembly work and
preserves the stage's collected outputs and canonical rejection receipt.

`StepPrompt` records resolved ownership: `Assembled` supplies the entire system
prompt; `AppendToHeader` supplies ordered sections after Header/persona. The owning
[Session protocol](../session-protocol/README.md) defines durable update semantics.
No registry, variable map or second transcript is persisted.

Native Agent plugins register `ToolAround` contributions in the same owned,
immutable catalog as their other callbacks. They await a consuming
`ToolContinuation`: borrowed call arguments and execution authority are readable,
but the admitted body cannot be invoked twice or replaced with different arguments.
Callbacks enter in frozen contribution order and unwind in reverse order. A
callback may return without invoking the body. The entire chain runs inside the
Tool owner's cancellation, timeout, panic and retained-result scope, after policy,
human approval and durable start. It adds no process calls or callback tasks.
The captured chain retains the generation owner until it settles, even if the
requesting waiter drops its composition pin.
An empty chain does not allocate a wrapper.

The native chain wraps the request application's existing execution continuation,
if present; application-provided Tool bodies retain their own JS pipeline. This
is an explicit native/application boundary, not a merged external listener order.
Porting a JS listener with mixed ordering dependencies requires preserving that
position separately. Withdrawal cannot alter an admitted composition pin; a new
generation observes removal or replacement. Recovery observes the final retained
result and never reruns either native hooks or the application continuation.

A request Tool capture can supply around middleware for native preset Tools.
The capture's own added Tools already execute in the application. A native
call keeps its existing preparation, registration, approval and retained-result
identity. The application may consume its already-admitted body once or return
an outcome directly. Recovery reads the final retained outcome and never reruns
the hook or the body.

A captured application request may retain callbacks beside its Tool runtime and
system guidance. An application may classify its own Tool calls for overlap using
the producing registration and [borrowed model call](../session-protocol/README.md).
The executor consults this
callback when admitting siblings, including after a pool drains at an exclusive
barrier. A call with no overlap decision runs exclusively. Input preparation receives the final borrowed claim Facts
after ordinary contributions, the native Turn/Step and captured Fact horizon. It
returns one typed ordered `StepInputDecision`; Kernel resolves its coordinates
before publication. Capture and preparation share the BeforeStep deadline, and
provider retries reuse the published decision. One native Step can contain several
request series; a retained application capture belongs to only one such series.
The same owner remains alive even when its Tool selection is empty.
The contribution context includes the inclusive Fact range spanned by the
Turn's currently unprepared inputs, captured with its Fact horizon. The range
is empty after input preparation until another input is claimed. Contributors
that interpret direct-user gestures can limit their reads to this range and
filter each Fact by Turn and source.

An unpublished draft can clear all held command inputs in one revision without
enumerating removal requests. It retains domain state and command retry receipts,
so replaying an old command cannot reinsert the cleared inputs. Clearing an empty
draft is a no-op and does not publish a Session.

A configured source can own request input preparation for a Session. Its readiness
is cancellable and precedes the BeforeStep deadline. When it participates, an
unavailable capture cannot authorize sending the original inputs to a provider.
The source receives the effective preset ID when resolving its exclusive tool
assignments. A tools-only source may fall back to the unassigned preset tools.

A `RequestToolSource` captures a supplemental sealed catalog for a single
provider request series. The generation pin continues to own preset tools.
Capture receives the resolved model and reasoning effort for that series, after
the executing claim's selection is resolved and before preparation callbacks.
The runtime owns the captured tool schemas. Its immutable registration view
pairs each additional definition with exactly one registration and result
owner. Request dispatch, scheduling and preparation look up the same sorted
bindings by name. A capture with zero additional Tools reuses the preset's
immutable `ToolRuntime` and catalog admission while recording the `Ready`
application view. The same selection and catalog survive provider retries; a later request series
resolves both again. A source must not infer that selection from the Header or a
fresh Session read, which may describe a different choice.
The captured catalog also carries the application's rendered current system
guidance. It is retained with that request's registration view and published as
`rsi.application.system-prompt` Step instructions. An empty string contributes
nothing; the ordinary aggregate Step instruction bound applies. A later capture
replaces the guidance, including clearing it. This is request state, not a
historical user message or a new preset generation.
The catalog can name a stable source of durable receipts. The captured
registration and native owner continue to identify the original occurrence
after its process generation has retired.
The Host can assign named preset tools to its request source. Only that source
can offer those names, including when it withdraws a tool or cannot capture.
Other preset names take precedence. A claim's private structured-output tool
remains reserved. The combined catalog retains the ordinary
tool count and byte limits. Application registrations are exclusive and have
no Program role. Delegated Sessions retain their frozen name restrictions.

Every Domain definition supplies one pure validator. It declares either
`DomainValidation::NoReferences` or `DomainValidation::WithReferences`.
The latter emits explicit Session and Agent-CAS edges from typed fields
during validation when a collector is supplied. Both forms enforce the same
semantic checks on plain reads. Initial state and proposals record the
resulting references in the canonical snapshot. Restoring current state
checks those edges against the exact Domain definition. Other JSON strings
and schema examples have no reference meaning.
The codec belongs to its catalog and is not registered with or retained by Store.
Historical maintenance reads canonical references without interpreting opaque
business state. Unavailable code prevents typed execution, not reference scanning.

Context contributions receive the executing claim's non-durable execution lease.
Finite resource readers receive the current caller's lease independently of the
composition pin. The resource adapter rejects a missing remote lease, a mismatched
location, or withdrawn admission before invoking a reader, and retains the admitted
operation until the finite read settles. The pure Sources operation needs no
execution lease; its caller still owns Session metadata admission. Neither Header coordinates nor a restored
composition recreate execution authority. Local-only embeddings may omit a lease.

Fresh preparation may retain an opaque Execution lease bound to the Header's
location. The caller binds it to a frozen submission, never to the shared draft
or composition generation. Binding validates location identity but does not
replace the execution owner's live admission check at use time.

An optional immutable `CompositionManifest` describes the flat, redacted plugin
instances captured when a generation is built. It contains identities, effective
enablement and implementation origin, without configuration or filesystem paths.
The manifest is process-local and retained with the pin. The separate executable
selection digest identifies a composition; it contains no executable reconstruction payload.

A claim-scoped Tool view filters both definitions and preparation against frozen
delegation names. Query, wait and retirement retain exact invocation identities.
The base generation and other claims' catalogs remain immutable and independent.
The pin identifies coordinator registrations. Delegation and Step filters
that remove the coordinator leave direct access to the remaining Callable
Tools. Reserving the name for an application cannot promote bindings.
One `EffectiveStepCatalog` governs the model declarations and response
admission for the sorted Step names. A boolean coordinator schema keeps its
truth value in `allOf` when binding definitions are added.
The first Step that exposes the coordinator and every Callable in one
immutable catalog builds its program declaration. Other Steps with those same bindings reuse that
definition, including when a direct Tool is hidden. A Step hiding a binding
builds just its selected schemas, without retaining the subset. A restricted
or replaced runtime has an independent declaration. No model controls,
request credits, policies or provider requests belong to this shared value.
Delegation and application reservations use only names visible on the selected
pin. Prompt ordering can recognize names hidden by delegation or Step filters.
That wider set never contributes execution authority.

Finite resource requests enter the generation driver as validated opaque values.
The driver validates contribution output and measures its complete response once,
returning an immutable proof with its encoded size. Local retention transfers
that proof without revalidation; a wire decoder establishes a new proof after
decoding untrusted bytes.

Resource contributions provide finite list/read operations outside execution.
The driver retains the selected composition pin and supplies the actual Header
on every call. They have no mutation, subscription or generic service lookup
authority. Requests and results are bounded before crossing the callback
boundary, cancellation propagates to the owner, and Projection remains pure.

Tool settlement contributions are synchronous and effect-free. The registration
selects all results, successful results for named Tools, or retained results
without a domain read. Only selected callbacks run. They receive the exact
ToolIntent, retained result and immutable Header. The first two scopes share
one bounded current domain capture. A callback settling a retained proposal
receives an empty domain slice even when another callback needs a capture.
These callbacks receive no historical reader, mutation or I/O authority.
Executor invokes them before result publication and commits their proposals
and that ToolResult atomically.
PostTool contributors see the exact committed intent and result together, or
the single refusal Fact when no Tool body started. Batches retain source
order. `All` selects the entire batch. A `Successful` subscription selects
batches with at least one successful call of the named Tool. It must
ignore unrelated calls. The Executor can release nested calls that no
subscription selects before the batch finishes.

A settlement may retain a `Publication` observer and immutable payload leases.
This is separate from the pure proposal callback: Executor notifies it only after
verifying the canonical ToolResult and optional domain control receipt. A definite
precommit rejection permits rollback. Cancellation, a lost receipt, or dropping
an unfinished notification calls `unconfirmed`; this is never permission to replay
the Tool or to discard a possibly committed mutation. Notifications are bounded
and cannot alter the committed result. The adapter reconciles an unconfirmed
operation against canonical state before accepting another mutation. Tool runtime
retirement is not a publication notification because cleanup also retires results.

Each domain definition freezes a fork policy. `Inherit` overlays validated
historical state and is the default; `ResetToInitial` retains the target
definition's initial state. Inherited payloads are validated even when reset.
Kernel applies this generic policy while constructing the child baseline,
before admission; plugins do not clear state after the first request.

Internal reserve callbacks receive the authenticated continuation input in their
captured command context, alongside the invocation's request identity, and must
compare them with the reservation they propose.
Dispatch allocates an idle automatic round through the bound domain without
a local input. The domain owns the remote delivery attempt. Ordinary, dispatch,
settlement and draft commands receive no continuation input.

The frozen catalog supplies draft and durable Sessions with the same ordered
public command descriptors. Internal continuation commands remain pure state
proposals and require their own dispatch path. This metadata grants no scheduling
authority: Kernel separately authenticates continuation leases and reservations.

This package owns the process-local interface between Agent composition,
session drafts, Kernel, and Executor. An `AgentCompositionPin` carries one
validated preset identity, one exact Profile source digest, one immutable Tool
Runtime, one immutable ModelContextBuilder, frozen typed domain definitions, and opaque lifetime ownership for
the standing generation. Execution and delayed checkpoint maintenance retain
that same pin; maintenance never resolves a newer builder independently. Consumers
cannot obtain a registrar, Profile resolver, Scope, or provider catalog from a
pin.

`AgentComposition` reports the effective default identity and resolves the
current healthy generation for one durable preset identity. Both operations
come from the same standing catalog authority; callers receive neither that
catalog nor its Settings adapter. `AgentSessionDraft` is move-only and
process-local: switching first acquires a complete replacement pin, then
atomically replaces the draft header and pin. Consuming the draft produces
`PreparedFreshSession`; dropping a draft has no persistence semantics. Kernel
owns the transfer of this value into resident session state and resolves cold
resumes through `AgentComposition`.

A fork admits inherited values and required transforms as one baseline. Aggregate capacity applies to the resulting commit. A rejected transform leaves the previous values and their resource owners intact.

Draft owners can discard a bounded set of held command MessageIds under the same
mutation lock as publication. Missing identities are an idempotent no-op; a real
removal advances the draft revision once. Existing command receipts remain, so
retrying a previously accepted command cannot resurrect withdrawn input.
Surviving messages keep their IDs and original positions within the producing
command, as defined by the [Session protocol](../session-protocol/README.md).
The domain baseline, including supplemental context seed, is independent of inbox
withdrawal.

Drafts retain actual typed domain initial state. Applying an initial proposal
changes that payload only; a successful preset switch resets it to the selected
generation's defaults, and a failed switch preserves it. Fresh admission moves
the Header, pin and complete baseline together. Its digest distinguishes frozen
initial states during first-submission retries. A lease-owning Session adapter
may freeze an admission while retaining the draft for failed-submission retries;
it serializes freezing, initial-state changes and first publication under one
draft mutation admission. A frozen admission shares its immutable domain commit and held messages
with the draft and keeps its generation and resources alive. Each snapshot
owns the order and delivery of those messages. A state-only command preserves
the draft's list. Removing an input leaves earlier snapshots intact. Readers borrow snapshots in domain-name order.
Draft callbacks and projections receive owned views at revision zero, captured
directly from the same commit. An initial-state batch is validated as a whole and either replaces
all requested domains or leaves the draft intact. An empty update or fork overlay
preserves the frozen domain commit and its owners. The initial publication includes
the selected digest even for an empty Domain set. A draft command receipt hashes
that same complete publication, including its selection and held inputs.

This package contains no preset filesystem discovery, generation construction,
Store access, Profile catalog, executor loop, or CLI behavior.

## Typed domain proposals

The [permission editor and executor](../permission/README.md) share one
versioned domain definition. Its initial null value and reset-on-fork policy
prevent carrying a previous operator's Session grants to other Sessions.

`DomainDefinition<T>` owns one exact domain identity/version, a validated initial
state, and the pure bounded validator for `T`. Encoding passes through the
Session protocol's bounded complete-state value before a proposal can exist.
`DomainDefinition::from_default` builds the JSON value directly for a small
fixed default such as an empty list or an absent selection. The producer
owns the size bound and uses a default with the same representation as its
wire JSON. Dynamic initial values and proposals use the bounded writer.
Both paths validate the resulting state with the owning codec.
Given a state already encoded for the selected Domain, `DomainDefinition::from_state`
retains that exact value as its initial state. One typed decode runs the
owner's validator, derives the reference set and returns the validated
value to the contributor. This path preserves the admitted JSON, including
the exact number representation. It does not infer a codec from the data.
`DomainCatalog` freezes unique definitions and bounds their combined baseline.
Each successful registration has a distinct owner. Withdrawal and proposal
admission compare that owner with the live entry for the name. Reusing a
definition after withdrawal or in another catalog never revives an old
handle. Complete input can arrive in any order. Each required name must be
present exactly once and any selected codec must match its version. Baseline,
projection and seed limits use the [Session snapshot width](../session-protocol/README.md).
A `DomainHandle` selects one captured view by its registered name and version.
A replacement may use that view's revision alone. A typed read returns the
revision and the value decoded by the owning codec. Selecting a view grants
no semantic validation of its contents.
A proposal carries expected revision and complete replacement state, but
no Store writer, Session authority, request identity, or charging category.
Those belong to Kernel mutation admission.

A proposal may retain one process-local resource owner for its complete snapshot.
Draft baselines keep that owner per domain through cloning and first publication;
replacing a domain replaces its owner only after the whole batch validates. The
owner must cover every unpublished external object referenced by the snapshot.
Retention supplies lifetime, never publication or execution authority.

Fork inheritance can require an explicit transform. Such a definition cannot be
inherited through the ordinary copy path. A frozen `ForkTransform` contribution
receives the source Header, immutable completed-turn cut, historical domain set,
and a bounded source Fact reader. It returns only target-generation, revision-zero
domain proposals. The whole inherited baseline and transformed batch validate
before replacing the candidate; every transform-required inherited domain must
have exactly one proposal. Transformation cannot execute Tools, send messages,
or publish parent state. Retained CAS owners survive with the unpublished child.

`DomainRegistrar` accepts exact `RegistrationContext` credentials while the
composition stage is unpublished. Each binding belongs to one registration and
generation; its lease withdraws only that entry. Sealing excludes registrations
whose admission already closed and closes the registrar. Frozen pins keep their
definitions independently of later lease cleanup. Candidate rollback also closes
the registrar, including copies retained by failed plugins. The pure
`DomainCatalogBuilder` supplies this adapter's bounded data model, not a second
lifecycle owner.

Reading opaque state does not require its codec. Typed reads decode and
validate with the exact declared Domain version. For execution admission
the catalog already holds the validated initial snapshot of each definition.
An exact match of name, version, ordered JSON and reference edges reuses
that validation. Otherwise the definition decodes the state and checks its
references. A new generation establishes its own baseline.
Without a declaration the catalog can still admit the [built-in journal](../session-protocol/README.md#built-in-rsiplugin-records-cas-domain)
through its own codec. A declaration under that name remains authoritative,
including when it rejects the stored version. Validators and serializers are synchronous
linked code: they must remain bounded and perform no I/O or external effects.
The framework bounds encoded output but cannot preempt a blocking callback.

## Execution contributions

The unpublished composition stage also freezes context contributors, post-Tool
contributors and Tool policies. One shared registrar owns exact Meta
registration cleanup. Sealing filters already closed registrations, captures
one composition-order revision, and orders by ascending priority, composition
position and ContributionId. Owner-local registration timing is not the final
tie-break. The immutable catalog belongs to the same generation pin as Tools,
domains and the context builder; a failed candidate publishes none of them.

Context and PostTool callbacks receive an immutable Fact/control horizon,
complete bounded domain states and a claim-scoped read-only Fact reader.
Context and `BeforeStep` callbacks borrow the original pending input Facts
in order from the same cut. Edits leave that slice unchanged. They can visit
direct Human text after a cursor, including earlier prepared inputs on
request. Only a gap through a previously prepared Human input needs the
reader. Callbacks have no Store writer or Kernel mutation service. Context and post-Tool callbacks return bounded input
messages and exact-generation domain proposals; the executor validates the
whole stage output before its single business commit. Ordinary context input
receives the registered producer's PluginContext source. Explicit workspace
instruction/catalog/invocation sources retain their closed protocol roles;
callbacks cannot manufacture Human, Agent or Completion transport messages.

An advisory callback observes only model-direct calls after durable settlement.
Its factory creates a private observer for one Turn. The observer can keep
local state and emit context text. It has no Domain, Store, or execution
authority. Advice uses the same ordering, attribution, cancellation and
atomic stage admission as other post-Tool outputs. A quiet observer needs
no context capture.

A stage returns at most 512 inputs and 16 MiB of complete input Fact envelopes,
alongside the Session protocol's bounded domain mutation set. Readers use the
existing bounded Fact page contract. No callback runs while a registry,
submission or lifecycle lock is held. Execution owns cancellation and a bounded
stage deadline, and records the failing producer and stage in its diagnostic.

A Tool policy selects every prepared name, one exact name, or names outside
a frozen Step filter. A nonmatch means unconditional abstention. This
selection cannot depend on arguments, current domain state or approval.
The first match requires a single fresh capture shared by all matching
policies in catalog order. Selecting none requires no policy capture.

Tool policies return Abstain, RequireApproval, ShortCircuit or a bounded Deny
reason, evaluated in Stage 1 before any `ToolIntent`/`ToolStarted` with priority
`Deny` > `RequireApproval` > `ShortCircuit` > `Proceed` across frozen native
preset policies followed by external `PluginHost` middleware. Deny settles the
individual call without invoking its body or emitting `ToolStarted`. Approval
binds `(session_id, call_id, name, request_sha256)` and rejects any argument
digest mismatch before start. ShortCircuit marks `ToolResultIdentity::with_short_circuit`,
writes its optional cold receipt, and settles `ToolIntent` + `ToolStarted` +
`ToolResult` without invoking the body. The executor's
[refusal contract](../executor/README.md) defines caller continuation and ordered
PostTool delivery of both results and rejections.
No policy can relax resolved Turn approval or Sandbox requirements. Policies
inspect the exact prepared Tool call and the same pinned domain snapshot; they
do not produce state mutations. External `RequestToolCatalog` captures may also
contribute `NamedPromptSection` entries merged into native `PromptAssembler` when
`merge_into_prompt_assembler` is selected.

## Command contributions

A registration selects one audience. Only an application command appears in
discovery and accepts draft or ordinary dispatch. An Agent command accepts
a started Tool caller on the same tree through the [Turn service](../turn-protocol/README.md).
Its decision can use the authenticated input, immutable Session identity and
state of the domains it replaces. It receives no history. Each replacement
must name its captured domain revision. The callback cannot depend on the
global control position staying fixed while it runs.
Continuation commands retain their separate reserve and settle authority.
A callback cannot change its audience through invocation arguments.

Each ordinary command receives a read-only publication outcome handle. Its
move-only owner transfers through callback preparation and admission. Dropping
it before Store admission proves rejection; entering a potentially durable write
first marks the outcome unresolved under exclusive ownership. Only exact canonical evidence resolves that
state. Before notification the owner records the canonical control, the
applied draft receipt with its baseline and held inputs, or definite refusal.
A rejection observer can read the refusal even while its callback is blocked. A retained outcome reader
or a publication observer can require that evidence independently. With
neither, applying a draft keeps only its ordinary state and retry receipt.
Draft notifications borrow one immutable outcome throughout delivery. Independent readers can observe the
first recorded outcome without waiting for the writer. A failed notification cannot
erase that evidence. Reconciliation reads this retained outcome and never reruns
the callback; unresolved evidence cannot authorize rollback. Initial continuation
reservations have no such handle because they admit no publication observers.

Durable command context also lends a cancellation-bound Fact reader clamped to
the same Store snapshot's durable Fact horizon. Draft context has no history.
Neither port grants mutation authority or a fresh uncaptured history view.
Retaining a command's reader cannot retain the Kernel or its Store writer lock;
the reader upgrades a weak owner only during an admitted read.

Commands may return bounded typed message inputs, domain replacements, or both. A command
must produce at least one input or replacement; it need not register a domain
just to publish input. Input-only commands retain the same canonical receipt,
revision check and retry identity. An empty domain catalog also admits draft
inputs and first submission publishes their input-only baseline. Commands use
the mailbox delivery modes. `NextStep` holds input for the next Step.
`Steer` joins the active Turn or wakes an idle Session. `NextTurn` queues a
follow-up that wakes the Session and runs after any current Turn.
All pending inputs from one command invocation enter that waking Turn together
in their original output order, including earlier injected content. The owner assigns
message identities from the exact invocation and ordinal, with explicit command
provenance. A callback may retain original presentation attribution alongside
that provenance; ordered text, image and file blocks retain their types. The
external admission owner verifies referenced objects before returning the proposal.
Attribution and
content are validated before any owner state changes. All messages and domain replacements publish atomically. A draft
retains these inputs locally, without waking or creating a Session; first submit
publishes them as held next-Step inputs with the actual baseline. A callback
may explicitly submit a steering task as the draft's first turn. The Session
owner then publishes the successor baseline, any earlier held inputs and the
task in one mailbox transaction. A failed first submission leaves the draft
available. Changing the
draft preset clears both its baseline and its pending command inputs. Aggregate
pending input is bounded at 64 messages and 256 KiB, including the draft's whole
unpublished batch. The byte limit covers the actual publication with the assigned
delivery modes. Observers receive the exact selected command messages.
The durable mailbox admits at most 64 pending command inputs. Held command content
joins the next waking input in canonical acceptance order, before model dispatch.
Draft inputs require the Agent mailbox submission path. Direct text or image Turns
without an Agent activation reject such a frozen draft before creating Store state.

Session command callbacks are frozen by the same unpublished registrar and
generation as execution contributions. Each has a bounded description, an
explicit draft-safe flag and a unique command name. Callbacks receive the
immutable Header, typed revision and complete bounded domain snapshot, and
return typed domain replacements, inputs and optional retained publication observers.
They have no external-effect or Store capability. The owning Session or Kernel validates and atomically commits the
complete output after the callback finishes outside framework locks. Duplicate
request lookup precedes callback invocation and revision checks. A conflict
never causes an automatic callback retry.
Publication notification runs after owner admission is released. Durable commands
provide their exact canonical domain control; drafts provide the actual successor
receipt, complete initial-state baseline and held input batch. The draft state
digest binds that complete first-publication candidate. Definite prepublication refusal sends
rejection. A dropped or failed notification retains uncertainty and never licenses
callback replay. Draft application returns a move-only completion whose `finish`
must run outside the lease owner's mutation lock.

Draft command preparation captures the lease-local revision, actual initial
states and exact callback generation. The callback reads its
[immutable arguments](../session-protocol/README.md) by reference. Execution
returns a move-only proposal
batch; applying it requires the same draft identity and unchanged revision.
The Session lease owner serializes that final application with first submit and
preset selection, while the callback runs without holding that admission.
Identical request lookup precedes preparation. A draft retains at most 256
compact command receipts for its lifetime and rejects further distinct command
mutations at capacity; it never evicts an idempotency receipt and later silently
re-executes the same request. Preset selection resets initial defaults, advances
the draft revision and preserves earlier receipts as results of their original
operations. They do not claim to describe the draft's latest state.
Preset preparation also returns an owned future and a move-only staged result,
so plugin generation construction runs outside the Session mutation lock. Final
selection checks the same draft identity and predecessor before replacing the
Header, pin and defaults together.

## Extension projections

Projection callbacks enter the same registrar and immutable generation as other
Agent contributions. A framework adapter supplies the exact Header, a draft
revision or simultaneous durable Fact/control horizon, and the complete bounded
domain set at that cut. Callbacks derive a whole JSON view from those captured
values; they receive no mutation or external-effect capability and do not own
subscriptions. Core conversation history remains independently readable.
The adapter supplies the selected pin's preset ID on every snapshot. This
identifies the actual choice even for a reader without the creation Header.

The adapter attributes each value to its registered producer and validates it
before publishing a complete snapshot. Failure, panic or oversized output from
one callback becomes only that producer's bounded failure entry. Cooperative
callbacks have a one-second individual deadline within a 30-second whole-capture
deadline; cancellation drops unfinished callbacks. As with other linked Rust
callbacks, a blocking poll cannot be preempted. All callbacks run outside
registration, Session mutation and lifecycle locks. Projection values are
derived and never written back as domain state or used as mutation authority.

A bounded `AgentGenerationSeed` carries structurally validated opaque Domain
snapshots into composition before private registrars and plugin activation. Fresh
builds use the source snapshot's current seed. For a saved Session, a composition
provider may name the complete set of Domains its plugins read during activation.
An unrestricted provider receives all saved states. The protocol always includes
saved permission, plugin records and historical Tool outputs for sealing, even
when a plugin has been removed. Selection uses the Domain name so a changed
codec still reaches its owner. All snapshots come from the same current Session
cut. This selection has no effect on admission or recovery of that cut.
The combined seed is at most 128 sorted domains and 2 MiB in
aggregate, with the existing 256 KiB per-state limit. Equality compares
[exact snapshot encodings](../session-protocol/README.md#session-commands)
in place, including exact number text, object order and reference edges.
Unchanged shared values skip the JSON walk. When a build needs the seed's
SHA-256, its encoder writes the ordered snapshots directly to a digest once.
Clones share that result. Empty inputs share a single process-local seed.
Codec lookup uses the admitted order. `AgentGenerationInputsContract`
is isolated within the hidden generation. Each consuming plugin decodes its own
state using its Domain codec before declaring Tools or callbacks. The Kernel
neither interprets provider payloads nor mutates an already sealed catalog.

Plugins select saved states through `AgentGenerationInputs::seed_state` when
they require one exact codec. The private build shares one `Arc<AgentGenerationInputs>` with its plugins.
A mismatch records only the actual and expected typed Domain identities
on that build. Composition reports this closed
diagnostic after rollback, including the action to start a new conversation;
it never exposes arbitrary plugin activation messages or saved state contents.

Tool settlement callbacks return validated domain proposals and at most one typed
conclusion. The Kernel validates and atomically publishes conclusion metadata
with the exact ToolResult. Conclusions forbid further business Facts in that
Turn; the Executor stops before any later unstarted Tool or model request.
Claim-scoped `report_result` is an exclusive, retained pure Tool whose real input
schema is the frozen initial output contract. Invalid values return an ordinary
error ToolResult and consume the existing Turn budget. The prepared execution
supplies cancellation. The resident Turn retains the [same completed value](../../rsi-tools/protocol/README.md)
across executor replacement without changing the shared catalog.

A claim pin exposes `output_contract()` only when its private reporting Tool was
installed for that Turn. The Kernel selects this from the initial message binding;
Executor settlement uses the selected pin rather than a Session-wide Header hint.
A Step fork shares the producing Session's generation. The child applies its own
delegation policy within the ancestor ceiling and installs a private reporter
only for its own initial output contract.
Delegation restricts Tool discovery and preparation. Retained result query, wait
and commit still use the provider's exact identity protocol for recovery of already
admitted effects; this wrapper is not an isolation boundary between trusted Rust
holders. Models cannot call those operations or supply retained-result identities.

The process-free reporting Tool requires explicit execution preparation before
start, so its review participates in the same approval binding as other Tools.

A pin admits its immutable Tool catalog against the AI count and combined
schema and grammar limits. Clones share this result. Delegation and
reservation can only hide definitions, so a subset of an admitted catalog
inherits its admission. An unchecked or rejected parent gives no such proof.
The subset then gets an independent check. Private reporting and additional
request Tools always require fresh admission. The catalog can include tools
omitted by a Step. The [executor](../executor/README.md)
owns the Context charge for its selected options.

## Staged BeforeStep contributions

Fork drafts retain their already transformed baseline and its source owners until
first publication or release. Adding a source owner to a prepared draft keeps
the captured domain states in place. Selecting another preset validates every captured
domain against that exact catalog and preserves its value and resource owners;
missing or incompatible codecs reject selection atomically. Newly declared domains
use their defaults. Preset selection never reruns the fork callback.

`BeforeStepContributor` receives one captured context, a framework-allocated
request identity, the selected model and effort, the frozen Tool names and the pending messages from settled
tools. It can inspect these messages while preparing its additions. Executor
publishes the captured messages before those additions in the same Step commit.
The contributor returns ordinary durable context
inputs, typed domain proposals, retained publication observers and an optional
Tool subset. One durable Step may contain multiple provider retry series.
Any contributor can reject entry for the entire request series. The framework records one rejection with the stage outputs and terminates the Turn as blocked before application input preparation or provider dispatch. Every contributor sees the same sorted name list. A positive selection
checks membership and uniqueness once when staged. A native contributor
can also exclude its static Tool names, including any absent from this
preset. Executor applies all filters to the original list by intersection.
No filter can introduce an absent Tool. An empty positive selection
disables every Tool. Retries reuse the admitted set.

Native `ToolInstructions` contributors render guidance for that final set.
They receive the captured context, pending input and sorted selected names
after all filters. Their only output is current Step text. Empty text omits
the section. Their priority orders them among these contributors. An input
rejection skips this work.

Executor commits the complete stage, including `StepPrepared`, atomically
with domain proposals before acknowledging staged process state. Observers share
the same exact publication contract as Tool settlement: canonical Facts and
domain receipt, definite rejection, or uncertainty without callback replay.
Such observers require a domain proposal so the request has a durable receipt.
Provider requests and model Tool dispatch use the same selected set. A
coordinator can only broker tools eligible within that Step.

BeforeStep callbacks receive the previous ordered decision for their captured input cut. Ordinary context contributions join that cut after the preset callbacks. The request preparer sees both the preset decision and these new claims before the executor publishes the final input, instructions and domain proposals together. Rejection is terminal for input editing.
An application may prepare a native invocation on the captured Agent after
native policy and process planning. A request for approval contributes its
reason to the existing exact Tool review. A refusal precedes the durable intent.
Successful preparations belong to their individual calls until start or drop.

Command preparation consumes callback-owned input blocks. It measures each held publication once using its compact wire encoding. Draft capacity checks sum those immutable lengths, including JSON array punctuation; a durable owner can move the prepared message directly into its publication.

Generation input seeds may contain the union of the previous and current Domain
inputs (at most 128 states and 2 MiB). The sealed active Domain catalog remains
limited to 64 states and 1 MiB. Retained inputs override current defaults. Missing
fresh integration inputs do not block owners that can restore their complete saved
state; owners requiring a new input reject its absence at their own boundary.

The owner of a recoverable reserve command may recognize its exact pending
input in a later revision of the same domain. The Kernel verifies the original
reserve receipt and the active composition before consulting that predicate.
Without a predicate, recovery requires the original snapshot and revision.
