# rsi-web-assets

`VerifiedWebAssetsFactory` admits an independent bundle using its own bounded
receipt and bootstrap hashes. It does not compare against a core build family.
The package admission owner separately verifies distributor signatures and
required wire interfaces; a local directory conveys no distributor provenance.
When its `files` option is omitted, verified product admission loads the compiled
file set plus the complete graph declared in the bounded `ui-renderers.json`.
The same filename, file-count and retained-byte limits apply to that union;
renderer declarations cannot replace bootstrap files. An explicit `files` list
remains closed. Verified staging uses the same default graph admission.
All three factories decode the supplied configuration once. The prepared state
owns the selected directory and file list. Its Runtime charge covers that state
and its owned buffers. Only a development watcher keeps the configuration
after the initial bundle read.

WebAssetsFactory is an ordinary native provider of immutable HttpAssets. It reads
an explicit absolute bundle directory and a closed list of relative paths at
activation. The compiled [bundle manifest](bundle.json) owns the fixed bootstrap set, each
file's production stage, and initial renderer filenames. Rust admission, the
frontend producer and development proxy consume that same source. It is build
input, never a receipt- or renderer-supplied override. Only HTML, JavaScript (`.js`, `.mjs`), CSS, WASM, JSON, source maps, PNG, JPEG,
GIF, WebP, SVG, ICO, WOFF, WOFF2, TTF and plain-text notices (`.txt`, `.md`)
are accepted. Names contain
ASCII letters, digits, dot, dash, underscore or relative `/` subpaths and cannot
start any segment with a dot. Bundle paths can occupy up to 512 bytes.
Renderer references use the [UI protocol’s flat file names](../ui-protocol/README.md).
At most 4,096 files and 64 MiB of aggregate retained file capacity are admitted. When `rsi-build.json` is absent, top-level
bundle files and public static assets under `assets/` (excluding `document/`, which
belongs to `WebModuleGraph`) are discovered directly from the directory with
no-follow directory traversal, and `desktop_bridge` is parsed from the
[Desktop bridge meta tag](../desktop-bridge/README.md) in `index.html`.
The surrounding HTML may contain any valid UTF-8 text. A missing
descriptor fails pre-window Desktop admission. A declared root meta tag
must also match the Desktop interface in a supplied pairing receipt. The root document must be `index.html`
and is also served at `/`.

An explicitly selected application may set `trusted_inline_styles = true` for
its root document. This selects the closed TrustedExtensionApplication policy;
it permits style elements and attributes, while scripts and fonts remain
same-origin. The default is false. The setting changes bootstrap identity and
requires restart even when the HTML bytes are identical. Ordinary renderer
staging preserves the current document policy.

The native `check_bundle` example accepts one absolute bundle directory and admits
the default bundle through this provider in an isolated Host, reports retained
bytes, then shuts it down. Build callers use it instead of copying admission policy.

The directory provider and the module graph use the same policies for the
workbench, whether supplied as a directory, package or archive. Only the
workbench root `index.html` receives the application frame permissions and
the selected inline style setting. The local file preview may create blob
workers. The plugin sandbox stays local, and an explicitly supplied
`preview-online.html` receives the HTTPS sandbox policy. Other resources,
including enabled module files, use the default policy. A root style
change therefore leaves the module assets reusable.

The application document admits HTTP(S) image sources for transcript Markdown
and enables `remote_frames: true` so user-opened right-dock HTTP(S) `Browser`
tabs can frame non-application `http:` and `https:` targets.
The application frame policy permits `/preview-local.html`, `/preview-online.html`,
the opaque-origin `/plugin-sandbox.html` execution frame (`DocumentPolicy::SandboxLocal`),
the `/downloads/`
Service Worker navigation prefix, and `http:` / `https:` targets (never `file:`,
`data:`, `blob:`, or `javascript:`). Firefox also checks the synthetic navigation
against the exact `/download-worker.js` source, which is explicitly permitted. Download responses are owned by the client worker,
not by an HTTP business route or the asset provider.

On Unix the directory is opened no-follow, then files are opened relative to
that retained directory descriptor, no-follow and nonblocking. Linux uses
`openat2` for nested names to resolve all components beneath that root in
one call. The portable Unix path walks directory components on retained
descriptors when this syscall is unavailable. Only regular files
are read, with exact metadata length and EOF checks. Configuration may traverse
operator-selected parent directory aliases; the final bundle directory and its
file entries cannot be symlinks. The portable fallback rejects observed links
but does not claim Unix descriptor-relative race guarantees.

One tracked preparation worker reads serially, checking retirement between files
and read chunks. Reserve the declared size before allocating a new resident
asset. Keep any prefix already compared with a live asset and the first
different block, then read the remaining bytes into the same allocation in
chunks of at most 128 KiB. Withdrawal cancels that worker and waits for it.
A blocked OS read can exceed cleanup's deadline and must not be reported as
successful cleanup. Publication occurs only after the
complete bundle validates. Withdrawal fences escaped lookups; outstanding asset
bytes retain their leases until delivery ends. The plugin remains RestartRequired.

Workbench source maps, sandboxed HTML preview and plugin frames, fonts,
plain-text notices, lazy code-split chunks, PDF and spreadsheet workers,
math and optional import scripts defer byte retention until first use.
Directory admission checks the file type and size of each entry. For a
[content-addressed source map](../../../apps/web/docs/runtime.md) the basename
supplies the expected digest. On Unix a retained parent and one map name
are enough to check type and size without opening the map. The provider
opens that map on first delivery, using the same retained parent. A path
with intermediate directories still requires no-follow resolution.
A filename's digest cannot enter the shared file-stamp cache. Only admission that can reuse verified contents constructs a file
stamp. A mismatched map fails on first request without exposing its bytes.
All other directory assets, including maps without a complete digest in the
name, are hashed at admission. Archives validate every entry against the header.
Leased `web_assets` workbenches use the package's declared paths, lengths and
digests directly. They skip directory discovery and opening cold files during
staging. The selected generation retains the lease through a cold lookup.
Module graph directory staging reads files as it visits their parent. Only
the active traversal and deferred sources need directory handles. Staging
publishes nothing until the entire walk succeeds. A cold lookup uses the
retained directory or archive file, never a path from the request. Off the async executor, the provider rechecks size and digest before
returning any bytes. Missing or changed data fails that request. Concurrent
lookups share a successful load within the generation and every retained copy
consumes the same pool budget as startup assets. No publication lock spans I/O.
The root index HTML, renderer catalog, entry scripts, primary stylesheet and enabled modules remain resident.
When an `EnabledWebModuleSpec` supplies `pinned_digest`, `WebModuleGraph` verifies
`lease.digest() == pinned_digest` fail-closed before loading or reusing module assets,
and validates any public module `config` (`web_public_config`) against strict depth
(`<= 8`) and encoded byte (`<= 16 KiB`) ceilings.
Within that activation, `WebAssetControl` stages and compare-and-swap publishes
renderer-only generations through the same `Arc<HttpAssets>`. A publication
changes no listener, Worker or bootstrap bytes.
`stage_verified` applies the same independent bundle receipt checks as initial
product admission before offering a candidate. A source package publication
may use it without enabling filesystem polling.

`ui-renderers.json` declares the renderer ABI, exact model schemas, requested
bound-host capabilities and SHA-256 for every entry, stylesheet, WASM file and
lazy import. The owner validates the complete graph before publication. Bootstrap
files and every file outside either generation's renderer graph must retain identical
bytes and document policy
in both generations, including files moving into or out of a renderer graph;
changes require an application restart. Model data never selects executable URLs.

An authenticated application acquires a complete generation lease before fetching
its manifest or modules. All renderer URLs include that generation's exact digest.
Current and old renderer generations remain addressable only while explicitly
leased. Internal staging references and escaped response bytes grant no lease; a missing generation never
falls back to current bytes. Unversioned renderer-file access is unavailable.
Static bootstrap assets remain readable before authentication. Authentication and
remote lease admission belong to the consuming API, not this filesystem owner.

One shared 64 MiB ByteBudget covers current, retiring and candidate files plus
escaped HTTP response bytes. A generation may occupy the entire cold-start bound;
hot publication additionally requires overlap capacity. There is one current,
at most one retiring leased generation and one candidate. A second retiring
generation or insufficient capacity rejects publication while current keeps
serving. An unleased current generation may be replaced while the existing
retiring generation stays leased. This lets a document keep its last working
renderer after rejecting a candidate and later receive a repaired candidate.
Escaped response bytes still count against the shared budget but grant no lease.
Staging owns its worker even if the waiter is dropped. Retirement fences
stage/publish/get, joins readers, and releases current/candidate storage; escaped
response bytes and complete leases retain their own original charges.

The explicit development option `watch = true` follows the files selected by
admission. This includes files discovered from the bundle and the receipt
when pairing is enabled. The initial observation precedes the corresponding
read, so a concurrent edit is visible to the watcher. Explicit requests and
the watcher share one staging slot. An explicit ticket owns a single
preparation even if its waiter leaves. In watch mode the same worker that
observes the edit reuses its admitted configuration, validates the
complete candidate and publishes by expected revision, retaining the
original verified or paired receipt policy. Invalid or incomplete writes
keep the current bundle and a bounded diagnostic. Another observed edit retries.
Changes to bootstrap files report RestartRequired. Production defaults to no
watcher. Watch tasks and preparation readers share this activation’s cleanup owner.

On Linux the first check arms a [shared change signal](../../rsi-files/native-fs/README.md)
before comparing the selected files. An idle watcher can then skip the reader
until a signal or a five-second recheck. This periodic check covers writes
that escape local notifications. If a parent cannot be watched, ordinary
polling continues. A signal alone never admits a file or triggers publication.

Unchanged files are checked against their exact retained bytes in bounded chunks
and reuse the same last-reader allocation and charge across generations, including
when the new response carries a different document policy. Identical files served
across `WebAssetControl` (`/assets/...`) and `WebModuleGraph`
(`/document/assets/...`) share immutable `RetainedBytes` through weak references
grouped by length. On Unix, only files with multiple hard links need the
alias index. Matching the open file's OS identity, byte length, mtime and
ctime reuses its admitted resident buffer or deferred SHA-256 digest across
paths without rereading it. A reader takes that weak index at the first
such file and returns it on completion or failure. Single-link paths share
by exact content and need no stamps or index lock. Concurrent staging proceeds independently, sharing the byte pool
even when another reader is using the index. No pool lock spans a file read.
Compare the exact bytes against all live candidates of
that length before charging for new content. A matching file still fits
when there is no room for another copy, regardless of how many files have
that size. Each retention reads a file once, including when only the last chunk differs.
Each generation holds loaded bytes directly in its file entries, with
the policy for each path. A standalone module graph uses its own pool with
the supplied budget. Closing a generation drops its pool references.
HTTP responses retain their bytes independently.
Sharing does not require a separate digest. Product receipt, tree and renderer
integrity checks still cover all declared contents. Changed files reserve
their full capacity before allocation. Leases and rollback retain the
original charges until the last reader releases them.

## Product bundle admission

Receipt format 3 includes the explicit `desktop_bridge` name and version baked
into that build's JavaScript. The loader retains this descriptor with the verified
bootstrap bytes. It participates in bundle identity and cannot change during a
renderer-only publication. Desktop admission reads this retained descriptor;
it never reopens a selected package's receipt to describe an older listener.

An optional `document` section binds a closed map of additional filenames to
SHA-256 values and the `trusted_inline_styles` choice. Verified admission reads
this section once with the receipt, validates the ordinary filename/count bounds,
and verifies every byte before publication. With no explicit `files` configuration,
this selects the complete optional application document without native application
special cases. With explicit files, the declared closure and policy must agree.
The native Web producer and `check_bundle --document JSON_PATH` require the full
compiled bootstrap, including its Worker and WASM. An independently supplied
application can use `check_bundle --application-document JSON_PATH` to declare
every file it serves, including `index.html`. Its receipt has an empty
`bootstrap` map and stores the complete hash map in `document.files`. Both
producers use the same bounded file list, style policy, family identity and
Desktop bridge descriptor. The admitted generation retains whether the receipt
declares a complete application. This decision is restart-bound and available
to the listener without reopening the receipt. Exact-family native bootstrap fixtures require the
compiled bootstrap. Document code, additional non-renderer assets and policy
remain restart bound. Package signatures bind the receipt when present.

The official application catalog and local Web adapter use
`VerifiedWebAssetsFactory`, including custom application Profiles. It validates
the bounded `rsi-build.json` receipt and exact bootstrap hashes against retained
HTTP bytes, independently of the native executable's build family. Renderer files
and ui-renderers.json retain their validated publication lifecycle and cannot
reclassify bootstrap files. Package authenticity and interface compatibility
remain with the package owner.

`PairedWebAssetsFactory` additionally requires an explicit expected family for
exact-family conformance fixtures. It is not an application catalog entry.
The ordinary `WebAssetsFactory` remains a generic library provider.

## Governed `WebModuleGraph`

`WebModuleGraph` owns the `/document/` workbench asset tree—loaded directly from
an open `<assets>/document/` directory (`WorkbenchSource::Directory`), an
installed `PackageLease`'s `workbench` `web_assets` export (or legacy
`PayloadTree` archive, `WorkbenchSource::LeasedPackage`), or an `RSITREE1`
archive file—together with explicitly enabled `HostProfile` `web_module`
package exports (`abi: "rsi-esm-v1"`), admitting all regular
module files, stylesheets, chunks, and static assets under each export
directory. Staging checks the tree's entry count, nesting depth, paths and
symlink policy before reading payloads. The staging worker opens files
serially relative to their retained directories and reserves `ByteBudget`
capacity from file metadata before reading into memory.
Installed packages that are not
enabled in the active `HostProfile` are never loaded or leased.

Each admitted file has one SHA-256 of its exact bytes. The receipt, renderer
catalog, `RSITREE1` checks and module entry digest reuse it. Ordered bundle,
module and core digests use the relative path, byte count and binary file
digest. These aggregate identities also bind their own policy inputs, including
the Desktop bridge and response policies for the bundle, ABI, entry, stylesheet
order and canonical configuration for a module, and inline styles for the
workbench core. Timestamps do not participate. A retained workbench package with the same digest and style policy
shares its complete file map and core digest with the next generation.
Unchanged immutable package modules share their admitted files, configuration
and digests across generations. Each generation retains its own package leases.
Module asset URLs are
addressed by `/document/modules/<module_digest>/<pkg>/<file>` so an unchanged
module kept alive across sibling hot-swaps retains valid lazy-import and asset
URLs after earlier graph generations retire. Staging encodes the validated
boot manifest once within its 256 KiB limit and embeds those bytes in UTF-8
`index.html`. The generation owns that manifest. The package index and ordered
manifest share immutable entries, including their URLs and configuration.
A live offer borrows the pinned manifest and adds two fixed-length digests
and a transition-specific reload flag. The wire owner's boundary test covers the maximum-sized offer.
The listener supplies its Desktop bridge descriptor when it constructs the
graph. Staging reserves the rendered document before publication. Fresh HTML
reads and module offers use that graph's bridge throughout its lifetime.
Failures preserve the prior generation.

All retained workbench and module bytes share the 64 MiB `ByteBudget` across
`1 current + up to 2 leased retiring + 1 candidate` generation slots
(`MAX_RETIRING_GENERATIONS = 2`), pinning both the workbench `Arc<PackageLease>`
and each enabled module's `Arc<PackageLease>` until a generation has no
remaining `ModuleGraphLease`s. Identical refreshes transfer updated package
leases without consuming a retiring slot or emitting duplicate change notices.
Staging the same revision shares the rendered
document with the current generation and requires no extra document capacity.
Publishing while 2 retiring generations remain leased returns
`Err(AssetError::RetiringGenerationsFull)`, distinct from `Err(AssetError::Capacity)`
byte-budget exhaustion, without invalidating `current` or either leased
predecessor, and releasing the last lease on a generation notifies waiting
refreshers (`lease_released`).
Adding, updating, reordering, or disabling `web_module` entries keeps
`core_sha256` unchanged (`reload_required = false`) so active browser and
Desktop tabs hot-mount and hot-dispose modules and stylesheets in place without
a page reload; changing `trusted_inline_styles` document CSP or core workbench
files changes `core_sha256` (`reload_required = true` on transitions while
freshly served `/document/` HTML boots immediately with `reload_required: false`
under strict `script-src 'self'; object-src 'none'` CSP).
