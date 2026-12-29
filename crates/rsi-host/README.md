# rsi-host

`RunningHost::inspect` exposes Meta's bounded redacted ownership pages without
exporting mutable Runtime authority or raw Fiber snapshots. `RunningHost` Debug output
contains no runtime diagnostics. Trusted core callers that already own a Runtime
can use its raw snapshot API directly. Profile status and desired-tree snapshots
remain owned by Profile control; observation does not establish atomic convergence
or cleanup quiescence.

Generic composition accepts a frozen environment with or without filesystem
paths. `HostBuilder::without_paths` supports embedders such as browser Workers;
its Profile source is an immutable bundle or programmatic document. Native file
entry points and watchers are target-specific. The caller injects platform
Execution before starting the single Runtime. Host path access is optional and
does not invent storage authority for a path-free application.

`rsi-host` is the generic static composition SDK above
[`rsi-meta`](../rsi-meta/README.md) and
[`rsi-meta-profile`](../rsi-meta/profile/README.md). It owns an explicit per-Host
resolved factory catalog, stable Local marker registration, frozen Profile
environment, re-exported [`HostPaths`](paths/README.md), and the authority to start exactly one top-level
Profile bootstrap. It does not own Profile parsing or convergence, a second
runtime, product implementations, package discovery, or live remote control.

`HostBuilder` rejects duplicate `PluginId`, Local contract key, Local
event key, and linked-fragment registration before it creates a Host. Building
freezes all bootstrap input. The Host supplies an immutable resolver to its
Profile plugin, which delegates lifecycle work to the public Meta
`Runtime -> Context -> Fiber` interface.

Before startup, `Host::preview_file` can purely compile the frozen fragments,
selected source, environment, and launch patches and resolve every enabled
plugin. Preview performs no factory preparation, Runtime activation, credential
resolution, or Store lease acquisition.

Building validates and freezes Runtime policy without creating an executor or
Runtime. `HostBuilder::execution` can freeze explicit platform execution;
startup constructs the Runtime from it. Native startup without an explicit
backend captures its entered Tokio handle. Preview remains usable without Tokio.

An existing application Runtime can consume `Host::prepare_in` to prepare an
ordinary child Profile with the frozen catalog, environment and Profile limits.
Preparation borrows the frozen Host; independent child Profiles may reuse that
catalog while retaining separate control and generation ownership.
That Runtime supplies execution and global resource policy. The caller installs
the returned bootstrap through Meta in its owned Context and retains its control
handle. Scope creation, Local isolation and child disposal belong to that caller;
preparation neither creates nor shuts down a Runtime. This supports embedded
compositions under the same Runtime/Context/Fiber authority as their application.
Bootstrap compilation and resolution precede activation; leaf preparation and
activation then run in source order. Ordinary leaf failures remain visible in
Profile status while healthy siblings stay active. The embedding product owns
the explicit set of required services that gates its work admission.

`Host::profile_input` captures the same complete frozen composition for submission
through a running Profile's owner-only updater. Building a second Host never
mutates the first Host. Profile validates environment, limits and the old
catalog's nominal Local/event identities before convergence; existing Context
isolation remains unchanged. Runtime execution and global policy belong to the
already running Runtime and are not replaced by an input.

`Host::isolate_local_context` derives a caller-supplied Context with fresh Local
identities for Profile control, then the frozen Local catalog. The Runtime
admits the catalog once and applies each contract before the events, in key
order within each lane. Each selection uses the caller's Runtime limits.
It creates no Fiber or Runtime and activates no provider. Unregistered Local
contracts and Portable identities keep the caller's mappings. Explicit Profile
groups own any additional isolation. This lets a product isolate a complete child catalog
without duplicating its marker list, while retaining chosen uncatalogued parent
dependencies. The caller still owns the real child Scope and its cleanup.
This is catalog name isolation, not a capability allowlist or a security sandbox.
Supply a parent Context exposing only authority intended for the child; inherited
Portable services and uncatalogued Locals must be fenced explicitly by that caller.

Registration checks the input and its own lane, so a temporary limit on an
unrelated collection does not block a declaration. Build checks final limits,
platform and environment before creating the Runtime. When the caller replaces
the bounds, build also checks the registered collections and keys against the
final policy. An unchanged default catalog needs no second walk.

## Frozen inputs

Construction requires explicit absolute config, data, state, cache and scratch
parent paths; Host
never discovers them from the process environment. The builder also receives
bounded Host and Meta limits. `register_factory(ResolvedFactory)` accepts explicit
trusted embedder provenance, update policy and implementation. Linked identity
contains a build revision; Native identity contains the exact artifact SHA-256
from the existing NativeCatalog load path. Host validates identifier bounds and
canonical native digests but performs no artifact discovery or provenance
attestation. `HostLimits::validate_factory_identity` checks a borrowed identity,
including the reserved Profile plugin, without registering a factory. Only the
builder checks for collisions with its other entries and enforces capacity.
Identity describes origin, not permission or cryptographic authority.
`register_linked` constructs the same resolved registration for linked code.
`maximum_factories` bounds both variants together. Accepted and rejected factory
destruction is unwind-contained. Neither Profile parsing nor factory execution
may replace the frozen identity. Composition digests tag the identity variant and
include the linked revision or native digest. Preview reports the resolved
identity without preparing its implementation. Each Local contract or event
type declares one static key. The builder and frozen Host map these borrowed
names to exact Rust `TypeId`s in separate lanes and reject duplicate keys or
types before any factory is prepared.

A linked Profile fragment is an immutable ordered program segment registered
under one fragment ID. Profile inputs borrow the frozen generation through
shared fragment and launch-patch slices. Host also freezes an explicit platform name and JSON
compatible Rhai defines. There is no ambient inventory, dynamic library search,
package resolver, environment lookup, or post-build catalog mutation.

The root-independent composition digest hashes frozen fragment and launch-patch
declarations without evaluating them. Targets supplied by the selected root are
validated when that root is compiled, not by compiling an empty substitute.

The complete Profile language, source, preflight, replay, watcher, and control
contracts live at [`rsi-meta-profile`](../rsi-meta/profile/README.md). Profile
bootstrap is an ordinary plugin Fiber, but only Host may construct it directly.
The Host does not expose its root Context or mutable Runtime.

The running Host permits typed point-of-use lookup only for Local contracts
explicitly frozen in its catalog, plus Profile's built-in `ProfileControl`.
This does not expose the root Context or lifecycle mutation authority and does
not create a managed dependency.

Shutdown synchronously closes Profile command admission, then delegates
deterministic quiescence to Meta and returns its structured cleanup outcome.
An executing Profile update is included in Meta's shutdown waiter deadline;
timeout retains the cleanup owner, and a later shutdown call joins the same work.
Windows and macOS behavior is claimed only when their native
test suites run on those systems.

The SDK is usable by custom Rust applications. The standard product composition
belongs to the [`rsi` product](../rsi/README.md), not this family.

During explicit product assembly, builder `has_local_contract` and
`has_local_event` report exact marker membership without mutation. An embedder
may use these to share repeated declarations. The registering methods continue
to reject duplicates and conflicting keys; no factory code runs during lookup.

Native `Host::snapshot_file` returns the redacted tree of an existing file,
including disabled leaves. It resolves enabled factories without preparing
them. A read of the current tree needs no edit or comparison tree.

Native `Host::preview_file_edit` applies the frozen catalog, fragments, launch
patches and environment to a prospective root edit. It returns the prior compiled
tree when available, the complete redacted proposed tree and differences, exact
resolved enabled factories, and fingerprints for every prospective native source.
An invalid prior source has no comparison tree; it does not prevent previewing a
valid repair. An unresolved proposed enabled factory rejects preview. This method
performs no factory preparation, activation or write. Its caller owns the source
transaction and must recheck captured inputs before committing a reviewed edit.
The frozen Host can check the captured transitive includes through the native
Profile reader. This check performs no compilation, factory resolution or
preparation. The caller separately verifies the root through its directory
handle because the captured root digest describes the proposed bytes.

`Host::prepare_file_edit` additionally prepares every enabled proposed leaf
through an explicitly supplied Runtime, using the same compiled candidate and
frozen resolver. It drops each preparation without activating a Fiber and returns
the same redacted source identities and changes. This validates configuration,
prepared-value bounds and requirements; it does not prove activation will
succeed. A disabled leaf has no executable preparation. The caller owns blocking
work admission, source-write authority, dependency CAS and receipt retention.
`Host::prepare_configuration` validates one explicitly selected frozen factory
and configuration through that Runtime, including a disabled proposed leaf.
