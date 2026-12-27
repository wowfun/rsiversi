# rsi-xtask

`cargo xtask verify-persistence` runs each persistence owner's declared test target
(an integration target or a filtered library target, so private payload codecs
need no production export solely for testing). Owners sharing a target run in
one Cargo feature graph. The local `persistence-contract.json` derives its package
from the sibling `Cargo.toml`. It defaults to the library `persistence` filter and
`tests/fixtures/persistence`; `target` (`kind: integration` with `name`, or
`kind: library` with `filter`) and `fixtures` override those defaults.
`--contracts-only` validates declarations and retention without compiling owner
tests. CI uses this mode independently of the baseline-fetch outcome; normal
package jobs run the owner tests. The gate never refreshes fixtures. In CI,
`RSI_PERSISTENCE_BASE` is the exact SHA-1 or SHA-256 comparison commit: old corpus
bytes and each owner's package, target and fixture home must remain present and
unchanged; new fixtures are additive. Independent retention failures are reported
together in path order. Format versions, schema fingerprints and decoding rules
belong to the owning test target.
Markdown procedure and provenance documents are editable documentation, excluded
from byte retention. Every other file below the declared fixture home is retained.
Retention reads the base tree once and fetches retained blobs through one Git
batch process, comparing their bytes without checkout filters or normalization.

`cargo xtask addon new NAME --directory ABSOLUTE_NEW_DIRECTORY` creates an
independent native Tool addon workspace on Linux/WSL. `NAME` is a lowercase ASCII
letter followed by lowercase letters, digits or hyphens, at most 48 bytes.
Generation publishes a private sibling directory atomically and refuses an
existing destination, including a symlink. It neither invokes Cargo nor installs,
enables or edits a preset. The generated README and `agent-profile.toml` show the
explicit build and installation steps and the Portable Tool bridge.

The template is maintained in [addon-template](../../../fixtures/rsi/addon-template/README.md).
Generation copies its lockfile and rewrites only the root package name. SDK
dependencies are absolute paths into the checkout where the command runs. Both
templates are local development scaffolds; SDK publication and distribution
acceptance are suspended. The checkout must remain at that path. Moving the
generated project alone is supported. With dependencies cached, the generated
workspace builds with `cargo build --locked --offline` without changing its lock;
later SDK dependency changes may require updating the project's lockfile.
After changing SDK dependencies, refresh the maintained template locks from the
repository root, then run the read-only lockfile check:

```sh
cargo metadata --offline --format-version 1 --manifest-path fixtures/rsi/addon-template/Cargo.toml > /dev/null
cargo metadata --offline --format-version 1 --manifest-path fixtures/rsi/addon-linked-template/Cargo.toml > /dev/null
cargo xtask verify-lockfiles
```

These Bash commands resolve the changed graph while retaining existing registry
versions; omit `--locked` only for this deliberate refresh. Offline resolution
requires a populated Cargo cache. Review the resulting
dependency changes before using the templates; a lock refresh alone does not
replace their generated-project acceptance tests.
The format-2 addon manifest targets the launcher's native OS/architecture and watches its
explicit source files. Native Windows/macOS scaffolding is currently unavailable.

`cargo xtask addon new NAME --directory ABSOLUTE_NEW_DIRECTORY --kind linked`
creates an independent source addon library and its own composition executable.
Its RSI dependencies use the same local checkout, with an independent lockfile.
It uses public Local contracts and existing addon role
catalogs. Source changes take effect when the executable is rebuilt. The project
does not include private modules or fixture source files from this checkout.
The native template remains the default. Delivering dynamic libraries still
requires the existing Native ABI and Portable boundaries.

## Documentation policy

`cargo xtask verify-protocols` validates each owning `wire-contract.json` and
rejects duplicate protocol names across crates, applications and fixtures, including
nested owners. Independent declaration/duplicate diagnostics are collected in
stable owner-path order; generated target, dist, release and dependency trees are
excluded. Diagnostics identify the owning path. It is read-only and has no Git baseline or
snapshot update mode. The [contract declaration](../../rsi-api/contract-build/README.md)
owns the grammar; protocol owners maintain codec and peer conformance tests.

The supported translation locale is Simplified Chinese (`zh-CN`). Root
`README.md` and `README.zh-CN.md` require reciprocal language links. The closed
translation tree is `docs/i18n/zh-CN/user`, containing ordinary Markdown files
paired by relative path with `docs/user`. Symlinked tutorials, other locales,
content outside the user subtree and locale suffixes on tutorial filenames fail
validation. Links between translated tutorials stay within their locale.
Root README shell examples reuse the IDs and platform labels owned by
`docs/user/source-install.md`; verification compares their commands with that
tutorial as well as with the translated README. Product overviews link to the
owning references rather than becoming another contract authority.

`cargo xtask verify-docs` is read-only and requires the virtual workspace root.
It checks documentation taxonomy, governance boundaries, active `AGENTS.md` word
budgets, Cargo package README identity and minimum prose, relative Markdown links,
and active Agent Notes. `--structure-only` omits only Agent Notes; it still checks
the real repository's bilingual tutorials and command examples. CI uses that mode
to report documentation independently of archive-baseline availability, and checks
Agent Notes separately. Independent diagnostics are reported in stable path,
line and message order. Root instructions have a 400-word budget; descendant
instructions have 300 words. A reasoned, path-specific override is the last resort.

Every Cargo package requires a sibling README with exactly one level-one heading
matching its package name and a nonempty prose paragraph. The workspace's
standalone `crates/rsi-counters` package owns both its namespace and package
documentation at its root. Application directories
also require a README. Product namespaces own their governance files; root and
collection boundaries must exist. Product docs use the supported cookbook,
postmortem, subsystems and user subdirectories. Standalone Cargo fixtures live
under `fixtures/<product>/<fixture>` in an existing product namespace and retain
their own README. Generated outputs and installed dependencies are excluded;
authored fixture documentation is checked.

RSIversi user tutorials pair English `docs/user/<path>/name.md` with
`docs/i18n/zh-CN/user/<path>/name.md`, preserving the English filename and any
nested topic path. The directory identifies the locale; translated tutorial
filenames omit locale suffixes. The pages link to each other and share executable
examples verbatim. An example marker
`<!-- rsi-example id=NAME platform=windows|linux|git-bash|all -->` immediately
precedes its fenced block. IDs are unique across English pages; the Simplified Chinese pair
uses the same IDs, platforms and commands. Windows examples use `powershell`
fences; Linux and Git Bash use `bash`. The `all` label accepts either shell.
Both English and translated user subtrees are checked. CommonMark links must resolve to the
paired page; images and code samples do not count as navigation. Fenced examples
accept CommonMark indentation, quote/list containers, fence delimiters and info strings, comparing the
normalized shell language and command body. Each malformed marker, duplicate ID,
or unterminated fence (including an over-indented apparent closing fence),
command mismatch and filesystem error has its own diagnostic; one error does
not suppress independent checks.
Verification checks these contracts;
executing an example remains an explicit, platform-specific integration check.

`cargo xtask verify-agent-notes` checks Note lifecycle and archive integrity.
Only its explicit `--write` mode may append archive seals; it never replaces an
existing seal. [Agent Notes](../../../.agents/notes/README.md) own that lifecycle.

`cargo xtask code-check` runs the repository checks configured by
[`code-check.toml`](code-check.toml) when a contributor invokes it explicitly.
It is not part of CI, conformance, documentation verification, or another
required gate.

The current source-structure check parses every tracked or non-ignored
untracked regular Rust source file, including tests and standalone fixtures.
Blank and comment-only lines do not count. Files above the configured line
threshold produce warnings in descending effective-line-count order, with
repository-relative paths ascending as the deterministic tie-breaker. Each
warning identifies up to three largest direct top-level items, the largest
named function or method, and the named function or method with the deepest
control flow. These findings do not fail the command.

Analysis covers source as written, including inactive `cfg` branches, without
expanding macros or resolving names. CRLF source is normalized to LF before
parsing, as in Rust compilation, while diagnostic line and column positions
remain source-relative. The command does not rewrite files.
Invalid configuration, source enumeration,
reads, or Rust syntax remain execution errors. Source errors are collected in
stable path, line, column, and message order, and prevent partial findings or a
success summary from being printed.

## rsi-meta verification

`cargo xtask rsi-meta conformance` is the single CI and local orchestration
authority for the foundation. It runs locked, warning-denied Clippy and
all-target tests for the runtime-independent contract, core,
`rsi-meta-scope`, Profile, ABI, and Loader. It also validates
both standalone fixture manifests offline, formats
and lints them, tests and release-builds `echo-bidi`, and either runs the
release `foundation-probe` on Linux or release-builds it on other hosts. On
Linux it additionally inspects the built ELF dynamic symbol table and accepts
only the v3 plugin entry export. The inspection uses `NM` when set and otherwise
uses `nm`, so cross-toolchain Linux hosts can select the matching GNU- or
LLVM-compatible inspector. The ABI package test owns the maintained C11/C++17
header compilation, while the Loader suite maps the real native fixture on the
executing host.

Independent conformance steps run even after an earlier failure and the command
reports every failed step before returning failure. ELF inspection runs only
after its release build succeeds; a failed prerequisite is reported as blocked.

Repository commands must run from the repository root. Native evidence applies only to the platform that actually executed it.

`cargo xtask verify-architecture` rejects normal, build and test dependencies from
reusable `crates/` packages into `apps/`, including maintained standalone Cargo
workspaces and workspace-inherited declarations. It also rejects workspace
patch/replace paths and explicit Cargo target/build source paths into `apps/`.
Workspace patch/replace overrides are checked conservatively even when currently unused, since
they can redirect transitive dependencies. This is a manifest gate: arbitrary
source includes and process invocations remain subject to ownership review, not
a claim of whole-program dependency analysis. CI runs it with documentation
verification. Application development and paired publication belong to
[rsi-app-tools](../../../apps/devtools/README.md).

Architecture verification collects independent filesystem and dependency errors
before returning sorted diagnostics. It follows source-directory symlinks inside
the repository once per physical directory, rejects escapes and reports broken
paths. Its library ownership scope is `crates/`, as required by the repository
architecture; an arbitrary `libs/` tree is not an alternative library root.
The application root is resolved to its physical directory before classifying
edges, including when `apps/` is a symlink. A broken or escaping application root
is an error; sibling names such as `appsfoo/` are not application paths.

`verify-architecture` also enforces external zero-coupling across tracked source,
dependency manifests, wire/persistence contracts, CSS custom properties, and
optional built Web asset directories (`RSI_VERIFY_BUNDLE_DIR`). For a tracked
symbolic link the source scan checks the path and the link's literal target
text without opening the target. A regular text checkout of that link gets
the same checks. The Cargo manifest traversal above keeps its own directory
resolution rules. The coupling check splits
identifiers along camelCase, PascalCase, acronym, snake_case, kebab-case, digit,
and punctuation boundaries, rejecting any forbidden external coupling subword
without false positives on ordinary English words. For Source Map v3 `.map`
assets in `RSI_VERIFY_BUNDLE_DIR`, it scans every JSON key and string field
(`file`, `sourceRoot`, `sources`, `names`, `sourcesContent`, and any extra
fields) while skipping numeric Base64-VLQ `"mappings"` coordinate deltas,
falling back to raw line scanning if a `.map` file is not valid Source Map v3
JSON. The only file exceptions in tracked source are the Web attribution
notice and the paired fixture's checkout and launch entry points. The scanner
itself, Agent Notes and the root lockfile are structural exceptions. These two
entry points still undergo identifier checks. Expressions in JavaScript templates
and Python formatted strings are code, including inside nested strings. Literal
reference paths and comments in those launchers remain exempt. Product sources, documentation
and schemas also exclude retired protocol spellings and style prefixes.
Deleted working-tree paths have no current source to scan. Published Web assets receive
no source exceptions, including file names, notices and Source Maps.

`cargo xtask verify-standalone` copies Git sources (including nonignored
local additions and current edits) to a temporary tree without local state,
reference checkouts or installed dependencies. It checks the architecture
there, installs Web dependencies from the lockfile and builds the Web
package, CLI and Desktop with the full edition. The throwaway build omits
Rust incremental data and debug symbols. It also checks the built
assets and exercises negative controls for a forbidden source token and a
compile-time read from an absent reference. It leaves the checkout and Git
index alone.

`cargo xtask verify-lockfiles` discovers tracked and nonignored untracked
manifests and lockfiles present in the working tree, so additions and deletions
are checked consistently before staging. Missing locks for surviving workspaces
remain errors. It asks Cargo for their workspace roots and checks each distinct root with full
`cargo metadata --locked --offline`. It reports all independent failures and
missing or orphaned locks, without updating locks. `--online` explicitly permits
dependency fetching and is used by the independent CI lockfile gate.
Offline failure diagnostics point to `--online` when a required dependency is
not cached; this permits fetching but still never refreshes a stale lockfile.
CI separately audits every tracked lockfile with fetching enabled for each
workspace, including crates absent from the root dependency graph. It collects
all audit failures; [the audit decision](../../../.agents/notes/implemented/process/2026-10-14-independent-lockfile-audit-index.md)
owns the registry-evidence rationale.

CI prepares the exact Agent Notes baseline separately: pull-request base SHA,
push predecessor SHA, or the resolved `origin/main` commit for manual dispatch.
Missing objects are explicitly fetched and verified; only an all-zero first-push
SHA means an empty baseline. Local verification never fetches or substitutes a
baseline. Failed baseline preparation does not suppress other documentation checks.
