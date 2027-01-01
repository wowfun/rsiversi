# rsi-agent-composition

Concurrent preparation callers for the same preset, application eligibility and
input requirements share one in-flight source snapshot and exact-byte probe.
The shared result expires with its waiters. Later request boundaries recheck
source bytes. File timestamps alone cannot establish source identity. Each
admitted task holds its blocking-work permit until it finishes, even if all
its callers cancel.

An application may supply a preset absent from all native discovery roots.
Composition asks its active provider for the named preset and compiles the
returned in-memory plugin entries with the same frozen compiler and Agent
allowlist. An invalid native definition keeps precedence. A missing or retired
provider cannot authorize a new application-only preset. Filesystem authoring
and native configuration documents continue to describe their original sources.
Application-supplied presets require the Host-local workspace and a live
application input preparer. Selecting one for an SSH Session reports that an
explicit native preset is required. This leaves the Host default intact.
SSH lookup checks the native roots and returns before contacting the application.

Published pins retain current executable owners and a diagnostic selection digest.
The standing generation and its pin share the effective source digest. The
[pin](../composition-protocol/README.md) keeps it distinct from the selection
when those inputs differ.
Cold preparation resolves current preset sources and code, validates retained state
for current Domains, and initializes new Domains. It never loads historical
executable recipes. See the [generation contract](../docs/subsystems/composition-generations.md).

The generation also captures its optional native prompt assembler and exact ScopeKey.
Its Local marker is isolated with the Context builder: an ancestor cannot substitute
for the selected generation. A pin retains the assembler through awaited preparation
and replacement, and the last pin releases the same generation ownership. Passive
prompt registrations belong to their registering plugin's effects, not extra Fibers.

Session-specific composition remains an explicit application-owned input. Before
ordinary preset resolution, `AgentCompositionSource::session_pin` may return an
already prepared exact pin for a validated Header and optional saved baseline.
It performs no activation or I/O; its owner validates the Session/workspace and
baseline binding, bounds retained pins, and rejects unavailable private inputs
instead of falling back to a global catalog. Generic callers use
`AgentComposition::pin_session`; plain preset discovery continues using `pin`.
The resulting pin must still match the Header preset. This permits a protocol
application to finish private provider preparation before draft publication,
without teaching Kernel or generic composition about external protocol syntax.
A source that only changes preset discovery can bind the new
[catalog](../presets/README.md) to an existing publication. That
publication supplies the compiler, executable contributions and seed together.
Binding or withholding a generation seed shares both frozen catalogs, including
discovery roots and the packaged candidate cache.
The source owner may derive a private snapshot with another explicit preset
catalog, exact factory replacements and a validated seed. Replacements preserve
all nominal marker and isolation declarations, reject duplicate replacement IDs
and retain the normal factory bound. The derived snapshot is independent of the
standing source and is never installed there implicitly.

`rsi-agent-composition` owns the standing, process-local builder for immutable
Agent generations. It compiles the current `<preset>/agent.profile.toml`,
resolves every Profile factory against a frozen Agent-only contribution
allowlist, and mutates the Runtime only after that complete preflight succeeds.
Its default-preset query acquires the current snapshot and delegates to its
`AgentPresetCatalog` and default-store adapter, exposing only the validated
effective identity. A later build acquires its own snapshot.

An embedder can provide a frozen snapshot/source directly, or construct
`AgentCompositionFactory::from_source_contract` to consume an ordinary
`AgentCompositionSourceContract` service. The latter declares a hard Local
dependency during prepare and captures the exact supplied source during
activation. No composition service is published before that source is available.
The source provider owns staging and update supervision; this builder still
captures exactly one immutable compiler/catalog pair per admitted Agent build.

`AgentGenerationRootFactory` supplies an explicit process-local Context for
generation ownership. It is an ordinary plugin in the containing service Profile
and preserves that service's Local isolation. Composition providers require this
root and never reacquire `Runtime::root()`. The root must outlive those providers
and their pins; retiring it disposes its complete generation subtree.

Each successful generation is built below a hidden Scope within that root. Its
pin controls reclamation independently of the composition provider Fiber. A generation first
activates private Tool and domain registrars, then activates every static Profile leaf,
requires the generation's unique `ModelContextBuilder`, seals its unpublished
catalogs, and only then becomes current. The candidate owns the mutable Domain
and execution contribution catalogs. Registrars and withdrawal callbacks keep
weak references to that staging state. Each plugin insertion requires an exact Meta
credential and lease. Withdrawal matches the staging entry's
[Meta registration identity](../../rsi-meta/docs/subsystems/runtime-lifecycle.md#transactional-effects)
so a rejected duplicate cannot retire the original definition or callback.
Sealing and rollback close admission under the same lock as insertion and withdrawal. A retained registrar cannot reopen the candidate.
Callback destructors run outside that lock. A sealed pin preserves its
definitions across generation replacement. The builder's Local identity is
isolated with the registrar: an ancestor provider cannot satisfy a missing
selection. Multiple providers conflict at ordinary Local publication. The same
pin retains both builder and Tools for execution and delayed checkpoint work. A
missing, malformed, or otherwise failed current source returns an error; it
never falls back to an older cached generation. Failure leaves any previously
published generation unchanged. A blocking Profile compilation holds its source
probe permit through completion, even if its waiter leaves. Dropping an activation
waiter cancels the detached build. The per-preset lock and build permit remain
held until the unpublished Scope has rolled back.

Builds are singleflight per preset. Each admitted build obtains exactly one
`AgentCompositionSnapshot` from its application-owned `AgentCompositionSource`
before compilation. The snapshot pairs the preset compiler/allowlist with the
exact contribution catalog. Compilation, resolution and activation retain that
snapshot even if the source publishes a replacement meanwhile. A failed snapshot
query fails selection before Runtime mutation, including a cache hit.

Pins from one published generation share its immutable base catalog measurement.
Claim-specific membership changes retain their own measurements.

An unchanged evaluated Profile, catalog and seed identity reuse the published
generation. Each preset retains its last compiled tree and selection digest;
unchanged source bytes skip parsing, evaluation, freezing and selection hashing.
The source probe uses a separate eight-operation blocking lane to verify current
admission and exact included-file bytes. Prepared candidates retain no build
permits or preset lock. Under the preset's build lock, a matching published
generation can be pinned while all eight build permits are in use.
Constructing a new generation requires a build permit. Each preset retains one
current generation for fresh inputs and one for restored inputs. Alternating
draft creation and cold resume reuses both. A new program or executable catalog
retires both slots. A changed seed replaces only its own slot. External pins
retain their original executable source. When preparing a successor, the
Service compares the pin's owner, effective preset, original selection and
typed catalog with its current source. Eviction, an unrelated Session's
manifest change and a request-local Tool filter leave this check unchanged.
Catalog identity includes every linked revision/native artifact digest and update
mode, exact nominal Local/event bindings, and declared fresh Portable service
keys. The durable selection binds the evaluated program, its origin and the
ordered executable catalog. Each [static generation plan](../../rsi-meta/profile/README.md#static-generations)
shares the preset's immutable compiled candidate and resolves against the exact
snapshot captured for this build. The process-local pin
adds the seed, restoration mode and nominal Rust bindings to this selection.
Nominal bindings have no cross-build encoding guarantee. Cache equality also
compares the complete typed catalog signature.
Replacing a factory object without changing its declared executable identity is
not a code update. Applications must publish a new linked revision or native
artifact identity when its implementation changes.

At most eight builds run across presets and at most 256 live preset rows exist.
A row with no in-flight waiter or build is evictable in least-recently-used order
under admission pressure, including successful current generations. External
pins independently retain their exact generation; eviction only releases cache
ownership. A later lookup of an evicted identity can build a new generation.
Recompiling a
changed source publishes a new generation without disturbing existing pins.
The superseded Scope is disposed asynchronously after its final pin is
released. That Scope owner retains the complete selected catalog through cleanup,
including factories not activated by this particular Profile. Provider shutdown stops admission, cancels and joins unpublished
builds, removes its current-generation owners, and waits for every external pin
to release before disposing and joining the corresponding Scope.

`AgentContributionCatalog` holds exact `ResolvedFactory` values and nominal
Local/event markers selected by the application. Marker declaration is explicit,
bounded to 4,096 entries per lane, and frozen when the catalog enters the
immutable snapshot. Repeating the same nominal marker is idempotent; assigning
the same key to another marker is rejected. Profile owns fresh/named allocation
and generation namespaces; the catalog performs only nominal resolution.
An explicit `isolate_local_contract` declaration also registers its nominal marker
and gives that service a fresh mapping in each hidden generation Scope. This is
for generation-owned providers such as the prompt authoring registry; shared Host
dependencies retain their inherited mapping. The declaration participates in cache
identity, and private snapshot derivation preserves it.
Standard Agent addon marker declarations populate this same catalog. Catalogs
contain at most 4,096 factories. Explicit Portable generation-isolation keys use
the same per-lane entry bound and contain 1–256 UTF-8 bytes. The catalog exposes
this per-key check for declaration and manifest intake. Local and event marker
names borrow static keys. Comparing two handles to the same frozen catalog
requires no signature traversal. Distinct catalogs still compare every binding.
Each hidden Scope
allocates fresh mappings for these keys before activating any leaf, so overlapping
old/new native providers and their bridges resolve inside their own generation.
Profile group mappings can further isolate an explicitly selected subtree.
`AgentCompositionFactory` is an ordinary
Meta plugin: its static constructor freezes the concrete preset catalog and
allowlist; `with_source` accepts the application-owned snapshot source. Both
receive the Scope root, while activation requires the existing
`ToolCatalogProviderContract` and explicit `AgentGenerationRootContract`.
It supplies `AgentCompositionContract`; it does
not expose preset locations, the Tool registrar, a mutable Host catalog, or a
resolver to Agent consumers.

The executable catalog and compiler are always current. A source can declare
the Domain names of all inputs its plugins consume before sealing. This same
declaration selects [saved inputs](../composition-protocol/README.md) and
identifies which live defaults the executable catalog alone omits.
Catalog inspection needs none of these defaults.
Restoration and Step selection can omit the live lookup when the saved states or
the current generation already include all those names. The generation's Domains
stay present in its Session through adoption. Saved values win by name, including
when an owner must reject an incompatible codec. Fresh builds and partial coverage
capture current defaults with the executable catalog before cache lookup.
Newly declared owners receive their initial inputs. Direct pins and adopted
candidates share a preparation path. Both inputs are ordered by Domain name.
If every default already has a saved value, restoration reuses the saved seed.
An empty saved set may reuse the whole current seed. Only a mixed result
needs new seed storage. The merge precedes the preset build lock.
The row compares the admitted immutable snapshots with the cached generation
outside the catalog locks. A hit needs no seed encoding or digest.
A new generation binds the exact [seed SHA-256](../composition-protocol/README.md)
and fresh or restoring mode to its identity. A saved external manifest cannot
reuse a catalog built for another manifest. The immutable seed is supplied inside the
same fresh Local isolation as the registrars, before any Profile leaf activates.
Unchanged definitions may share a pin only when these inputs also match.
An owner-detected seed codec mismatch survives failed activation as a closed,
generation-local diagnostic. It reports typed saved/expected identities and the
new-conversation action after rollback. Other Profile preparation, activation and
Pending failures identify the validated Profile instance and failure stage;
plugin-owned diagnostic text is not copied into that error. A recorded mismatch also prevents sealing if a plugin
ignores its failed state lookup.

After closing plugin admission, composition installs the sealed Tools' exact-name
output declarations with the base Domains. The reserved `rsi.tools.outputs`
Domain (codec 1) belongs to the generation. No plugin can replace it, even
when an empty catalog omits the Domain from the baseline. Removing the last
declaration ends its coverage at that generation cut. Failed candidates discard
the set. Historical consumers interpret results using the declarations recorded
for their generation. Cold recovery validates the catalog in the generation's
own seed and publishes the current declarations for future Tool results.
[The frozen output catalog](../composition-protocol/README.md) owns this
comparison, including validation of a removed Tool's historical declarations.
Unknown codecs reject recovery; changed declarations or a newly introduced catalog
do not require a new conversation. History attachment remains independent of
executable providers.

A valid executable source snapshot may explicitly mark only its current generation
inputs unavailable with a static, redacted reason supplied by the source owner.
Fresh builds report that reason before cache reuse. Restoration can
still use its supplied saved seed with that executable catalog; unavailable code,
compiler or native admission continues to reject both modes. This distinction
allows an offline integration to restore saved definitions without treating a
failed live discovery as an empty catalog.

A service can select immutable base domains by preset identity when
constructing `AgentCompositionFactory`. Selection happens once when sealing
each generation. These definitions obey the usual domain capacity,
fork policy and uniqueness rules. A preset cannot replace a service-owned codec.

A missing alias uses the [catalog's effective selection](../presets/README.md)
before constructing the generation. Preparation shares the effective ID's
generation row. The pin records a distinct requested Session identity when
needed for draft, activation and cold resume.
