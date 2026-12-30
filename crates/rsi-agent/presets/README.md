# rsi-agent-presets

Local preset inspection reports source layers from the selected Agent profile
under the same contribution and isolation policy as normal compilation. Its
origin metadata is independent of the identity pinned by running sessions.

An exact system preset may supply immutable packaged Profile sources and
display metadata. The catalog reads these directly. The first display read
interprets the package's embedded metadata. Catalogs sharing that immutable
package reuse its display fields, including absent or invalid fields. A
compiler change invalidates only the compiled candidate. Cloned catalogs
share their frozen compiler. A catalog may adopt another catalog's compiler
without changing its own roots, authoring or default selection authority. Filesystem metadata
is read afresh for each roster or document request. A local directory request or
authoring copy asks the package owner to publish its files. Authored presets
continue to use the current filesystem sources and their transitive includes.

Fresh and cold Session selection compile the current preset source through the
Agent-only contribution and isolation allowlist. Composition owns recovery and
retained pins; see the [generation contract](../docs/subsystems/composition-generations.md).

A product may bind a cloned catalog to its own `AgentPresetDefaultStore` with
`with_selection_store`. This changes only future default selection; frozen roots,
compiler identity and already pinned Session compositions remain catalog-owned.
An owner that has already read its selection and revision can supply that
selection directly to roster discovery. The catalog resolves an absent choice
against the same deployment default as ordinary Session creation and retains
the selected identity even when its directory is missing.

This package owns the bounded process-local catalog and authoring interface for
Agent presets. A filesystem preset is one directory named by a validated `AgentPresetId`,
with a required regular, no-follow `agent.profile.toml` and optional bounded
`preset.toml` display metadata. Explicit roster discovery is fresh on every
call. It scans system authority, configured roots in declaration order, and an
optional user root in that precedence order. The first directory for an id
supplies its metadata and composition, even when the composition is broken.
Shadowed entries count toward the scan limit without opening their files.
System authority may be either a root or one exact injected
id/directory pair; an exact pair never discovers or grants System trust to a
sibling directory. Selection borrows the requested identity and a fixed
preset directory directly. A path is joined only for a directory root.
Selection probes only the exact `<root>/<id>` path in the
configured roots. A presence and health lookup examines the winning
composition directly, including when the catalog exceeds the roster limit.
Plugin previews use that same selection to obtain the winning root class and
compiled Profile. A broken source retains its class in the preview.
Display metadata is read for roster and document presentation.
Single-preset inspection reads display metadata and the composition of the
winning ID only. Source-text reads use the selected compiler's document limit
within the catalog's copy-size ceiling. Inspection reports an invalid composition as a broken row and can
include source layers for a healthy one. The roster limit applies to listing
and missing-ID suggestions.
A failed generation selection enumerates bounded valid directory IDs for its
diagnostic. Copy, edit and delete resolve just the named sources and report
absence independently of the roster limit. `compile` compiles the selected source once,
while `document` reads the winning root's bounded UTF-8 text without evaluating
the Profile or its includes. A readable invalid Profile can be inspected in the
viewer. Inspection checks the displayed text against the source used to
determine its health. The application injects one `AgentPresetProfileCompiler`
whose frozen paths, platform, defines, limits, and Agent-only contribution-id
allowlist are shared by roster preflight and generation compilation. The
allowlist is not the Host factory catalog and contains no executable factory. A
catalog clone can replace its compiler with `with_compiler`; it preserves root
precedence, trust, the default-store authority and the shared authoring lock.
`with_config` creates an independent catalog using the same frozen compiler and
explicit replacement root authority. It inherits neither the selection store
nor authoring lock, and does not alter the original catalog.
The caller must pair the replacement with the executable contribution snapshot
used for the same Agent build. Existing catalog values keep their own compiler.
For filesystem presets the compiler indexes at most 256 weak compiled-tree references, shared by its
clones. `compile_shared` rechecks the winning preset and every retained source's
exact bounded bytes and resolved path before reuse. Changed or unreadable sources
cannot fall back to the cached tree. Compiler or marker-policy replacement has an
independent cache. Composition owns reused trees; roster health reads do not retain
unused configurations. Eviction only loses an optimization; existing pins are unaffected.
A roster row is healthy only when the complete Profile source,
including required includes and pure expressions, compiles semantically and
every enabled leaf belongs to that allowlist. Fresh and named Local/event isolation
accept the frozen Agent marker declarations; unknown names produce a redacted
preflight error without preparing factories. Graph activation and rollback determine
whether isolated providers satisfy their consumers. Valid-id directories with a
missing, non-regular, oversized, non-UTF-8, syntactically invalid, or
semantically invalid composition remain visible with a bounded categorical
reason instead of disappearing. Reasons do not contain source text, expression
text, source paths, or parser diagnostics. Metadata never controls health or
trust. A display name or description is trimmed and accepted only when it is
non-empty and contains no Unicode control character, so every text transport
receives single-line terminal-safe metadata.

Roster rows are path-free and expose id, root source, independently assigned
trust, effective-default status, display metadata, and health. `document`
returns the same source and trust with compilation-window-stable bounded text;
`compile` rebuilds the selected source through the same frozen compiler and is
the candidate-producing seam used by Agent composition. `location` is the
separate Local-only filesystem authority. The deployment supplies a validated
base default, and an injected default store may layer one
syntactically valid identity over it. Selection does not require current
discovery or health; generation resolution reports a missing or broken source
when a fresh session actually needs that preset. Selection is explicitly
unavailable when no persistence adapter was injected.

Only the explicit user root permits authoring. Reading a writable document
returns the version of the opened `agent.profile.toml` alongside its text.
The version covers that root file. Windows uses the native helper's local
drive grammar for this directory, including its prohibition on verbatim input.
An edit preserves siblings, display metadata and included files. The submitted
root must fit the same copy ceiling as a source read. The catalog checks the submitted root with the
same Profile compiler, include location, marker policy and Agent contribution
allowlist as discovery. A failed preview leaves the source intact.

Conditional replacement and deletion compare the observed version under the
same authoring lock as copy and local deletion. A stale request must reread
before making another change. Replacement stages a private file beside the
root and publishes it by rename through the opened directory. No revision
files or additional source copies survive a successful save. The lock covers
writers sharing the catalog. Other filesystem writers can change the source
after the final version check.

`copy` clones one selected preset directory
into the explicit user root. On Linux and Windows, the first copy creates
missing ancestor directories beneath the configured absolute path using the
platform's no-follow directory operations. Without a name override, bounded `preset.toml`
bytes are preserved exactly even when discovery ignored malformed display
metadata. A name override requires valid known metadata fields, changes only
`name`, and preserves `description` and `order`; metadata remains independently
bounded to 16 KiB. Where descriptor-relative symlink reads are available,
ordinary children are opened relative to their already opened parent.
Relative symlinks are resolved from a captured source-root descriptor and
materialized as owned content; absolute, escaping, or cyclic links and special
files are rejected. Copy enforces depth/entry/aggregate-byte bounds before
publication, writes owner-only modes, and atomically publishes without replacing
an occupied id. On Unix staged files and directories with new entries are
synced before publication. Each empty child's name is synced with its parent.
A concurrent directory publication reports `PresetExists`, including
platform errors that describe the destination as nonempty. A failed copy leaves no
roster row. Fallback platforms currently
reject symlinks instead of materializing them; native Windows handle-relative
materialization remains an integration requirement. `delete` accepts only a
real preset directory owned by
the explicit user root; configured roots remain read-only even when their trust
is `user`. It removes the row from discovery atomically before recursive cleanup
and clears a matching user-default override first. The default store checks
the selected identity as part of the clear so a concurrent choice survives.
A failed clear leaves the preset in place. A user-owned deployment base
default cannot be deleted because clearing an override cannot replace that base.
Existing Agent generations are outside this package and therefore remain
unaffected.

On Unix, opening the explicit user root accepts only an operating-system alias
in the first path component directly below `/`. That component is canonicalized
once through the shared [native filesystem helper](../../rsi-files/native-fs/README.md),
the untouched suffix is then traversed from `/` with directory-relative
`O_NOFOLLOW`, and every deeper symbolic link is rejected. Opening errors report
the caller's logical path, while all mutations use the opened directory
authority. The same owned-root interface is used by copy and delete and by the
standard product's built-in preset cache.

The fixed limits are 32 roots, 256 roster rows, 16 KiB metadata, copy depth 32,
256 traversed filesystem entries, and 16 MiB copied bytes. The injected Profile
compiler owns its source, include, expression, and candidate bounds. Catalog
health deliberately stops before concrete factory resolution, preparation, or
Runtime mutation. Standing generation activation, session binding, CLI
transport, and cross-process authorization belong to their owning modules.
Generation compilation and resolution remain authoritative because roster
health is only a point-in-time discovery result.

The Session Profile fragment starts the shared Context budget, binds one absolute
Store root, then starts references, Kernel and one executor generation. The fragment serializes `maximum_active_turns` and
defaults it to one for deterministic embedding; the executor factory is the
sole owner of its accepted bound. The standard product explicitly composes
four.
Host Profile patching replaces the complete executor configuration and is the
standard product's user-facing override. The standard product registers those
factories and composes the fragment into its one shared local Host.

`SessionAgentConfig::with_execution_observation` explicitly enables the Executor
observer dependency; the standalone Session fragment defaults to no observation.
`SessionAgentConfig::with_blank_backend` optionally binds `SqliteStoreConfig::blank_backend`
to an existing `StorageHubContract` backend (such as `"base"`) so 0-fact ordinary
root blank Sessions persist compact stubs without creating `sessions.sqlite3`
before their first durable Fact or control append.

An installed preset may be offered, legacy or hidden in human mode pickers.
These classes never authorize execution. User and configured sources take
precedence over shipped metadata. A missing `creator` resolves to `standard`
at selection, after exact discovery. A malformed winning source remains an
error. Pins record the effective ID so subsequent user edits cannot change
the meaning of a selection that already resolved to `standard`.
