# rsi-app-tools

The source installers reject explicitly empty binary or prefix arguments before
build or filesystem work. Windows builds inherit the caller's output handles;
heartbeat messages remain visible, and interrupted waits terminate the owned
build process tree before disposing the process handle.
The `scripts/install.sh` and `scripts/install.ps1` first-install entrypoints install
the native `rsi`, independent uninstaller and platform uninstall launcher, and
configure the user's PATH through the versioned native installation operation.
The [installation owner](../../crates/rsi/installation/README.md) defines records,
publication, PATH receipts and removal authority; the native installation tool never
opens product homes or installs plugins. By default, a source installation (without
`--binary` / `-Binary` or `--no-web` / `-NoWeb`) also validates Node.js 22.18+ and
`npm` fail-fast before building, stages the `web` package under `<CARGO_TARGET_DIR>/rsi-build`
via `apps/devtools/build.mjs web <stage> --install-deps --quiet`, compiles the native
core and uninstaller, commits the native installation, and admits the staged `web`
package into the caller's product data home through the newly installed
`rsi plugin install --local <stage>` before cleaning up the stage directory.
`--no-web` / `-NoWeb` skips Node.js/npm discovery, Web building and `plugin install`,
and does not open product homes. Installers do not select applications or launch the
product. An existing installation is upgraded through the core transaction, rather
than overwritten by the bootstrap installer.
After parsing arguments and resolving the destination, installers reject an
existing destination (including directories and dangling links) or a non-directory
parent before discovering Cargo or Node.js/npm, preparing build directories, inspecting the
source executable or changing PATH. These checks do not execute an existing
installation. Refusals name the absolute conflicting path and offer another
prefix; an ordinary existing executable also receives a shell-quoted command
targeting that exact installation with `core upgrade --local`. Its argument is
a core package directory containing `package.json`, not a bare executable.
The [source installation tutorial](../../docs/user/source-install.md) explains
package preparation.
`--binary` / `-Binary` requires `--uninstaller` / `-Uninstaller` and installs an
explicitly trusted prebuilt pair without invoking Cargo, Node.js/npm or opening product homes;
`--prefix` / `-Prefix` chooses the installation root, `--no-web` / `-NoWeb` skips Web
building during source installation, and `--no-path` / `-NoPath`
supports isolated installation verification.
The Bash entrypoint supports Linux/WSL and Windows Git Bash (`MINGW*`/`MSYS*`).
On Git Bash it converts explicit paths with `cygpath` and delegates to the adjacent
Windows PowerShell installer, forwarding `--no-path` as `-NoPath` and `--no-web` as
`-NoWeb` while preserving argument boundaries and its exit status.
Bash argument parsing uses exit 2; PowerShell refusals use exit 1. Callers test
for nonzero status, while delegated execution preserves the child's exact status.
Windows defaults to `<FOLDERID_Profile>\.local` (resolved through Windows Known
Folder `UserProfile`, matching Rust `dirs::home_dir()`), including when invoked
from Git Bash; Linux/WSL defaults to `$HOME/.local`. Windows PATH setup updates
the user environment, not Bash startup files. Help requires neither PowerShell
nor build tools.
Source builds select the first Cargo executable on PATH.
Before creating the isolated build environment, the Windows installer coalesces
inherited variable names that differ only in case, using the value Windows selects.
This normalization is local to the installer process; it does not change saved
user or system environment settings.
Installers emit stage messages to stderr before preparation, Web building and core building; the native operation reports copying,
verification and PATH setup. Help emits no progress. Existing binaries skip build
messages, `--no-web` / `-NoWeb` reports that Web building is skipped, and `--no-path` reports that PATH setup is skipped. Web building runs before Cargo compilation so missing Node.js/npm or Web failures leave the installation prefix untouched and retryable without waiting for a Rust build. Cargo output remains
live; Windows also reports elapsed build time every 15 seconds while waiting,
without estimating a completion percentage.
Publication atomically refuses any existing destination, including a directory
created while the staged executable is being checked. A publication collision
uses the same concise diagnostic as preflight and removes the installer's staged
file without replacing the competing destination.
The Windows installer makes a newly created `bin` directory private to the current
user, SYSTEM and Administrators so it can support core upgrade. Existing directory
ACLs are preserved; shared installations require administrator-managed updates.
The Windows removal launcher stages its executable in a directory owned by
the caller. Its protected ACL grants access to the caller, SYSTEM and
Administrators. A caller who already owns the directory only needs to set its ACL.
Installer failures emit concise stderr diagnostics without PowerShell source
locations or exception stacks. Parameter-binding tests use stable PowerShell
error IDs, independent of the user's display language.
PowerShell script output uses UTF-8 independently of the inherited console codepage.
Relative `CARGO_TARGET_DIR` values resolve against the source checkout, matching Cargo.
Linux and Windows CI build the native uninstaller before running the installer,
uninstaller and package behavior suites against isolated prefixes and homes.

`node apps/devtools/build.mjs core|web|desktop|ssh-helper ABSOLUTE_PACKAGE
[--debug | --profile dist] [--edition core|full] [--install-deps] [--replace] [--quiet]` builds one independent package.
`--edition` applies only to `core` (default `core`; `--edition full` passes
`--features full` only to `rsi-cli`, keeping `rsi-uninstall` feature-free) and
records `edition` and target-compiled `capabilities` in `core`'s `package.json`.
Both editions ship the [core capabilities](../../crates/rsi/packages/README.md).
Assembly compares the embedded capability list with
the expected target before producing a [package](../../crates/rsi/packages/README.md).
`--install-deps` applies only to `web` and installs `apps/web` build dependencies
inside the isolated build environment with `npm ci --prefix apps/web --ignore-scripts --prefer-offline --no-audit --no-fund --loglevel=http`
before bundling, emitting sub-step progress (dependency install, bundling, and
package assembly) to stderr. `--quiet` suppresses machine-readable JSON manifest stdout while
preserving error diagnostics and live build progress.
For Web it embeds the package version in the workbench document so General
Settings can show which client the user opened.
All native builds use the ordinary shared Cargo target directory. Web builds its
static zero-WASM workbench bundle; it does not build or replace the native core. Desktop
checks the loaded Web document bridge before opening its window. Web is installed
separately and may be updated independently. SSH helper builds its same-CPU Linux musl
target on Linux. Toolchain and system prerequisites are explicit; the producer
does not install compilers or libraries.
SSH publication also enforces the transport owner's 128 MiB image bound.
An unstripped debug helper exceeding that bound must be rebuilt in release mode
or supplied as an explicitly stripped artifact; it cannot become an unusable
installed helper merely because the generic package file bound is larger.
Build subprocesses receive declared tool inputs and a private home, without
provider credentials. `--replace` supports a stable source-recipe output: build
and verify a private candidate, replace its declared files, and publish the
manifest last. Existing nonempty output must name the same package and target;
an empty ordinary directory can recover a first publication interrupted before
its owner marker was written. Unrelated
files are preserved. The Host source-build manager serializes recipe writers;
manual producers require separate outputs. Interrupted publication
can leave an inadmissible candidate, while the installed immutable package stays
unchanged; the next build can replace that candidate without a persistent lock
file or a separate recovery command.

## Development supervision

Use `rsi plugin install --local PACKAGE` to install an optional package, then
`rsi web`, `rsi desktop` or `rsi run PROFILE`. Development uses the same binary,
homes and commands with `--watch`; trusted recipes belong to
[`rsi.toml`](../../crates/rsi/core/docs/launch.md). There is no separate development
runtime or source-directory launcher.

`node apps/devtools/packages.mjs assemble KIND OUTPUT INPUT [UNINSTALLER]`
assembles already built artifacts. The `web` export preserves the
[Web bundle](../web/docs/runtime.md) under `assets/` so its directory can
also be used directly with `--assets`. Only the public `assets/` and workbench
`document/` trees may accompany the root files. The `workbench` export points
to that same `assets/document/` subtree. The built-in workbench is packaged
once there, including its source maps and workers. Both exports admit regular files
without following links and share the package file limit.
Output must be new. The manifest validator accepts the same payload-tree, process and importer export
kinds as PackageStore. The store owns descriptor parsing and exact path admission.
Assembly reads each source once, hashing its 64 KiB chunks as it copies them.
It checks the copied bytes against that digest before writing the manifest. The package
owner's disk bounds cover unstripped debug binaries without making them buffer
sizes. `RSI_RELEASE_VERSION` labels the package. Requirements come from the
artifact's actual wire contracts, not a native build family.
Core requires the uninstaller input and includes the platform uninstall launcher;
both native exports and the launcher are verified before publication.

`fixture-dist` records its captured build-family digest, native executables
and top-level launcher file digests in the bundle's `receipt.json`. The fixture
uses that publication directly. Serve admits the launcher and the workbench
through their [own asset contracts](../../crates/rsi/web-assets/README.md).
Application interfaces determine production compatibility.
Capture selects present Git paths and records their initial file identities.
Before copying, it clears obsolete inputs from its private staging tree,
including leftovers from an interrupted build. The Web and Desktop generated
directories stay separate. Cleanup stays under the selected cache and rejects
redirected staging directories and source parent links. Capture reuses
a regular file whose size and bytes match the source. On Unix a reused file
keeps its metadata when its read-only mode already matches the source's
executable bit. Capture repairs mode drift without recopying the contents.
New or changed contents receive the target mode before atomic replacement.
Replacing an entry leaves the displaced Unix inode's permissions alone.
The final verification still checks the checkout against the captured bytes.
Before compilation and publication, the verifier walks the captured tree and
checks each source against the manifest. It visits real directories once per
walk and preserves literal backslashes in Unix filenames.
The build-family fingerprint also identifies an unchanged manifest on disk.
Its synchronous command runner waits for the build lock, drains both child
output pipes and retains failure diagnostics before reporting the exit status.
Watched-build cancellation and process-tree settlement belong to the ordinary
Host build plugin described above.
Web and Desktop fixtures install the Web build dependencies from the captured
`apps/web/package-lock.json` before native compilation. They use `npm ci` in
the capture with package scripts, audit and funding requests disabled. npm
prefers cached packages in the private build home. The checkout's
`node_modules` is neither copied nor changed. The resulting zero-WASM bundle
declares the exact `rsi.api` and `rsi.web.assets.api` wire contracts.

`node apps/devtools/packages.mjs sign ROOT NAME SEQUENCE` validates the complete
repository before signing `repository.json`. Publisher-side manifest checks use
the package owner's acceptance rules and shared conformance cases, including
export membership, executable roles, dependency identity and interface bounds. It receives a PEM Ed25519 private
key in `RSI_REPOSITORY_SIGNING_KEY` and its pinned public key in
`RSI_PACKAGE_REPOSITORY_KEY`. Signing is separate from build jobs. Repository
metadata expires in seven days and must be refreshed with an increasing sequence.
Real publishing credentials are supplied by the operator, never by test fixtures.

## Fixture development

The Rust executable retains `fixture-dev`, `fixture-dist`, `fixture-path`,
`fixture-build`, `fixture-lease` and `gc` for isolated conformance fixtures that
exercise legacy bundle admission, addon loading and process cleanup. Fixture
publications are not product installation or launch entrypoints. Their leases,
atomic publication records and bounded child diagnostics remain owned here.
Fixture development selects its service through its private `rsi.toml` and
stops its resident Host before retiring the fixture homes. For Web, run
the displayed registration command with that fixture’s private launcher
and paste its receipt into the browser sign-in form. The launcher selects
local development HTTP when starting the loopback listener.
The paired workbench-addon browser fixture supports Linux and Windows; it builds
the example for the captured native target and retains the publication lease.

Run Node producer and installer behavior tests with `node --test
apps/devtools/tests/*.test.mjs`, and Rust fixture tests with `cargo test --locked
-p rsi-app-tools`. Real source builds and platform integrations are opt-in.
In concurrent process tests, explicitly unlock fixture-owned files before
asserting immediate acquisition or collection: an unrelated child between fork
and exec can temporarily retain a descriptor after its parent closes it.

All build entrypoints reject malformed environment declarations; Windows SDK
names containing parentheses are valid even when a POSIX producer has no value
for them. Private directory suffixes contain nonempty bounded path components.
The legacy fixture distributor retains its capture-scoped private home. Ordinary
package producers and source installers place private build homes, caches and
temporary files under `rsi-build` in the selected Cargo target directory.

Build producers share `build-environment.txt` for forwarded tool inputs (including `RUSTC_WRAPPER` for local compilation caches, proxy variables, `NPM_CONFIG_REGISTRY`/`npm_config_registry`, `NPM_CONFIG_USERCONFIG`/`npm_config_userconfig`, `NPM_CONFIG_CACHE`/`npm_config_cache`, and `NODE_EXTRA_CA_CERTS`, without runtime credentials such as provider API keys or repository signing keys). Symmetrically with `CARGO_HOME` and `RUSTUP_HOME`, ordinary source installers and `build.mjs` resolve `NPM_CONFIG_USERCONFIG` (defaulting to the caller's `~/.npmrc`) and `NPM_CONFIG_CACHE` (defaulting to `~/.npm` on POSIX or `%LOCALAPPDATA%\npm-cache` on Windows unless `.npmrc` sets `cache=`) from the caller's real home before switching `HOME` to the private build home, so `npm ci --ignore-scripts` honors existing user mirrors, proxies and npm caches.
`fixture-path` prints the selected generation's native bundle path.
Fixture captures resolve their `rsi-app` cache root beneath `CARGO_TARGET_DIR` when set
(relative values resolve against the checkout root, defaulting to `target/rsi-app`),
deliberately replace the captured build's `CARGO_TARGET_DIR` with its isolated
`<cache>/build/<kind>/target`, and use separate private homes; ordinary package
builds use the caller's selected Cargo target. These directory choices are not wire identities.

Installation and removal tests require a prebuilt native `rsi-uninstall` in
the selected Cargo target's `debug` directory or at `RSI_TEST_UNINSTALLER`. Build it with `cargo build -p rsi-uninstall`
before running the isolated Node suites; their fixtures never build during uninstall.
